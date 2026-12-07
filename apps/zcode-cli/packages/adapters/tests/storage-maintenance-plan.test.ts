import { mkdtemp, readdir, rm, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import type { RetentionFacts, RetentionSessionFact } from "../src/storage/maintenance/contract.js";
import { exampleRetentionPlan } from "../src/storage/maintenance/contract.example.js";
import {
  pruneModelIoDirectories,
  selectModelIoFilesToPrune,
} from "../src/storage/maintenance/model-io-retention.js";
import { planRetention } from "../src/storage/maintenance/retention-plan.js";

const DAY = 24 * 60 * 60 * 1000;
const NOW = Date.UTC(2026, 11, 7);
const cutoffs = { subagent: NOW - 14 * DAY, task: NOW - 90 * DAY };

function session(
  id: string,
  ageDays: number,
  parentId: string | null = null,
  taskType = parentId ? "subagent_child" : "interactive",
): RetentionSessionFact {
  return { id, parentId, taskType, activityAt: NOW - ageDays * DAY, purging: false };
}

function facts(
  sessions: RetentionSessionFact[],
  extra: Partial<Omit<RetentionFacts, "sessions">> = {},
): RetentionFacts {
  return { sessions, links: [], blocked: new Set(), ...extra };
}

const plannedRoots = (f: RetentionFacts, c = cutoffs) =>
  planRetention(f, c).map((candidate) => `${candidate.kind}:${candidate.rootId}`);

describe("保留期清理规划", () => {
  it("契约示例：旧任务整棵删除，新任务只删空闲 subagent", () => {
    expect(exampleRetentionPlan(NOW).map((c) => [c.rootId, c.kind, c.sessionIds.sort()])).toEqual([
      ["old", "task", ["old", "old_sub"]],
      ["recent_sub", "subagent", ["recent_sub"]],
    ]);
  });

  it("任务按整棵树最大活动时间判定，subagent 子树按自身子树判定", () => {
    const plan = plannedRoots(
      facts([
        // 根很旧但 subagent 刚活动过：整棵任务保留，subagent 也保留。
        session("busy_root", 200),
        session("busy_root_sub", 1, "busy_root"),
        // 新任务：20 天前的 subagent 删除，但其嵌套 Explore 昨天还在跑，整棵 subagent 子树保留。
        session("fresh", 2),
        session("fresh_old_sub", 20, "fresh"),
        session("fresh_nested_parent", 30, "fresh"),
        session("fresh_nested_child", 1, "fresh_nested_parent"),
        // 父会话已不存在的 subagent：按 subagent 期限。
        session("orphan_sub", 15, "missing_parent"),
        // fork 不是附属子会话：作为独立任务判定。
        session("fork", 100, "fresh", "interactive"),
      ]),
    );
    expect(plan.sort()).toEqual(["subagent:fresh_old_sub", "subagent:orphan_sub", "task:fork"]);
  });

  it("关闭的规则不删除；两个都关闭时没有候选", () => {
    const withNewSub = facts([
      session("old", 400),
      session("old_sub", 400, "old"),
      session("new", 1),
      session("new_sub", 30, "new"),
    ]);
    expect(plannedRoots(withNewSub, { subagent: null, task: cutoffs.task })).toEqual(["task:old"]);
    expect(plannedRoots(withNewSub, { subagent: cutoffs.subagent, task: null }).sort()).toEqual([
      "subagent:new_sub",
      "subagent:old_sub",
    ]);
    expect(plannedRoots(withNewSub, { subagent: null, task: null })).toEqual([]);
  });

  it("在用、待处理或排除命中树内任一会话时整棵根树保留（含其 subagent）", () => {
    const sessions = [
      session("open", 200),
      session("open_sub", 200, "open"),
      session("recent", 1),
      session("recent_sub", 30, "recent"),
    ];
    expect(plannedRoots(facts(sessions, { blocked: new Set(["open_sub", "recent"]) }))).toEqual([]);
  });

  it("session_task_link 子会话属于同一棵树；已有删除凭据的树不规划", () => {
    const sessions = [
      session("wf", 120, null, "workflow_parent"),
      session("wf_child", 1, null, "workflow_child"),
      { ...session("deleting", 400), purging: true },
    ];
    expect(
      plannedRoots(facts(sessions, { links: [{ parentId: "wf", childId: "wf_child" }] })),
    ).toEqual([]);
    expect(plannedRoots(facts(sessions)).sort()).toEqual(["task:wf"]);
  });

  it("最旧的候选排在前面", () => {
    const plan = planRetention(
      facts([session("a", 100), session("b", 300), session("c", 200)]),
      cutoffs,
    );
    expect(plan.map((c) => c.rootId)).toEqual(["b", "c", "a"]);
  });

  it("活动时间未知（0、负数、NaN）的会话保护整棵根树，连其中的 subagent 也不删", () => {
    const unknown = (id: string, activityAt: number, parentId: string | null = null) => ({
      ...session(id, 0, parentId),
      activityAt,
    });
    const plan = planRetention(
      facts([
        unknown("zero", 0),
        session("zero_sub", 120, "zero"),
        session("old", 120),
        unknown("old_nan_sub", Number.NaN, "old"),
        session("kept", 1),
        unknown("kept_negative_sub", -5, "kept"),
        session("kept_old_sub", 120, "kept"),
      ]),
      cutoffs,
    );
    expect(plan.map((c) => `${c.kind}:${c.rootId}`)).toEqual([]);
  });

  it("subagent 候选带上派生它的父会话（用于删除 agents/<父>/ 下的记录）", () => {
    const plan = planRetention(
      facts([session("task", 1), session("task_sub", 120, "task"), session("orphan", 120, "gone")]),
      cutoffs,
    );
    expect(plan.map((c) => [c.rootId, c.kind, c.parentId]).sort()).toEqual([
      ["orphan", "subagent", "gone"],
      ["task_sub", "subagent", "task"],
    ]);
  });
});

describe("model-io 裁剪", () => {
  const roots: string[] = [];
  afterEach(async () => {
    await Promise.all(roots.splice(0).map((root) => rm(root, { recursive: true, force: true })));
  });

  it("保留最新的 3 个会话文件，no-session 不计数也不删除", () => {
    const entries = [1, 2, 3, 4, 5].map((n) => ({
      name: `model-io-sess_${n}.jsonl`,
      mtimeMs: n * 1000,
    }));
    entries.push({ name: "model-io-no-session.jsonl", mtimeMs: 0 });
    entries.push({ name: "other.txt", mtimeMs: 0 });
    expect(selectModelIoFilesToPrune(entries, 3)).toEqual([
      "model-io-sess_1.jsonl",
      "model-io-sess_2.jsonl",
    ]);
  });

  it("启动裁剪按 mtime 删除旧文件并统计字节，目录不存在时跳过", async () => {
    const root = await mkdtemp(join(tmpdir(), "model-io-prune-"));
    roots.push(root);
    for (let n = 1; n <= 5; n += 1) {
      const path = join(root, `model-io-sess_${n}.jsonl`);
      await writeFile(path, "x".repeat(n));
      const at = new Date(NOW + n * 60_000);
      await utimes(path, at, at);
    }
    await writeFile(join(root, "model-io-no-session.jsonl"), "keep");
    const result = await pruneModelIoDirectories([root, join(root, "missing")], {
      keep: 3,
      now: NOW + DAY,
    });
    expect(result).toEqual({ deletedFiles: 2, bytes: 3 });
    expect((await readdir(root)).sort()).toEqual([
      "model-io-no-session.jsonl",
      "model-io-sess_3.jsonl",
      "model-io-sess_4.jsonl",
      "model-io-sess_5.jsonl",
    ]);
  });

  it("最近修改的文件与存活驻留会话的文件不删，但仍占保留名额", async () => {
    const root = await mkdtemp(join(tmpdir(), "model-io-prune-"));
    roots.push(root);
    for (let n = 1; n <= 6; n += 1) {
      const path = join(root, `model-io-sess_${n}.jsonl`);
      await writeFile(path, "x");
      const at = new Date(NOW + n * 60_000);
      await utimes(path, at, at);
    }
    // sess_1 属于存活会话；sess_2 在宽限期内被修改（相对 now 9 分钟前）。
    const recent = new Date(NOW + DAY - 9 * 60_000);
    await utimes(join(root, "model-io-sess_2.jsonl"), recent, recent);
    const result = await pruneModelIoDirectories([root], {
      keep: 3,
      now: NOW + DAY,
      liveSessionIds: new Set(["sess_1"]),
    });
    // sess_2 现在是最新的（占名额），sess_6、sess_5 保留；sess_4、sess_3 删除；sess_1 受驻留保护。
    expect(result.deletedFiles).toBe(2);
    expect((await readdir(root)).sort()).toEqual([
      "model-io-sess_1.jsonl",
      "model-io-sess_2.jsonl",
      "model-io-sess_5.jsonl",
      "model-io-sess_6.jsonl",
    ]);
  });
});
