// 保留期清理的并发与崩溃安全：写入日志的租约校验、残留日志清理、死驻留行清扫、upsert 守卫与
// busy 读路径（审查三）。规格 2026-12-07-storage-retention-and-compaction.md §2.4、§2.5、§4。只用临时库。
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { afterEach, describe, expect, it } from "vitest";
import type { MessagePart, SessionId } from "@zcode/contracts";
import { createNodeSessionDataFiles } from "../src/storage/session-data-files/index.js";
import { SqliteSessionStore } from "../src/storage/session-store/sqlite-session-store.js";
import { deleteSessionRows } from "../src/storage/session-store/repositories/sessions.js";
import { scanArtifactReferences } from "../src/storage/maintenance/artifact-references.js";
import { runRetention } from "../src/storage/maintenance/retention.js";
import {
  MaintenanceLeaseLostError,
  acquireMaintenanceLease,
  startReferenceLog,
  stopReferenceLog,
} from "../src/storage/maintenance/retention-store.js";

const DAY = 24 * 60 * 60 * 1000;
const NOW = Date.UTC(2026, 11, 8);
const DEAD_PID = 2_000_000_001;
const policy = { subagentDays: 14, taskDays: 90 };
const off = { subagentDays: null, taskDays: null };

const roots: string[] = [];
const closers: Array<() => void> = [];
afterEach(async () => {
  for (const close of closers.splice(0)) close();
  await Promise.all(roots.splice(0).map((root) => rm(root, { recursive: true, force: true })));
});

async function fixture() {
  const root = await mkdtemp(join(tmpdir(), "storage-retention-safety-"));
  roots.push(root);
  const dbPath = join(root, "db", "db.sqlite");
  (await SqliteSessionStore.open({ dbPath })).close();
  const db = new DatabaseSync(dbPath, { timeout: 1000 });
  closers.push(() => db.isOpen && db.close());
  db.exec("pragma foreign_keys = on");
  const files = createNodeSessionDataFiles({
    cliStorageRoot: join(root, "cli"),
    memoryRoot: () => {
      throw new Error("unused");
    },
  });
  const addSession = (id: string, ageDays: number) => {
    const at = NOW - ageDays * DAY;
    db.prepare(
      `insert into session(id, project_id, task_type, slug, directory, title, version, time_created, time_updated)
       values(?, 'project', 'interactive', ?, '/work', ?, '1', ?, ?)`,
    ).run(id, id, id, at, at);
  };
  let seq = 0;
  const addMessage = (sessionId: string, ageDays: number, partData = '{"type":"text"}') => {
    const at = NOW - ageDays * DAY;
    seq += 1;
    db.prepare(
      "insert into message(id, session_id, time_created, time_updated, data) values(?, ?, ?, ?, '{}')",
    ).run(`msg_${seq}`, sessionId, at, at);
    db.prepare(
      "insert into part(id, message_id, session_id, time_created, time_updated, data) values(?, ?, ?, ?, ?, ?)",
    ).run(`part_${seq}`, `msg_${seq}`, sessionId, at, at, partData);
    return { messageId: `msg_${seq}`, partId: `part_${seq}` };
  };
  const addPresence = (sessionId: string, owner: string, pid: number) =>
    db
      .prepare(
        "insert into session_runtime_presence(session_id, owner_id, process_id, heartbeat_at) values(?, ?, ?, ?)",
      )
      .run(sessionId, owner, pid, NOW);
  const count = (sql: string) => Number(db.prepare(sql).get()?.n);
  const deps = (overrides: { db?: DatabaseSync; sleep?: (ms: number) => Promise<void> } = {}) => ({
    db: overrides.db ?? db,
    files,
    now: () => NOW,
    isProcessAlive: (pid: number) => pid !== DEAD_PID,
    sleep: overrides.sleep ?? (async () => {}),
  });
  const leaveCrashedLog = () => {
    db.exec("insert into session_purge_scan(run_id, started_at) values('crashed', 1)");
    db.exec("insert into session_purge_reference_log(table_name, row_id) values('part', 1)");
  };
  return {
    root,
    dbPath,
    db,
    files,
    addSession,
    addMessage,
    addPresence,
    count,
    deps,
    leaveCrashedLog,
  };
}

/** prepare 命中 `match` 的语句时，`fail` 返回的错误被抛出（模拟 busy 或其他失败）。 */
function failingDb(db: DatabaseSync, match: string, fail: () => Error | undefined): DatabaseSync {
  return new Proxy(db, {
    get(target, prop) {
      if (prop === "prepare")
        return (sql: string) => {
          const statement = target.prepare(sql);
          if (!sql.includes(match)) return statement;
          const wrap =
            (method: "all" | "get" | "run" | "iterate") =>
            (...args: unknown[]) => {
              const error = fail();
              if (error) throw error;
              return (statement[method] as (...a: unknown[]) => unknown)(...args);
            };
          return { all: wrap("all"), get: wrap("get"), run: wrap("run"), iterate: wrap("iterate") };
        };
      const value = Reflect.get(target, prop, target);
      return typeof value === "function" ? value.bind(target) : value;
    },
  }) as DatabaseSync;
}

const busy = () => Object.assign(new Error("database is locked"), { errcode: 5 });

describe("写入日志与租约（审查三 P1-1）", () => {
  it("心跳超时后被接管的旧运行醒来，既不能清掉也不能关掉接管者的日志", async () => {
    const f = await fixture();
    const lease = (runId: string) =>
      acquireMaintenanceLease(f.db, {
        runId,
        kind: "retention",
        now: NOW,
        force: true,
        minIntervalMs: 0,
        staleAfterMs: DAY,
        // A 的持有者 pid 视为已死，B 可以接管。
        isProcessAlive: () => false,
      });
    expect(lease("run-a")).toEqual({ acquired: true });
    startReferenceLog(f.db, "run-a", NOW);
    expect(lease("run-b")).toEqual({ acquired: true });
    startReferenceLog(f.db, "run-b", NOW);
    f.addSession("kept", 1);
    f.addMessage("kept", 1, JSON.stringify({ url: "zcode-artifact://old/art" }));
    const logged = () => f.count("select count(*) as n from session_purge_reference_log");
    expect(logged()).toBe(1);

    // A 醒来重新开始：租约不属于它，事务回滚，B 的扫描行与日志都在。
    expect(() => startReferenceLog(f.db, "run-a", NOW)).toThrow(MaintenanceLeaseLostError);
    // A 结束：只删自己的行（已不存在），不清日志、不关日志。
    stopReferenceLog(f.db, "run-a");
    expect(
      f.db
        .prepare("select run_id from session_purge_scan")
        .all()
        .map((row) => row.run_id),
    ).toEqual(["run-b"]);
    expect(logged()).toBe(1);
    f.addMessage("kept", 1, JSON.stringify({ url: "zcode-artifact://old/art2" }));
    expect(logged()).toBe(2);

    // B 自己结束时才清空。
    stopReferenceLog(f.db, "run-b");
    expect(f.count("select count(*) as n from session_purge_scan")).toBe(0);
    expect(logged()).toBe(0);
  });

  it("租约已归别的运行、自己的扫描行是最后一行时，旧运行结束也不清日志", async () => {
    const f = await fixture();
    acquireMaintenanceLease(f.db, {
      runId: "run-a",
      kind: "retention",
      now: NOW,
      force: true,
      minIntervalMs: 0,
      staleAfterMs: DAY,
      isProcessAlive: () => false,
    });
    startReferenceLog(f.db, "run-a", NOW);
    f.addSession("kept", 1);
    f.addMessage("kept", 1, JSON.stringify({ url: "zcode-artifact://old/art" }));
    // B 拿到租约但还没开始记录。
    acquireMaintenanceLease(f.db, {
      runId: "run-b",
      kind: "retention",
      now: NOW,
      force: true,
      minIntervalMs: 0,
      staleAfterMs: DAY,
      isProcessAlive: () => false,
    });
    stopReferenceLog(f.db, "run-a");
    expect(f.count("select count(*) as n from session_purge_scan")).toBe(0);
    expect(f.count("select count(*) as n from session_purge_reference_log")).toBe(1);
  });
});

describe("残留写入日志（审查三 P2-2）", () => {
  it("扫描中崩溃留下的日志：之后规则关闭的运行清掉它并报 disabled", async () => {
    const f = await fixture();
    f.leaveCrashedLog();
    expect(await runRetention(f.deps(), { policy: off })).toMatchObject({
      status: "skipped",
      reason: "disabled",
    });
    expect(f.count("select count(*) as n from session_purge_scan")).toBe(0);
    expect(f.count("select count(*) as n from session_purge_reference_log")).toBe(0);
  });

  it("扫描中崩溃留下的日志：最小间隔内的运行清掉它并报 recent；别的运行持有租约时不动", async () => {
    const f = await fixture();
    const options = { policy, minIntervalMs: 20 * 60 * 60 * 1000 };
    expect(await runRetention(f.deps(), options)).toMatchObject({ status: "completed" });
    f.leaveCrashedLog();
    expect(await runRetention(f.deps(), options)).toMatchObject({
      status: "skipped",
      reason: "recent",
    });
    expect(f.count("select count(*) as n from session_purge_scan")).toBe(0);

    f.leaveCrashedLog();
    acquireMaintenanceLease(f.db, {
      runId: "other",
      kind: "retention",
      now: NOW,
      force: true,
      minIntervalMs: 0,
      staleAfterMs: DAY,
      isProcessAlive: () => true,
    });
    expect(await runRetention(f.deps(), { policy, force: true })).toMatchObject({
      status: "skipped",
      reason: "running",
    });
    expect(f.count("select count(*) as n from session_purge_scan")).toBe(1);
  });

  it("日志没能关闭时不记录本次运行", async () => {
    const f = await fixture();
    f.addSession("old", 120);
    const db = failingDb(f.db, "delete from session_purge_scan where run_id", () =>
      Object.assign(new Error("disk I/O error"), { errcode: 10 }),
    );
    expect(await runRetention(f.deps({ db }), { policy })).toMatchObject({
      status: "completed",
      deletedTaskIds: ["old"],
    });
    expect(
      f.count("select count(*) as n from local_setting where key = 'retention-last-run'"),
    ).toBe(0);
  });
});

describe("驻留行清扫（审查三 P1-2）", () => {
  it("运行开始时清掉死进程的驻留行，活进程的行保留", async () => {
    const f = await fixture();
    f.addSession("recent", 1);
    f.addPresence("recent", "crashed", DEAD_PID);
    f.addPresence("recent", "alive", process.pid);
    await runRetention(f.deps(), { policy });
    expect(
      f.db
        .prepare("select owner_id from session_runtime_presence order by owner_id")
        .all()
        .map((row) => row.owner_id),
    ).toEqual(["alive"]);
  });

  it("删除会话行时一并删除它们的驻留行", async () => {
    const f = await fixture();
    f.addSession("gone", 1);
    f.addSession("kept", 1);
    f.addPresence("gone", "o", process.pid);
    f.addPresence("kept", "o", process.pid);
    f.db.exec("begin immediate");
    deleteSessionRows(f.db, ["gone"]);
    f.db.exec("commit");
    expect(
      f.db
        .prepare("select session_id from session_runtime_presence")
        .all()
        .map((row) => row.session_id),
    ).toEqual(["kept"]);
  });
});

describe("upsert 守卫（审查三 P2-1）", () => {
  it("准入后，经仓库 savePart upsert 重写已持有引用的 part 成功；新 part 新增引用被拒绝", async () => {
    const f = await fixture();
    f.addSession("old", 120);
    f.addSession("kept", 1);
    const { messageId } = f.addMessage("kept", 1);
    const store = await SqliteSessionStore.open({ dbPath: f.dbPath });
    closers.push(() => store.close());
    const part = (id: string, text: string) =>
      ({
        id,
        messageID: messageId,
        sessionID: "kept" as SessionId,
        type: "text",
        text,
      }) as unknown as MessagePart;
    await store.savePart(part("part_ref", "see zcode-artifact://old/art_1"));
    const outcomes: Record<string, string> = {};
    const attempt = async (name: string, fn: () => Promise<void>) => {
      try {
        await fn();
        outcomes[name] = "ok";
      } catch (error) {
        outcomes[name] = String(error).includes("session-data.deleting")
          ? "refused"
          : String(error);
      }
    };
    const report = await runRetention(f.deps(), {
      policy,
      afterAdmission: async () => {
        await attempt("upsert keeps", () =>
          store.savePart(part("part_ref", "see zcode-artifact://old/art_1 (edited)")),
        );
        await attempt("upsert adds", () =>
          store.savePart(
            part("part_ref", "see zcode-artifact://old/art_1 and zcode-artifact://old/art_2"),
          ),
        );
        await attempt("new part", () =>
          store.savePart(part("part_new", "see zcode-artifact://old/art_3")),
        );
        outcomes.retained = String(
          f.db
            .prepare("select retained_artifacts as r from session_purge where session_id = 'old'")
            .get()?.r,
        );
      },
    });
    expect(report).toMatchObject({ status: "completed", deletedTaskIds: ["old"] });
    expect(outcomes).toEqual({
      "upsert keeps": "ok",
      "upsert adds": "refused",
      "new part": "refused",
      // 准入时写 '[]'（审查三 P3-1），真实列表在排空日志后写入。
      retained: "[]",
    });
  });
});

describe("busy 读路径与扫描起点（审查三 P3-3）", () => {
  it("统计中断凭据一直 busy 时报告 failed/busy，不抛错", async () => {
    const f = await fixture();
    const db = failingDb(f.db, "select count(*) as n from session_purge", busy);
    expect(await runRetention(f.deps({ db }), { policy })).toMatchObject({
      status: "failed",
      reason: "busy",
    });
  });

  it("读取规划事实一直 busy 时报告 failed/busy，不留下 deleting 凭据并释放租约", async () => {
    const f = await fixture();
    f.addSession("old", 120);
    const waits: number[] = [];
    const db = failingDb(f.db, "as purging", busy);
    expect(
      await runRetention(f.deps({ db, sleep: async (ms) => void waits.push(ms) }), { policy }),
    ).toMatchObject({ status: "failed", reason: "busy", deletedTasks: 0 });
    expect(waits).toEqual([100, 200, 400, 800, 1600]);
    expect(f.count("select count(*) as n from session_purge")).toBe(0);
    expect(f.count("select count(*) as n from local_setting where key = 'maintenance-lease'")).toBe(
      0,
    );
    expect(f.count("select count(*) as n from session_purge_scan")).toBe(0);
  });

  it("扫描从 min(rowid) 开始，不空转前面的 rowid 段", async () => {
    const f = await fixture();
    f.addSession("old", 120);
    f.addSession("kept", 1);
    const { messageId } = f.addMessage("kept", 1);
    f.db
      .prepare(
        "insert into part(rowid, id, message_id, session_id, time_created, time_updated, data) values(?, ?, ?, 'kept', 1, 1, ?)",
      )
      .run(5_000_000, "far", messageId, JSON.stringify({ url: "zcode-artifact://old/art_far" }));
    f.db.exec("delete from part where id != 'far'");
    let pauses = 0;
    const index = await scanArtifactReferences(f.db, new Set(["old"]), {
      rowidChunk: 100,
      pause: async () => {
        pauses += 1;
      },
    });
    expect([...(index.get("old")?.keys() ?? [])]).toEqual(["art_far"]);
    expect(pauses).toBeLessThan(50);
  });
});
