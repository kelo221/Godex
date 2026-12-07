// 会话驻留（session_runtime_presence）：引用计数、心跳与存活判定。规格 2026-12-07-storage-retention-and-compaction.md §2.4、§3。
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import type { SessionId } from "@zcode/contracts";
import { SqliteSessionStore } from "../src/storage/session-store/sqlite-session-store.js";
import { isPresenceLive, isProcessAlive } from "../src/storage/session-store/rows.js";

type RawDb = {
  prepare(sql: string): {
    get(...args: unknown[]): Record<string, unknown> | undefined;
    all(...args: unknown[]): Array<Record<string, unknown>>;
    run(...args: unknown[]): unknown;
  };
};
const rawDb = (store: SqliteSessionStore) => (store as unknown as { db: RawDb }).db;

const roots: string[] = [];
afterEach(async () => {
  await Promise.all(roots.splice(0).map((root) => rm(root, { recursive: true, force: true })));
});

async function openStore() {
  const root = await mkdtemp(join(tmpdir(), "session-presence-"));
  roots.push(root);
  return SqliteSessionStore.open({ dbPath: join(root, "db.sqlite") });
}

describe("会话驻留", () => {
  it("同一会话登记两次、释放一次时驻留行仍在；全部释放后才删除", async () => {
    const store = await openStore();
    try {
      const id = "ses_presence" as SessionId;
      await store.registerSessionRuntime(id);
      await store.registerSessionRuntime(id);
      expect(await store.listLiveRuntimeSessionIds()).toEqual([id]);
      await store.unregisterSessionRuntime(id);
      expect(await store.listLiveRuntimeSessionIds()).toEqual([id]);
      await store.unregisterSessionRuntime(id);
      expect(await store.listLiveRuntimeSessionIds()).toEqual([]);
    } finally {
      store.close();
    }
  });

  it("登记时写入心跳时间", async () => {
    const store = await openStore();
    try {
      const before = Date.now();
      await store.registerSessionRuntime("ses_heartbeat" as SessionId);
      const row = (
        store as unknown as {
          db: { prepare(sql: string): { get(): { heartbeat_at: number } | undefined } };
        }
      ).db
        .prepare("select heartbeat_at from session_runtime_presence")
        .get();
      expect(row?.heartbeat_at).toBeGreaterThanOrEqual(before);
    } finally {
      store.close();
    }
  });

  it("非法 pid 不算存活；存活只看进程，心跳过期（睡眠唤醒）的活进程仍算存活", () => {
    for (const pid of [0, -1, 1.5, Number.NaN, Number.POSITIVE_INFINITY])
      expect(isProcessAlive(pid)).toBe(false);
    expect(isProcessAlive(process.pid)).toBe(true);
    const now = 1_000_000_000;
    const alive = () => true;
    expect(isPresenceLive({ process_id: 0, heartbeat_at: now }, now, alive)).toBe(false);
    expect(isPresenceLive({ process_id: 42, heartbeat_at: now - 60_000 }, now, alive)).toBe(true);
    // 一小时没有心跳（笔记本睡眠）但进程还在：仍然保护（审查二 P1-3）。
    expect(isPresenceLive({ process_id: 42, heartbeat_at: now - 3_600_000 }, now, alive)).toBe(
      true,
    );
    expect(isPresenceLive({ process_id: 42, heartbeat_at: null }, now, alive)).toBe(true);
    expect(isPresenceLive({ process_id: 42, heartbeat_at: null }, now, () => false)).toBe(false);
  });

  it("心跳把被别的进程删掉的驻留行补回来", async () => {
    const store = await openStore();
    try {
      const id = "ses_restored" as SessionId;
      await store.registerSessionRuntime(id);
      rawDb(store).prepare("delete from session_runtime_presence").run();
      expect(await store.listLiveRuntimeSessionIds()).toEqual([]);
      (store as unknown as { refreshPresenceRows(): void }).refreshPresenceRows();
      expect(await store.listLiveRuntimeSessionIds()).toEqual([id]);
    } finally {
      store.close();
    }
  });

  it("inspectSessionDeletion 只删除进程已不在的他人驻留行，心跳过期的活进程行保留并算在用", async () => {
    const store = await openStore();
    try {
      const db = rawDb(store);
      for (const id of ["ses_stale", "ses_dead"])
        db.prepare(
          `insert into session(id, project_id, task_type, slug, directory, title, version, time_created, time_updated)
           values(?, 'project', 'interactive', ?, '/work', ?, '1', 1, 1)`,
        ).run(id, id, id);
      db.prepare(
        "insert into session_runtime_presence(session_id, owner_id, process_id, heartbeat_at) values(?, ?, ?, ?)",
      ).run("ses_stale", "sleeping", process.pid, 1);
      db.prepare(
        "insert into session_runtime_presence(session_id, owner_id, process_id, heartbeat_at) values(?, ?, ?, ?)",
      ).run("ses_dead", "crashed", 2_000_000_001, Date.now());

      const stale = await store.inspectSessionDeletion("ses_stale" as SessionId);
      const dead = await store.inspectSessionDeletion("ses_dead" as SessionId);

      const owners = db
        .prepare("select owner_id from session_runtime_presence order by owner_id")
        .all()
        .map((row) => row.owner_id);
      expect(owners).toEqual(["sleeping"]);
      expect(stale.foreignRuntime).toBe(true);
      expect(dead.foreignRuntime).toBe(false);
    } finally {
      store.close();
    }
  });
});
