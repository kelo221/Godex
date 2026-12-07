import { existsSync } from "node:fs";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { afterEach, describe, expect, it } from "vitest";
import { compactDatabase, inspectStorage } from "../src/storage/maintenance/compaction.js";
import { runStorageMaintenanceCommand } from "../src/storage/maintenance/command.js";
import { acquireMaintenanceLease } from "../src/storage/maintenance/retention-store.js";

const roots: string[] = [];
const open: DatabaseSync[] = [];
afterEach(async () => {
  for (const db of open.splice(0)) if (db.isOpen) db.close();
  await Promise.all(roots.splice(0).map((root) => rm(root, { recursive: true, force: true })));
});

const plenty = async () => 1e15;

/** WAL 库：写入约 4 MB 后删除，留下可回收空闲页。 */
async function bloatedDb(
  options: { presencePid?: number; presenceSession?: "exists" | "missing" | "purged" } = {},
) {
  const root = await mkdtemp(join(tmpdir(), "storage-compaction-"));
  roots.push(root);
  await mkdir(join(root, "db"), { recursive: true });
  const dbPath = join(root, "db", "db.sqlite");
  const db = new DatabaseSync(dbPath);
  db.exec("pragma journal_mode = wal");
  db.exec("create table blob_rows(id integer primary key, body text)");
  db.exec(
    "create table session_runtime_presence(session_id text primary key, owner_id text, process_id integer, heartbeat_at integer)",
  );
  // 驻留行指向的会话与删除凭据（与会话库同名的最小表）。
  db.exec("create table session(id text primary key)");
  db.exec("create table session_purge(session_id text primary key, state text)");
  if (options.presenceSession !== "missing") db.exec("insert into session values('s')");
  if (options.presenceSession === "purged")
    db.exec("insert into session_purge values('s', 'deleted')");
  // 维护租约所在的表（与会话库 schema 相同）。
  db.exec(`create table local_setting(scope text not null, scope_id text not null, namespace text not null,
    key text not null, value text not null, schema_version integer not null, time_created integer not null,
    time_updated integer not null, primary key(scope, scope_id, namespace, key))`);
  const insert = db.prepare("insert into blob_rows(body) values(?)");
  db.exec("begin");
  for (let i = 0; i < 1000; i += 1) insert.run("x".repeat(4096));
  db.exec("commit");
  db.exec("delete from blob_rows where id > 10");
  if (options.presencePid !== undefined)
    db.prepare("insert into session_runtime_presence values('s', 'o', ?, ?)").run(
      options.presencePid,
      Date.now(),
    );
  db.prepare("pragma wal_checkpoint(TRUNCATE)").get();
  db.close();
  return { root, dbPath };
}

describe("数据库压缩", () => {
  it("统计可回收空间，压缩后文件变小且数据保留", async () => {
    const { dbPath } = await bloatedDb();
    const before = await inspectStorage({ dbPath, diskFree: plenty });
    expect(before).toMatchObject({ kind: "stats", dbPath, diskFreeBytes: 1e15 });
    expect(before.reclaimableBytes).toBeGreaterThan(3_000_000);
    expect(before.liveBytes).toBeGreaterThan(0);

    const report = await compactDatabase({ dbPath, diskFree: plenty, isProcessAlive: () => true });

    expect(report.status).toBe("compacted");
    expect(report.afterBytes).toBeLessThan(report.beforeBytes - 3_000_000);
    const after = await inspectStorage({ dbPath, diskFree: plenty });
    expect(after.reclaimableBytes).toBe(0);
    const db = new DatabaseSync(dbPath);
    open.push(db);
    expect(db.prepare("select count(*) as n from blob_rows").get()?.n).toBe(10);
  });

  it("另一连接持有写事务时报告 busy，不挂起、不改库", async () => {
    const { dbPath } = await bloatedDb();
    const writer = new DatabaseSync(dbPath);
    open.push(writer);
    writer.exec("begin immediate");
    const startedAt = Date.now();

    const report = await compactDatabase({
      dbPath,
      diskFree: plenty,
      busyTimeoutMs: 50,
      isProcessAlive: () => true,
    });

    expect(report.status).toBe("busy");
    expect(Date.now() - startedAt).toBeLessThan(5_000);
    expect(report.afterBytes).toBe(report.beforeBytes);
    writer.exec("rollback");
  });

  it("另一连接持有读事务时 checkpoint 返回 busy：报告 busy 且不 VACUUM", async () => {
    const { dbPath } = await bloatedDb();
    const writer = new DatabaseSync(dbPath);
    open.push(writer);
    // 让 WAL 里有帧，读者的快照才会落在 WAL 上。
    writer.prepare("insert into blob_rows(body) values('fresh')").run();
    const reader = new DatabaseSync(dbPath);
    open.push(reader);
    reader.exec("begin");
    expect(reader.prepare("select count(*) as n from blob_rows").get()?.n).toBe(11);
    const freeBefore = (writer.prepare("pragma freelist_count").get() as { freelist_count: number })
      .freelist_count;

    const report = await compactDatabase({
      dbPath,
      diskFree: plenty,
      busyTimeoutMs: 50,
      isProcessAlive: () => true,
    });

    expect(report).toMatchObject({ status: "busy" });
    reader.exec("rollback");
    // 没有执行 VACUUM：空闲页还在；租约已释放，下一次可以直接压缩。
    expect(
      (writer.prepare("pragma freelist_count").get() as { freelist_count: number }).freelist_count,
    ).toBe(freeBefore);
    expect(
      writer
        .prepare("select count(*) as n from local_setting where key = 'maintenance-lease'")
        .get()?.n,
    ).toBe(0);
    expect(
      await compactDatabase({ dbPath, diskFree: plenty, isProcessAlive: () => true }),
    ).toMatchObject({ status: "compacted" });
  });

  it("保留期清理持有维护租约时压缩报告 busy", async () => {
    const { dbPath } = await bloatedDb();
    const db = new DatabaseSync(dbPath);
    open.push(db);
    acquireMaintenanceLease(db, {
      runId: "retention-run",
      kind: "retention",
      now: Date.now(),
      force: true,
      minIntervalMs: 0,
      staleAfterMs: 60_000,
      isProcessAlive: () => true,
    });
    expect(
      await compactDatabase({ dbPath, diskFree: plenty, isProcessAlive: () => true }),
    ).toMatchObject({ status: "busy", message: expect.stringMatching(/cleanup/) });
  });

  it("其他存活进程登记了会话运行态时报告 busy；已退出进程的登记不算", async () => {
    const foreignPid = process.pid + 1;
    const alive = await bloatedDb({ presencePid: foreignPid });
    expect(
      await compactDatabase({ dbPath: alive.dbPath, diskFree: plenty, isProcessAlive: () => true }),
    ).toMatchObject({ status: "busy" });

    const dead = await bloatedDb({ presencePid: foreignPid });
    expect(
      await compactDatabase({ dbPath: dead.dbPath, diskFree: plenty, isProcessAlive: () => false }),
    ).toMatchObject({ status: "compacted" });
    // 死进程的行在压缩开始时被清掉（审查三 P1-2）。
    const check = new DatabaseSync(dead.dbPath);
    open.push(check);
    expect(check.prepare("select count(*) as n from session_runtime_presence").get()?.n).toBe(0);
  });

  it("会话已不存在或已被清除的驻留行即使 pid 被复用（仍在运行）也不挡压缩", async () => {
    const foreignPid = process.pid + 1;
    for (const presenceSession of ["missing", "purged"] as const) {
      const { dbPath } = await bloatedDb({ presencePid: foreignPid, presenceSession });
      expect(
        await compactDatabase({ dbPath, diskFree: plenty, isProcessAlive: () => true }),
      ).toMatchObject({ status: "compacted" });
    }
  });

  it("拿到租约后清掉崩溃留下的写入日志", async () => {
    const { dbPath } = await bloatedDb();
    const setup = new DatabaseSync(dbPath);
    setup.exec(`create table session_purge_scan(run_id text primary key, started_at integer not null);
      create table session_purge_reference_log(table_name text not null, row_id integer not null,
        primary key(table_name, row_id)) without rowid;
      insert into session_purge_scan values('crashed', 1);
      insert into session_purge_reference_log values('part', 7);`);
    setup.close();
    expect(
      await compactDatabase({ dbPath, diskFree: plenty, isProcessAlive: () => true }),
    ).toMatchObject({ status: "compacted" });
    const check = new DatabaseSync(dbPath);
    open.push(check);
    expect(check.prepare("select count(*) as n from session_purge_scan").get()?.n).toBe(0);
    expect(check.prepare("select count(*) as n from session_purge_reference_log").get()?.n).toBe(0);
  });

  it("库还不存在时统计报告空库，压缩不新建文件", async () => {
    const root = await mkdtemp(join(tmpdir(), "storage-compaction-missing-"));
    roots.push(root);
    const dbPath = join(root, "db", "db.sqlite");
    expect(await inspectStorage({ dbPath, diskFree: plenty })).toMatchObject({
      kind: "stats",
      dbBytes: 0,
      liveBytes: 0,
      reclaimableBytes: 0,
    });
    expect(await compactDatabase({ dbPath, diskFree: plenty })).toMatchObject({
      status: "failed",
      beforeBytes: 0,
    });
    expect(existsSync(dbPath)).toBe(false);
    // 只剩游离的 -wal：同样不打开（打开会凭空建出空库）。
    await mkdir(join(root, "db"), { recursive: true });
    await writeFile(`${dbPath}-wal`, "stray");
    expect(await compactDatabase({ dbPath, diskFree: plenty })).toMatchObject({
      status: "failed",
      beforeBytes: 0,
    });
    expect(await inspectStorage({ dbPath, diskFree: plenty })).toMatchObject({ dbBytes: 0 });
    expect(existsSync(dbPath)).toBe(false);
  });

  it("可用空间不足时拒绝，并报告所需字节", async () => {
    const { dbPath } = await bloatedDb();
    const report = await compactDatabase({
      dbPath,
      diskFree: async () => 1024,
      isProcessAlive: () => true,
    });
    expect(report.status).toBe("insufficient-disk");
    expect(report.volume).toBe("database");
    expect(report.requiredBytes).toBeGreaterThan(64 * 1024 * 1024);
    expect(report.diskFreeBytes).toBe(1024);
    expect(report.afterBytes).toBe(report.beforeBytes);
  });

  it("库与临时目录在不同卷时按各自的卷判断，并报告不足那个卷自己的数字", async () => {
    const { dbPath, root } = await bloatedDb();
    const tempDir = join(root, "temp-volume");
    const live = (await inspectStorage({ dbPath, diskFree: plenty })).liveBytes;
    // 库所在卷充足，临时卷只有 live bytes：不够 live + 64 MB 余量。
    const tempShort = await compactDatabase({
      dbPath,
      tempDir,
      diskFree: async (path) => (path === tempDir ? live : 1e15),
      isProcessAlive: () => true,
    });
    expect(tempShort).toMatchObject({
      status: "insufficient-disk",
      volume: "temp",
      requiredBytes: live + 64 * 1024 * 1024,
      diskFreeBytes: live,
    });
    // 库所在卷不足、临时卷充足：报告库所在卷的需求与可用空间。
    const dbShort = await compactDatabase({
      dbPath,
      tempDir,
      diskFree: async (path) => (path === tempDir ? 1e15 : 2048),
      isProcessAlive: () => true,
    });
    expect(dbShort).toMatchObject({
      status: "insufficient-disk",
      volume: "database",
      diskFreeBytes: 2048,
    });
    expect(dbShort.requiredBytes).toBeGreaterThanOrEqual(2 * live + 64 * 1024 * 1024);
    // 两个卷都充足：压缩成功。
    expect(
      await compactDatabase({ dbPath, tempDir, diskFree: plenty, isProcessAlive: () => true }),
    ).toMatchObject({ status: "compacted" });
  });
});

describe("storage-maintenance 命令", () => {
  const capture = () => {
    const chunks: string[] = [];
    return { chunks, stream: { write: (chunk: string) => chunks.push(chunk) } };
  };

  it("用法错误返回 1 并写 stderr", async () => {
    const { dbPath, root } = await bloatedDb();
    for (const argv of [[], ["bogus"], ["stats", "extra"], ["retention", "--task-days", "90"]]) {
      const out = capture();
      const err = capture();
      expect(
        await runStorageMaintenanceCommand({
          argv,
          stdout: out.stream,
          stderr: err.stream,
          dbPath,
          cliStorageRoot: join(root, "cli"),
        }),
      ).toBe(1);
      expect(out.chunks).toEqual([]);
      expect(err.chunks.join("")).not.toBe("");
    }
  });

  it("stats 与 retention 输出 NDJSON", async () => {
    const root = await mkdtemp(join(tmpdir(), "storage-command-"));
    roots.push(root);
    const dbPath = join(root, "db", "db.sqlite");
    const out = capture();
    const run = (argv: string[]) =>
      runStorageMaintenanceCommand({
        argv,
        stdout: out.stream,
        stderr: capture().stream,
        dbPath,
        cliStorageRoot: join(root, "cli"),
      });
    // retention 先经正常入口建库迁移，空库也能完成。
    expect(await run(["retention", "--subagent-days", "14", "--task-days", "off"])).toBe(0);
    expect(await run(["stats"])).toBe(0);
    const lines = out.chunks
      .join("")
      .trim()
      .split("\n")
      .map((line) => JSON.parse(line));
    expect(lines.at(-2)).toMatchObject({
      kind: "retention",
      status: "completed",
      deletedSessions: 0,
    });
    expect(lines.at(-1)).toMatchObject({ kind: "stats", dbPath });
  });
});
