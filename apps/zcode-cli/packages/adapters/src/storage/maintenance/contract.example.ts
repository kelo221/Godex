/**
 * cli-storage-maintenance 标准调用示例：规划是纯函数，给定会话事实与截止时间即可得出要删除的树。
 */
import type { RetentionCandidate, RetentionFacts } from "./contract.js";
import { planRetention } from "./retention-plan.js";

const DAY = 24 * 60 * 60 * 1000;

export function exampleRetentionPlan(now: number): RetentionCandidate[] {
  const facts: RetentionFacts = {
    sessions: [
      // 100 天前的任务：整棵删除（含其 subagent）。
      {
        id: "old",
        parentId: null,
        taskType: "interactive",
        activityAt: now - 100 * DAY,
        purging: false,
      },
      {
        id: "old_sub",
        parentId: "old",
        taskType: "subagent_child",
        activityAt: now - 100 * DAY,
        purging: false,
      },
      // 昨天的任务保留，但它 20 天前的 subagent 删除。
      {
        id: "recent",
        parentId: null,
        taskType: "interactive",
        activityAt: now - DAY,
        purging: false,
      },
      {
        id: "recent_sub",
        parentId: "recent",
        taskType: "subagent_child",
        activityAt: now - 20 * DAY,
        purging: false,
      },
    ],
    links: [],
    blocked: new Set(),
  };
  return planRetention(facts, { subagent: now - 14 * DAY, task: now - 90 * DAY });
}
