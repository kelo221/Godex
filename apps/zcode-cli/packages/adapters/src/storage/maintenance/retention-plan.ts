// 保留期清理的纯规划：给定会话事实与截止时间，选出要删除的树。无 IO。
// 规格 §2.2–§2.4：docs/superpowers/specs/2026-12-07-storage-retention-and-compaction.md。
import { OWNED_CHILD_TASK_TYPES } from "../session-store/repositories/sessions.js";
import type {
  RetentionCandidate,
  RetentionCutoffs,
  RetentionFacts,
  RetentionSessionFact,
} from "./contract.js";

const OWNED = new Set<string>(OWNED_CHILD_TASK_TYPES);
const SUBAGENT_TASK_TYPE = "subagent_child";

/** 按 OWNED_CHILD_TASK_TYPES 与 session_task_link 展开的附属子会话（与 listOwnedSessionTrees 同一规则）。 */
export function ownedChildren(facts: RetentionFacts): Map<string, string[]> {
  const ids = new Set(facts.sessions.map((s) => s.id));
  const children = new Map<string, string[]>();
  const add = (parent: string, child: string) => {
    if (parent === child || !ids.has(parent) || !ids.has(child)) return;
    const list = children.get(parent) ?? [];
    if (!list.includes(child)) list.push(child);
    children.set(parent, list);
  };
  for (const s of facts.sessions) if (s.parentId && OWNED.has(s.taskType)) add(s.parentId, s.id);
  for (const link of facts.links) add(link.parentId, link.childId);
  return children;
}

export function planRetention(
  facts: RetentionFacts,
  cutoffs: RetentionCutoffs,
): RetentionCandidate[] {
  const byId = new Map<string, RetentionSessionFact>(facts.sessions.map((s) => [s.id, s]));
  const children = ownedChildren(facts);
  const owned = new Set([...children.values()].flat());
  const subtree = (root: string): string[] => {
    const seen = new Set([root]);
    const queue = [root];
    while (queue.length) {
      for (const child of children.get(queue.shift()!) ?? []) {
        if (seen.has(child)) continue;
        seen.add(child);
        queue.push(child);
      }
    }
    return [...seen];
  };
  // 活动未知（≤0、非有限值）的会话无法证明空闲：返回 Infinity，整棵树不会早于任何截止时间（审查 P1-3）。
  const activity = (ids: readonly string[]) =>
    ids.reduce((max, id) => {
      const at = byId.get(id)?.activityAt;
      return at !== undefined && Number.isFinite(at) && at > 0
        ? Math.max(max, at)
        : Number.POSITIVE_INFINITY;
    }, 0);

  const candidates: RetentionCandidate[] = [];
  for (const root of facts.sessions) {
    if (owned.has(root.id)) continue;
    const tree = subtree(root.id);
    // 有删除凭据的树由「补完中断」处理；在用/待处理/排除命中任一会话则整棵根树保留，
    // 子 subagent 也不删：打开中的父任务可能正读它。
    if (tree.some((id) => byId.get(id)?.purging || facts.blocked.has(id))) continue;
    const isSubagentRoot = root.taskType === SUBAGENT_TASK_TYPE;
    const cutoff = isSubagentRoot ? cutoffs.subagent : cutoffs.task;
    const treeActivity = activity(tree);
    // 活动未知的会话保护整棵根树，连其中的 subagent 子树也不删。
    if (!Number.isFinite(treeActivity)) continue;
    if (cutoff !== null && treeActivity < cutoff) {
      candidates.push({
        rootId: root.id,
        sessionIds: tree,
        kind: isSubagentRoot ? "subagent" : "task",
        parentId: isSubagentRoot ? root.parentId : null,
        activityAt: treeActivity,
        cutoffAt: cutoff,
      });
      continue;
    }
    const subagentCutoff = cutoffs.subagent;
    if (subagentCutoff === null) continue;
    // 保留的树里自上而下找空闲 subagent 子树；整棵子树（含嵌套 Explore）一起删。
    const visited = new Set([root.id]);
    const walk = (node: string) => {
      for (const child of children.get(node) ?? []) {
        if (visited.has(child)) continue;
        visited.add(child);
        if (byId.get(child)?.taskType === SUBAGENT_TASK_TYPE) {
          const ids = subtree(child);
          const childActivity = activity(ids);
          if (childActivity < subagentCutoff) {
            for (const id of ids) visited.add(id);
            candidates.push({
              rootId: child,
              sessionIds: ids,
              kind: "subagent",
              // subagent 记录按派生它的父会话存放（metadata 的父目录），即 parent_id。
              parentId: byId.get(child)?.parentId ?? node,
              activityAt: childActivity,
              cutoffAt: subagentCutoff,
            });
            continue;
          }
        }
        walk(child);
      }
    };
    walk(root.id);
  }
  // 最旧的先删：中途中断时释放的是最陈旧的数据。
  return candidates.sort((a, b) => a.activityAt - b.activityAt || a.rootId.localeCompare(b.rootId));
}
