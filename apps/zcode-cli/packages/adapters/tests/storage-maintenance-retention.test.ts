import { mkdir, mkdtemp, readFile, readdir, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { afterEach, describe, expect, it } from "vitest";
import { createNodeSessionDataFiles } from "../src/storage/session-data-files/index.js";
import { SqliteSessionStore } from "../src/storage/session-store/sqlite-session-store.js";
import type { RetentionProgress } from "../src/storage/maintenance/contract.js";
import { runRetention } from "../src/storage/maintenance/retention.js";
import { planRetention } from "../src/storage/maintenance/retention-plan.js";
import {
  acquireMaintenanceLease,
  admitRetentionBatch,
  loadRetentionFacts,
  treeActivity,
} from "../src/storage/maintenance/retention-store.js";
import { parseRetentionArguments } from "../src/storage/maintenance/command.js";

const DAY = 24 * 60 * 60 * 1000;
const NOW = Date.UTC(2026, 11, 7);
const DEAD_PID = 2_000_000_001;
const policy = { subagentDays: 14, taskDays: 90 };

const roots: string[] = [];
const dbs: DatabaseSync[] = [];
afterEach(async () => {
  for (const db of dbs.splice(0)) if (db.isOpen) db.close();
  await Promise.all(roots.splice(0).map((root) => rm(root, { recursive: true, force: true })));
});

async function fixture() {
  const root = await mkdtemp(join(tmpdir(), "storage-retention-"));
  roots.push(root);
  const dbPath = join(root, "db", "db.sqlite");
  // 走正常入口迁移出完整 schema（session_purge、守卫触发器等）。
  (await SqliteSessionStore.open({ dbPath })).close();
  const db = new DatabaseSync(dbPath, { timeout: 1000 });
  dbs.push(db);
  db.exec("pragma foreign_keys = on");
  const cli = join(root, "cli");
  const files = createNodeSessionDataFiles({
    cliStorageRoot: cli,
    memoryRoot: () => {
      throw new Error("unused");
    },
  });
  const addSession = (
    id: string,
    ageDays: number,
    options: { parent?: string; type?: string; deletedDaysAgo?: number } = {},
  ) => {
    const at = NOW - ageDays * DAY;
    db.prepare(
      `insert into session(id, project_id, parent_id, task_type, slug, directory, title, version,
         time_created, time_updated, time_deleted)
       values(?, 'project', ?, ?, ?, '/work', ?, '1', ?, ?, ?)`,
    ).run(
      id,
      options.parent ?? null,
      options.type ?? (options.parent ? "subagent_child" : "interactive"),
      id,
      id,
      at,
      at,
      options.deletedDaysAgo === undefined ? null : NOW - options.deletedDaysAgo * DAY,
    );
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
  };
  const addFiles = async (sessionId: string, artifactIds: string[] = []) => {
    await mkdir(join(cli, "agents", sessionId), { recursive: true });
    await writeFile(join(cli, "agents", sessionId, "output.txt"), "output");
    await mkdir(join(cli, "rollout"), { recursive: true });
    await writeFile(join(cli, "rollout", `model-io-${sessionId}.jsonl`), "{}\n");
    if (artifactIds.length) await mkdir(join(cli, "artifacts", sessionId), { recursive: true });
    for (const id of artifactIds)
      await writeFile(join(cli, "artifacts", sessionId, `${id}.png`), "png");
  };
  const exists = async (...parts: string[]) =>
    stat(join(cli, ...parts)).then(
      () => true,
      () => false,
    );
  const sessionIds = () =>
    (db.prepare("select id from session order by id").all() as Array<{ id: string }>).map(
      (row) => row.id,
    );
  const addPresence = (
    sessionId: string,
    owner: string,
    pid: number,
    heartbeatAt: number | null = NOW,
  ) =>
    db
      .prepare(
        "insert into session_runtime_presence(session_id, owner_id, process_id, heartbeat_at) values(?, ?, ?, ?)",
      )
      .run(sessionId, owner, pid, heartbeatAt);
  const addReceipt = (sessionId: string, rootId: string, operationId: string, retained = "[]") =>
    db
      .prepare("insert into session_purge values(?, ?, ?, ?, '/work', null, 'deleting')")
      .run(sessionId, rootId, operationId, retained);
  const run = (overrides: Parameters<typeof runRetention>[1] = { policy }) =>
    runRetention(
      {
        db,
        files,
        now: () => NOW,
        isProcessAlive: (pid) => pid !== DEAD_PID,
        sleep: async () => {},
      },
      overrides,
    );
  return {
    db,
    dbPath,
    cli,
    files,
    addSession,
    addMessage,
    addFiles,
    addPresence,
    addReceipt,
    exists,
    sessionIds,
    run,
  };
}

describe("保留期清理执行", () => {
  it("删除旧任务整棵与新任务里的空闲 subagent，保留其余并清理文件", async () => {
    const f = await fixture();
    f.addSession("old_task", 120);
    f.addSession("old_task_sub", 120, { parent: "old_task" });
    f.addSession("new_task", 1);
    f.addSession("new_task_old_sub", 30, { parent: "new_task" });
    f.addSession("new_task_new_sub", 3, { parent: "new_task" });
    // session.time_updated 很旧，但最新消息是昨天：活动时间取最大值，保留。
    f.addSession("old_row_new_message", 200);
    f.addMessage("old_row_new_message", 1);
    // 软删除超过期限的任务也删除。
    f.addSession("soft_deleted", 100, { deletedDaysAgo: 95 });
    // 刚软删除的旧任务：删除时间计入活动，保留到期满。
    f.addSession("just_deleted", 200, { deletedDaysAgo: 2 });
    for (const id of ["old_task", "old_task_sub", "new_task_old_sub", "new_task"])
      await f.addFiles(id);

    const report = await f.run();

    expect(report).toMatchObject({
      status: "completed",
      deletedTasks: 2,
      deletedSubagents: 1,
      deletedSessions: 4,
      failed: [],
    });
    expect(report.deletedTaskIds.sort()).toEqual(["old_task", "soft_deleted"]);
    expect(f.sessionIds()).toEqual([
      "just_deleted",
      "new_task",
      "new_task_new_sub",
      "old_row_new_message",
    ]);
    expect(await f.exists("agents", "old_task")).toBe(false);
    expect(await f.exists("agents", "old_task_sub")).toBe(false);
    expect(await f.exists("rollout", "model-io-new_task_old_sub.jsonl")).toBe(false);
    expect(await f.exists("agents", "new_task")).toBe(true);
    expect(report.fileBytes).toBeGreaterThan(0);
    // 删除凭据作为墓碑保留，状态为 deleted。
    expect(
      f.db
        .prepare("select distinct state from session_purge")
        .all()
        .map((row) => row.state),
    ).toEqual(["deleted"]);
  });

  it("存活进程的运行态、待处理输入、活动目标与 Host 排除保留整棵根树；死进程的运行态不算", async () => {
    const f = await fixture();
    for (const id of ["presence", "dead_presence", "input", "goal", "excluded"]) {
      f.addSession(id, 120);
      f.addSession(`${id}_sub`, 120, { parent: id });
    }
    f.addPresence("presence_sub", "other", process.pid);
    f.addPresence("dead_presence", "gone", DEAD_PID);
    f.db
      .prepare(
        `insert into session_input(id, session_id, kind, delivery, payload, admitted_sequence, status, time_created, time_updated)
         values('in_1', 'input', 'prompt', 'queue', '{}', 1, 'admitted', 0, 0)`,
      )
      .run();
    f.db
      .prepare(
        `insert into session_target(session_id, target_id, objective, status, time_created, time_updated)
         values('goal_sub', 't', 'o', 'active', 0, 0)`,
      )
      .run();

    const report = await f.run({ policy: { ...policy, excludeSessionIds: ["excluded"] } });

    expect(report.deletedTaskIds).toEqual(["dead_presence"]);
    expect(f.sessionIds()).toEqual([
      "excluded",
      "excluded_sub",
      "goal",
      "goal_sub",
      "input",
      "input_sub",
      "presence",
      "presence_sub",
    ]);
  });

  it("准入时复核：规划之后有新活动的树不删除", async () => {
    const f = await fixture();
    f.addSession("stale", 120);
    f.addSession("restructured", 120);
    const candidates = planRetention(
      loadRetentionFacts(f.db, { exclude: [], isProcessAlive: () => true, now: NOW }),
      { subagent: NOW - 14 * DAY, task: NOW - 90 * DAY },
    );
    expect(candidates.map((c) => c.rootId).sort()).toEqual(["restructured", "stale"]);
    f.addMessage("stale", 0);
    // 规划之后树结构变化（新挂了一个同样很旧的子会话）：成员与规划不同，保留。
    f.addSession("restructured_sub", 120, { parent: "restructured" });
    acquireMaintenanceLease(f.db, {
      runId: "run",
      kind: "retention",
      now: NOW,
      force: true,
      minIntervalMs: 0,
      staleAfterMs: DAY,
      isProcessAlive: () => true,
    });
    const admission = admitRetentionBatch(f.db, {
      candidates,
      runId: "run",
      operationId: "retention:run",
      exclude: new Set(),
      isProcessAlive: () => true,
      now: NOW,
    });
    expect(admission.admitted).toEqual([]);
    expect(admission.skipped.map((s) => s.reason)).toEqual(["changed", "changed"]);
    expect(f.db.prepare("select count(*) as n from session_purge").get()?.n).toBe(0);
  });

  it("活动时间为 0 / NULL 的会话不能证明空闲：整棵树保留（规划与准入）", async () => {
    const f = await fixture();
    f.addSession("zero_task", 120);
    f.addSession("zero_task_sub", 120, { parent: "zero_task" });
    f.db
      .prepare("update session set time_created = 0, time_updated = 0 where id = ?")
      .run("zero_task_sub");
    f.addSession("old_task", 120);
    expect(treeActivity(f.db, ["zero_task", "zero_task_sub"])).toBe(Number.POSITIVE_INFINITY);
    // time_deleted 为 NULL 不能让整个 max() 变成 NULL（原先被当成 0 而删除）。
    expect(treeActivity(f.db, ["old_task"])).toBe(NOW - 120 * DAY);
    const report = await f.run();
    expect(report.deletedTaskIds).toEqual(["old_task"]);
    expect(f.sessionIds()).toEqual(["zero_task", "zero_task_sub"]);
  });

  it("规划之后、准入之前写入的引用让附件保留；准入之后再写引用会被拒绝", async () => {
    const f = await fixture();
    f.addSession("old", 120);
    await f.addFiles("old", ["art_late", "art_gone"]);
    f.addSession("kept", 1);
    let refused: unknown;
    const report = await f.run({
      policy,
      // 第一条进度在规划之后、准入之前发出：模拟保留的会话恰在这时写入引用。
      onProgress: (p) => {
        if (p.done === 0)
          f.addMessage("kept", 0, JSON.stringify({ url: "zcode-artifact://old/art_late" }));
      },
      afterAdmission: () => {
        try {
          f.addMessage("kept", 0, JSON.stringify({ url: "zcode-artifact://old/art_gone" }));
        } catch (error) {
          refused = error;
        }
      },
    });
    expect(report.deletedTaskIds).toEqual(["old"]);
    expect(String(refused)).toMatch(/session-data\.deleting/);
    expect(await readdir(join(f.cli, "artifacts", "old"))).toEqual(["art_late.png"]);
  });

  it("删除保留任务下的 subagent 时清掉父会话目录里的 subagent 记录并留下墓碑", async () => {
    const f = await fixture();
    f.addSession("task", 1);
    f.addSession("subagent_agent_old", 30, { parent: "task" });
    f.addSession("subagent_agent_new", 1, { parent: "task" });
    const record = async (agentId: string, child: string) => {
      const dir = join(f.cli, "agents", "task", agentId);
      await mkdir(dir, { recursive: true });
      await writeFile(
        join(dir, "metadata.json"),
        JSON.stringify({ agentId, childSessionId: child, parentSessionId: "task", profileId: "p" }),
      );
      await writeFile(join(dir, "output.txt"), "output");
      await writeFile(join(dir, "task.output"), "task");
    };
    await record("agent_old", "subagent_agent_old");
    await record("agent_new", "subagent_agent_new");

    const report = await f.run();

    expect(report.deletedSubagents).toBe(1);
    expect((await readdir(join(f.cli, "agents", "task", "agent_old"))).sort()).toEqual([
      "purged.json",
    ]);
    expect(
      JSON.parse(await readFile(join(f.cli, "agents", "task", "agent_old", "purged.json"), "utf8")),
    ).toMatchObject({
      agentId: "agent_old",
      childSessionId: "subagent_agent_old",
      reason: "storage-cleanup",
    });
    expect((await readdir(join(f.cli, "agents", "task", "agent_new"))).sort()).toEqual([
      "metadata.json",
      "output.txt",
      "task.output",
    ]);
  });

  it("心跳过期但进程仍在（睡眠唤醒）的驻留行照样保护；进程已不在的不保护", async () => {
    const f = await fixture();
    f.addSession("stale_alive", 120);
    f.addSession("dead_presence", 120);
    f.addPresence("stale_alive", "sleeping", process.pid, NOW - 60 * 60_000);
    f.addPresence("dead_presence", "crashed", DEAD_PID, NOW);
    const report = await f.run();
    expect(report.deletedTaskIds).toEqual(["dead_presence"]);
    expect(f.sessionIds()).toEqual(["stale_alive"]);
  });

  it("扫描之后、准入之前插入或更新的引用由写入日志补上；准入后只拒绝新增引用", async () => {
    const f = await fixture();
    f.addSession("old", 120);
    await f.addFiles("old", ["art_insert", "art_update", "art_added", "art_existing", "art_gone"]);
    f.addSession("kept", 1);
    // 已存在的行：扫描时还没有引用，之后被原地更新（流式 part 的写法）。
    f.addMessage("kept", 1, '{"type":"text"}');
    // 已引用 art_existing 的行：准入后继续改写这一行不应失败。
    f.addMessage("kept", 1, JSON.stringify({ url: "zcode-artifact://old/art_existing" }));
    const partIds = (
      f.db.prepare("select id from part where session_id = 'kept' order by id").all() as Array<{
        id: string;
      }>
    ).map((row) => row.id);
    const outcomes: Record<string, string> = {};
    const attempt = (name: string, fn: () => void) => {
      try {
        fn();
        outcomes[name] = "ok";
      } catch (error) {
        outcomes[name] = String(error).includes("session-data.deleting")
          ? "refused"
          : String(error);
      }
    };
    let deletingDuringChunk = -1;
    const report = await f.run({
      policy,
      afterScan: () => {
        f.addMessage("kept", 0, JSON.stringify({ url: "zcode-artifact://old/art_insert" }));
        f.db
          .prepare("update part set data = ? where id = ?")
          .run(JSON.stringify({ url: "zcode-artifact://old/art_update" }), partIds[0]);
      },
      afterAdmission: () => {
        deletingDuringChunk = Number(
          f.db.prepare("select count(*) as n from session_purge where state = 'deleting'").get()?.n,
        );
        attempt("insert", () =>
          f.addMessage("kept", 0, JSON.stringify({ url: "zcode-artifact://old/art_gone" })),
        );
        attempt("update adds", () =>
          f.db.prepare("update part set data = ? where id = ?").run(
            JSON.stringify({
              url: "zcode-artifact://old/art_existing",
              more: "zcode-artifact://old/art_added",
            }),
            partIds[1],
          ),
        );
        attempt("update keeps", () =>
          f.db
            .prepare("update part set data = ? where id = ?")
            .run(
              JSON.stringify({ url: "zcode-artifact://old/art_existing", edited: 1 }),
              partIds[1],
            ),
        );
        attempt("no uri", () => f.addMessage("kept", 0, '{"type":"text"}'));
      },
    });
    expect(report).toMatchObject({ status: "completed", deletedTaskIds: ["old"], failed: [] });
    expect(deletingDuringChunk).toBe(1);
    expect(outcomes).toEqual({
      insert: "refused",
      "update adds": "refused",
      "update keeps": "ok",
      "no uri": "ok",
    });
    expect((await readdir(join(f.cli, "artifacts", "old"))).sort()).toEqual([
      "art_existing.png",
      "art_insert.png",
      "art_update.png",
    ]);
    // 运行结束后写入日志关闭并清空。
    expect(f.db.prepare("select count(*) as n from session_purge_scan").get()?.n).toBe(0);
    expect(f.db.prepare("select count(*) as n from session_purge_reference_log").get()?.n).toBe(0);
  });

  it("任一时刻至多一批处于 deleting", async () => {
    const f = await fixture();
    for (let i = 0; i < 7; i += 1) f.addSession(`old_${i}`, 100 + i);
    const seen: number[] = [];
    const report = await f.run({
      policy,
      batchSize: 3,
      afterAdmission: () => {
        seen.push(
          Number(
            f.db.prepare("select count(*) as n from session_purge where state = 'deleting'").get()
              ?.n,
          ),
        );
      },
    });
    expect(report.deletedTasks).toBe(7);
    expect(seen).toEqual([3, 3, 1]);
  });

  it("引用守卫：不含附件 URI 的写入不查凭据；含 URI 的只走 deleting 部分索引", async () => {
    const f = await fixture();
    const plan = (
      f.db
        .prepare(
          "explain query plan select 1 from session_purge where state='deleting' and instr(?, session_id) > 0",
        )
        .all("x") as Array<{ detail: string }>
    )
      .map((row) => row.detail)
      .join("\n");
    expect(plan).toContain("session_purge_deleting_idx");
    const trigger = String(
      f.db
        .prepare(
          "select sql from sqlite_master where name = 'session_purge_reference_part_data_update'",
        )
        .get()?.sql,
    );
    // 短路条件写在 exists 之前。
    expect(trigger.indexOf("instr(new.data, 'zcode-artifact://') > 0")).toBeLessThan(
      trigger.indexOf("exists("),
    );
  });

  it("引用扫描遇到 busy 时退避重试；一直 busy 时整次运行失败且不留下 deleting 凭据", async () => {
    const f = await fixture();
    f.addSession("old", 120);
    const flaky = (failures: number) => {
      let left = failures;
      return new Proxy(f.db, {
        get(target, prop) {
          if (prop === "prepare")
            return (sql: string) => {
              const statement = target.prepare(sql);
              if (!sql.includes("t.rowid > ?")) return statement;
              return {
                all: (...args: unknown[]) => {
                  if (left > 0) {
                    left -= 1;
                    throw Object.assign(new Error("database is locked"), { errcode: 5 });
                  }
                  return statement.all(...(args as []));
                },
              };
            };
          const value = Reflect.get(target, prop, target);
          return typeof value === "function" ? value.bind(target) : value;
        },
      }) as DatabaseSync;
    };
    const waits: number[] = [];
    const deps = (db: DatabaseSync) => ({
      db,
      files: f.files,
      now: () => NOW,
      isProcessAlive: () => true,
      sleep: async (ms: number) => {
        if (ms > 0) waits.push(ms);
      },
    });
    const failed = await runRetention(deps(flaky(1_000)), { policy });
    expect(failed).toMatchObject({ status: "failed", reason: "busy", deletedTasks: 0 });
    expect(f.db.prepare("select count(*) as n from session_purge").get()?.n).toBe(0);
    expect(waits.slice(0, 5)).toEqual([100, 200, 400, 800, 1600]);
    expect(
      f.db.prepare("select count(*) as n from local_setting where key = 'retention-last-run'").get()
        ?.n,
    ).toBe(0);
    const recovered = await runRetention(deps(flaky(2)), { policy });
    expect(recovered).toMatchObject({ status: "completed", deletedTaskIds: ["old"] });
  });

  it("准入复核与规划同一规则：根树里出现活动未知的会话时 subagent 子树不准入", async () => {
    const f = await fixture();
    f.addSession("task", 1);
    f.addSession("task_old_sub", 30, { parent: "task" });
    f.addSession("task_other_sub", 1, { parent: "task" });
    const candidates = planRetention(
      loadRetentionFacts(f.db, { exclude: [], isProcessAlive: () => true, now: NOW }),
      { subagent: NOW - 14 * DAY, task: NOW - 90 * DAY },
    );
    expect(candidates.map((c) => c.rootId)).toEqual(["task_old_sub"]);
    f.db
      .prepare("update session set time_created = 0, time_updated = 0 where id = ?")
      .run("task_other_sub");
    acquireMaintenanceLease(f.db, {
      runId: "run",
      kind: "retention",
      now: NOW,
      force: true,
      minIntervalMs: 0,
      staleAfterMs: DAY,
      isProcessAlive: () => true,
    });
    const admission = admitRetentionBatch(f.db, {
      candidates,
      runId: "run",
      operationId: "retention:run",
      exclude: new Set(),
      isProcessAlive: () => true,
      now: NOW,
    });
    expect(admission.admitted).toEqual([]);
    expect(admission.skipped.map((s) => s.reason)).toEqual(["changed"]);
  });

  it("有失败或留下 deleting 时不记录本次运行，下次启动不受最小间隔限制继续补完", async () => {
    const f = await fixture();
    f.addSession("old_a", 120);
    f.addSession("old_b", 121);
    let failOnce = true;
    const files = {
      ...f.files,
      removeSession: async (id: string, retained?: readonly string[]) => {
        if (id === "old_a" && failOnce) {
          failOnce = false;
          throw Object.assign(new Error("locked"), { code: "EBUSY" });
        }
        return f.files.removeSession(id, retained);
      },
    };
    const deps = {
      db: f.db,
      files,
      now: () => NOW,
      isProcessAlive: () => true,
      sleep: async () => {},
    };
    const options = { policy, minIntervalMs: 20 * 60 * 60 * 1000 };
    const first = await runRetention(deps, options);
    expect(first.failed).toEqual([{ sessionId: "old_a", code: "EBUSY" }]);
    expect(
      f.db.prepare("select count(*) as n from local_setting where key = 'retention-last-run'").get()
        ?.n,
    ).toBe(0);
    const second = await runRetention(deps, options);
    expect(second).toMatchObject({ status: "completed", resumed: 1, deletedTaskIds: ["old_a"] });
    expect(
      f.db.prepare("select count(*) as n from local_setting where key = 'retention-last-run'").get()
        ?.n,
    ).toBe(1);
    expect(await runRetention(deps, options)).toMatchObject({
      status: "skipped",
      reason: "recent",
    });
  });

  it("分批处理并逐批报告进度；树外仍引用的附件文件保留", async () => {
    const f = await fixture();
    for (let i = 0; i < 45; i += 1) f.addSession(`old_${String(i).padStart(2, "0")}`, 100 + i);
    await f.addFiles("old_00", ["art_kept", "art_gone"]);
    // 近期任务引用 old_00 的一个附件：该附件文件保留，其余文件删除。
    f.addSession("referrer", 1);
    f.addMessage("referrer", 1, JSON.stringify({ url: "zcode-artifact://old_00/art_kept" }));

    const progress: RetentionProgress[] = [];
    const report = await f.run({
      policy,
      batchSize: 20,
      referenceRowidChunk: 1,
      onProgress: (p) => progress.push(p),
    });

    expect(report.deletedTasks).toBe(45);
    expect(progress.map((p) => [p.done, p.total, p.deletedTrees])).toEqual([
      [0, 45, 0],
      [20, 45, 20],
      [40, 45, 40],
      [45, 45, 45],
    ]);
    expect(f.sessionIds()).toEqual(["referrer"]);
    expect(await readdir(join(f.cli, "artifacts", "old_00"))).toEqual(["art_kept.png"]);
    expect(await f.exists("agents", "old_00")).toBe(false);
    expect(
      JSON.parse(
        String(
          f.db
            .prepare("select retained_artifacts from session_purge where session_id='old_00'")
            .get()?.retained_artifacts,
        ),
      ),
    ).toEqual(["art_kept"]);
  });

  it("只补完保留期清理留下的 deleting 凭据，并把任务根计入报告；手动删除与在用的树不碰", async () => {
    const f = await fixture();
    f.addSession("half_deleted", 1);
    f.addSession("half_deleted_sub", 1, { parent: "half_deleted" });
    await f.addFiles("half_deleted", ["art_ref", "art_gone"]);
    f.addSession("half_sub_parent", 1);
    f.addSession("half_sub", 1, { parent: "half_sub_parent" });
    f.addSession("manual", 1);
    f.addSession("live_half", 1);
    f.addSession("referrer", 1);
    f.addMessage("referrer", 1, JSON.stringify({ url: "zcode-artifact://half_deleted/art_ref" }));
    // 驻留先于凭据登记（凭据存在后守卫触发器拒绝新驻留）。
    f.addPresence("live_half", "other", process.pid);
    // 保留列表 null：早期版本准入时写入、尚未扫描就中断的凭据；按空列表处理并重新扫描。
    f.addReceipt("half_deleted", "half_deleted", "retention:crashed", "null");
    f.addReceipt("half_deleted_sub", "half_deleted", "retention:crashed", "null");
    f.addReceipt("half_sub", "half_sub", "retention:crashed");
    f.addReceipt("manual", "manual", "deletion:user");
    f.addReceipt("live_half", "live_half", "retention:crashed");

    const report = await f.run();

    expect(report).toMatchObject({
      resumed: 2,
      deletedTaskIds: ["half_deleted"],
      deletedTasks: 1,
      deletedSubagents: 1,
      kept: { inUse: 1, changed: 0 },
    });
    expect(f.sessionIds()).toEqual(["half_sub_parent", "live_half", "manual", "referrer"]);
    expect(await f.exists("agents", "half_deleted")).toBe(false);
    // 补完时重新扫描引用：仍被引用的附件保留。
    expect(await readdir(join(f.cli, "artifacts", "half_deleted"))).toEqual(["art_ref.png"]);
    const states = Object.fromEntries(
      (
        f.db.prepare("select session_id, state from session_purge").all() as Array<{
          session_id: string;
          state: string;
        }>
      ).map((row) => [row.session_id, row.state]),
    );
    expect(states).toEqual({
      half_deleted: "deleted",
      half_deleted_sub: "deleted",
      half_sub: "deleted",
      manual: "deleting",
      live_half: "deleting",
    });
  });

  it("租约：同时只有一个运行；最小间隔内跳过，--force 忽略间隔；死进程、非法 pid、心跳超时的租约可接管", async () => {
    const f = await fixture();
    f.addSession("old", 120);
    const held = acquireMaintenanceLease(f.db, {
      runId: "other",
      kind: "retention",
      now: NOW,
      force: true,
      minIntervalMs: 0,
      staleAfterMs: DAY,
      isProcessAlive: () => true,
    });
    expect(held).toEqual({ acquired: true });
    expect(await f.run()).toMatchObject({ status: "skipped", reason: "running" });
    expect(f.sessionIds()).toEqual(["old"]);
    const setLease = (path: string, value: unknown) =>
      f.db
        .prepare(
          "update local_setting set value = json_set(value, ?, ?) where key = 'maintenance-lease'",
        )
        .run(path, value as number);

    // 非法 pid（0 会探测本进程组）不能算存活。
    setLease("$.pid", 0);
    expect(
      acquireMaintenanceLease(f.db, {
        runId: "third",
        kind: "retention",
        now: NOW,
        force: true,
        minIntervalMs: 0,
        staleAfterMs: DAY,
        isProcessAlive: () => true,
      }),
    ).toEqual({ acquired: true });
    // 心跳超时：即使 pid 被复用为存活进程也接管。
    setLease("$.heartbeatAt", NOW - 2 * DAY);
    expect(await f.run({ policy, minIntervalMs: 20 * 60 * 60 * 1000 })).toMatchObject({
      status: "completed",
      deletedTasks: 1,
    });
    expect(
      f.db.prepare("select count(*) as n from local_setting where key = 'maintenance-lease'").get()
        ?.n,
    ).toBe(0);

    f.addSession("old_2", 120);
    expect(await f.run({ policy, minIntervalMs: 20 * 60 * 60 * 1000 })).toMatchObject({
      status: "skipped",
      reason: "recent",
    });
    expect(await f.run({ policy, minIntervalMs: 20 * 60 * 60 * 1000, force: true })).toMatchObject({
      status: "completed",
      deletedTaskIds: ["old_2"],
    });
  });

  it("持有者进程已退出时接管租约", async () => {
    const f = await fixture();
    f.addSession("old", 120);
    acquireMaintenanceLease(f.db, {
      runId: "dead",
      kind: "compaction",
      now: NOW,
      force: true,
      minIntervalMs: 0,
      staleAfterMs: DAY,
      isProcessAlive: () => true,
    });
    f.db
      .prepare(
        "update local_setting set value = json_set(value, '$.pid', ?) where key = 'maintenance-lease'",
      )
      .run(DEAD_PID);
    expect(await f.run()).toMatchObject({ status: "completed", deletedTaskIds: ["old"] });
  });

  it("租约在运行中被接管时立即停止，不删行、不释放别人的租约", async () => {
    const f = await fixture();
    f.addSession("old", 120);
    await f.addFiles("old");
    const report = await f.run({
      policy,
      afterAdmission: () => {
        f.db
          .prepare(
            "update local_setting set value = json_set(value, '$.runId', 'thief') where key = 'maintenance-lease'",
          )
          .run();
      },
    });
    expect(report).toMatchObject({ status: "failed", reason: "lease-lost", deletedTasks: 0 });
    expect(f.sessionIds()).toEqual(["old"]);
    expect(await f.exists("agents", "old")).toBe(true);
    expect(f.db.prepare("select state from session_purge").get()?.state).toBe("deleting");
    expect(
      JSON.parse(
        String(
          f.db.prepare("select value from local_setting where key = 'maintenance-lease'").get()
            ?.value,
        ),
      ).runId,
    ).toBe("thief");
  });

  it("两条规则都关闭时不选新树，但仍补完中断的保留期凭据；没有可补完的才报 disabled", async () => {
    const f = await fixture();
    f.addSession("old", 400);
    const off = { policy: { subagentDays: null, taskDays: null } };
    expect(await f.run(off)).toMatchObject({ status: "skipped", reason: "disabled" });
    expect(f.sessionIds()).toEqual(["old"]);
    expect(
      f.db.prepare("select count(*) as n from local_setting where key = 'maintenance-lease'").get()
        ?.n,
    ).toBe(0);

    f.addSession("stuck", 400);
    f.addReceipt("stuck", "stuck", "retention:crashed");
    expect(await f.run(off)).toMatchObject({
      status: "completed",
      resumed: 1,
      deletedTaskIds: ["stuck"],
    });
    expect(f.sessionIds()).toEqual(["old"]);
  });

  it("写锁被其他连接占住时该批记为 busy 失败，不挂起", async () => {
    const f = await fixture();
    f.addSession("old", 120);
    const other = new DatabaseSync(f.dbPath, { timeout: 1 });
    dbs.push(other);
    // 先取得租约，再让另一连接占住写锁，模拟正在写的后端。
    f.db.exec("pragma busy_timeout = 1");
    const runPromise = runRetention(
      {
        db: f.db,
        files: f.files,
        now: () => NOW,
        isProcessAlive: () => true,
        sleep: async () => {
          if (!other.isTransaction) other.exec("begin immediate");
        },
      },
      { policy },
    );
    const report = await runPromise;
    if (other.isTransaction) other.exec("rollback");
    expect(report.status).toBe("completed");
    expect(report.failed.map((entry) => entry.code)).toContain("busy");
  });
});

describe("storage-maintenance retention 参数", () => {
  it("要求显式给出两个天数，接受 off", () => {
    expect(
      parseRetentionArguments([
        "--subagent-days",
        "14",
        "--task-days",
        "off",
        "--min-interval-hours",
        "20",
        "--exclude",
        "sess_a",
        "--force",
      ]),
    ).toEqual({
      policy: { subagentDays: 14, taskDays: null, excludeSessionIds: ["sess_a"] },
      force: true,
      minIntervalMs: 20 * 60 * 60 * 1000,
      batchSize: undefined,
    });
    expect(() => parseRetentionArguments(["--subagent-days", "14"])).toThrow(/--task-days/);
    expect(() => parseRetentionArguments(["--subagent-days", "0", "--task-days", "1"])).toThrow();
    expect(() => parseRetentionArguments(["--bogus"])).toThrow(/Unknown/);
  });
});
