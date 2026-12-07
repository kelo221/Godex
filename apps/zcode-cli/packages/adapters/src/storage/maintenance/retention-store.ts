// 保留期清理的 SQL：读取规划事实、跨进程维护租约、分批准入、写保留列表与删行。所有写入都在短的
// begin immediate 事务里。规格 §2.2–§2.5、§3、§4：docs/superpowers/specs/2026-12-07-storage-retention-and-compaction.md。
import type { DatabaseSync } from "node:sqlite";
import type { SessionId } from "@zcode/contracts";
import {
  OWNED_CHILD_TASK_TYPES,
  deleteSessionRows,
  listOwnedSessionTrees,
} from "../session-store/repositories/sessions.js";
import { isPresenceLive, isProcessAlive, presenceHeartbeatColumn } from "../session-store/rows.js";
import { drainReferenceLog, type ArtifactReferenceIndex } from "./artifact-references.js";
import type { RetentionCandidate, RetentionFacts, RetentionSessionFact } from "./contract.js";

export { isProcessAlive };

const OWNED = new Set<string>(OWNED_CHILD_TASK_TYPES);
const SUBAGENT_TASK_TYPE = "subagent_child";
const ID_CHUNK = 400;
const LEASE_SCOPE = { scope: "global", scopeId: "storage", namespace: "storage-maintenance" };
/** 保留期清理与压缩共用的维护租约（规格 §3）：两者互斥，不只靠 GPUI 保证。 */
const LEASE_KEY = "maintenance-lease";
const LAST_RUN_KEY = "retention-last-run";
/** 保留期清理写入的凭据 operation_id 前缀；补完中断只认它，绝不接管手动彻底删除（审查 P1-2）。 */
export const RETENTION_OPERATION_PREFIX = "retention:";

export function isBusyError(error: unknown): boolean {
  const errcode = (error as { errcode?: unknown } | undefined)?.errcode;
  if (errcode === 5 || errcode === 6) return true;
  return error instanceof Error && /database is locked|SQLITE_BUSY/i.test(error.message);
}

/** 维护租约已被别的运行接管（本运行心跳超时后）：立即停止，不再写任何凭据或删行。 */
export class MaintenanceLeaseLostError extends Error {
  readonly code = "lease-lost";
  constructor(runId: string) {
    super(`storage maintenance lease lost: ${runId}`);
  }
}

function chunks<T>(items: readonly T[]): T[][] {
  const out: T[][] = [];
  for (let i = 0; i < items.length; i += ID_CHUNK) out.push(items.slice(i, i + ID_CHUNK));
  return out;
}

function marks(items: readonly unknown[]): string {
  return items.map(() => "?").join(",");
}

/**
 * 会话活动时间（规格 §2.2）。SQLite 标量 max() 只要有一个参数是 NULL 就返回 NULL，
 * 原先 NULL 被当成 0 → 「极旧」→ 删除（审查 P1-3），所以每一项都 coalesce。
 * 消息/part 写入经 touchSession 推进 time_updated；最新消息创建时间只兜底旧数据。
 */
const ACTIVITY_SQL = `max(coalesce(s.time_created, 0), coalesce(s.time_updated, 0),
  coalesce(s.time_deleted, 0),
  coalesce((select max(m.time_created) from message m where m.session_id = s.id), 0))`;

/** 活动时间无法确定（≤0、非有限值）：不能证明它空闲，整棵根树保护。 */
export function isKnownActivity(activityAt: number): boolean {
  return Number.isFinite(activityAt) && activityAt > 0;
}

/** 树的活动时间；任一会话活动未知时返回 Infinity（永远不早于截止时间）。 */
export function treeActivity(db: DatabaseSync, ids: readonly string[]): number {
  let max = 0;
  for (const chunk of chunks(ids)) {
    for (const row of db
      .prepare(`select ${ACTIVITY_SQL} as a from session s where s.id in (${marks(chunk)})`)
      .all(...chunk) as Array<{ a: number | null }>) {
      const activity = Number(row.a);
      if (!isKnownActivity(activity)) return Number.POSITIVE_INFINITY;
      max = Math.max(max, activity);
    }
  }
  return max;
}

function presenceSql(db: DatabaseSync): string {
  return `select session_id, process_id, ${presenceHeartbeatColumn(db) ? "heartbeat_at" : "null as heartbeat_at"}
    from session_runtime_presence where 1=1`;
}

export interface LivenessCheck {
  isProcessAlive: (pid: number) => boolean;
  now: number;
}

function blockedIds(
  db: DatabaseSync,
  ids: readonly string[] | null,
  live: LivenessCheck,
): Set<string> {
  const blocked = new Set<string>();
  const scopes = ids ? chunks(ids) : [null];
  const presence = presenceSql(db);
  for (const chunk of scopes) {
    const where = chunk ? ` and session_id in (${marks(chunk)})` : "";
    const args = chunk ?? [];
    for (const row of db.prepare(`${presence}${where}`).all(...args) as Array<{
      session_id: string;
      process_id: unknown;
      heartbeat_at: unknown;
    }>)
      if (isPresenceLive(row, live.now, live.isProcessAlive)) blocked.add(row.session_id);
    for (const row of db
      .prepare(
        `select session_id from session_input where status = 'admitted'${where}
         union select session_id from session_target where status = 'active'${where}`,
      )
      .all(...args, ...args) as Array<{ session_id: string }>)
      blocked.add(row.session_id);
  }
  return blocked;
}

export function loadRetentionFacts(
  db: DatabaseSync,
  options: { exclude: Iterable<string> } & LivenessCheck,
): RetentionFacts {
  const sessions: RetentionSessionFact[] = [];
  for (const row of db
    .prepare(
      `select s.id, s.parent_id, s.task_type, ${ACTIVITY_SQL} as activity_at,
         exists(select 1 from session_purge p where p.session_id = s.id) as purging
       from session s`,
    )
    .iterate() as Iterable<{
    id: string;
    parent_id: string | null;
    task_type: string;
    activity_at: number | null;
    purging: number;
  }>)
    sessions.push({
      id: row.id,
      parentId: row.parent_id,
      taskType: row.task_type,
      activityAt: Number(row.activity_at),
      purging: Boolean(row.purging),
    });
  const links = db
    .prepare(
      `select parent_session_id as parentId, child_session_id as childId
       from session_task_link where parent_session_id is not null`,
    )
    .all() as Array<{ parentId: string; childId: string }>;
  const blocked = blockedIds(db, null, options);
  for (const id of options.exclude) blocked.add(id);
  return { sessions, links, blocked };
}

/** 沿附属关系上溯到根树的根（subagent 的在用判定看整棵根树）。 */
function findTreeRoot(db: DatabaseSync, id: string): string {
  const exists = db.prepare("select 1 from session where id = ?");
  const session = db.prepare("select parent_id, task_type from session where id = ?");
  const link = db.prepare(
    "select parent_session_id as p from session_task_link where child_session_id = ? and parent_session_id is not null limit 1",
  );
  const seen = new Set([id]);
  let current = id;
  for (;;) {
    const row = session.get(current) as { parent_id: string | null; task_type: string } | undefined;
    let parent: string | null = null;
    if (row?.parent_id && OWNED.has(row.task_type) && exists.get(row.parent_id))
      parent = row.parent_id;
    else {
      const linked = (link.get(current) as { p: string } | undefined)?.p;
      if (linked && exists.get(linked)) parent = linked;
    }
    if (!parent || seen.has(parent)) return current;
    seen.add(parent);
    current = parent;
  }
}

function sameMembers(a: readonly string[], b: readonly string[]): boolean {
  if (a.length !== b.length) return false;
  const set = new Set(a);
  return b.every((id) => set.has(id));
}

/** 准入或补完后要删的一棵树（规格 §2.5）。 */
export interface PurgeTree {
  rootId: string;
  kind: "task" | "subagent";
  /** subagent 子树的父会话（其 subagent 记录在 cli/agents/<parentId>/ 下）。 */
  parentId: string | null;
  sessionIds: string[];
  /** 凭据里已有的保留列表（补完时）；与本次引用扫描结果取并集。 */
  storedRetained: Map<string, string[]>;
  resumed: boolean;
}

export interface AdmissionResult {
  admitted: PurgeTree[];
  skipped: Array<{ candidate: RetentionCandidate; reason: "in-use" | "changed" }>;
}

/**
 * 一批候选树的准入：在同一个写事务里校验租约并续心跳，复核（规划之后可能有进程打开了会话、
 * 提交了输入、产生了新活动或改变了树结构），通过的写入 `session_purge`（deleting，保留列表先写
 * `'[]'`，排空日志后由 storeRetainedArtifacts 写入真实列表；审查三 P3-1）。凭据提交后守卫触发器
 * 拒绝任何进程再写这些会话，也拒绝新增指向它们附件的引用；准入之前的写入已在前置扫描或写入日志里
 * （规格 §2.5），所以本批的引用结果是完整的。
 */
export function admitRetentionBatch(
  db: DatabaseSync,
  input: {
    candidates: readonly RetentionCandidate[];
    runId: string;
    operationId: string;
    exclude: ReadonlySet<string>;
  } & LivenessCheck,
): AdmissionResult {
  const result: AdmissionResult = { admitted: [], skipped: [] };
  const purging = db.prepare("select 1 from session_purge where session_id = ?");
  const workspace = db.prepare("select directory, workspace_id from session where id = ?");
  const insert = db.prepare(
    `insert into session_purge(session_id, root_id, operation_id, retained_artifacts,
       workspace_path, workspace_identity, state) values(?, ?, ?, '[]', ?, ?, 'deleting')`,
  );
  db.exec("begin immediate");
  try {
    assertLeaseHeld(db, input.runId, input.now);
    for (const candidate of input.candidates) {
      const ids = (listOwnedSessionTrees(db, [candidate.rootId as SessionId]).get(
        candidate.rootId as SessionId,
      ) ?? []) as string[];
      if (
        !ids.length ||
        !sameMembers(ids, candidate.sessionIds) ||
        ids.some((id) => purging.get(id)) ||
        treeActivity(db, ids) >= candidate.cutoffAt
      ) {
        result.skipped.push({ candidate, reason: "changed" });
        continue;
      }
      const treeRoot = findTreeRoot(db, candidate.rootId);
      const rootTree = (listOwnedSessionTrees(db, [treeRoot as SessionId]).get(
        treeRoot as SessionId,
      ) ?? [treeRoot]) as string[];
      if (rootTree.some((id) => input.exclude.has(id)) || blockedIds(db, rootTree, input).size) {
        result.skipped.push({ candidate, reason: "in-use" });
        continue;
      }
      // 与规划同一规则（审查二 P3-1）：根树里任一会话活动未知，就不能证明这棵子树所在的任务空闲。
      if (!Number.isFinite(treeActivity(db, rootTree))) {
        result.skipped.push({ candidate, reason: "changed" });
        continue;
      }
      const place = workspace.get(candidate.rootId) as
        | { directory: string; workspace_id: string | null }
        | undefined;
      for (const id of ids)
        insert.run(
          id,
          candidate.rootId,
          input.operationId,
          place?.directory ?? "",
          place?.workspace_id ?? null,
        );
      result.admitted.push({
        rootId: candidate.rootId,
        kind: candidate.kind,
        parentId: candidate.parentId,
        sessionIds: ids,
        storedRetained: new Map(),
        resumed: false,
      });
    }
    db.exec("commit");
  } catch (error) {
    db.exec("rollback");
    throw error;
  }
  return result;
}

/**
 * 一批准入之后排空写入日志（租约校验）：扫描开始以来带附件 URI 的写入都在日志里，准入之后的
 * 新增引用被守卫触发器拒绝，所以合并后的扫描结果对已准入的会话是完整的（规格 §2.5）。
 */
export function drainChunkReferences(
  db: DatabaseSync,
  input: {
    runId: string;
    now: number;
    index: ArtifactReferenceIndex;
    targets: ReadonlySet<string>;
  },
): number {
  db.exec("begin immediate");
  try {
    assertLeaseHeld(db, input.runId, input.now);
    const drained = drainReferenceLog(db, input.index, input.targets);
    db.exec("commit");
    return drained;
  } catch (error) {
    db.exec("rollback");
    throw error;
  }
}

/**
 * 开始记录本次运行期间带附件 URI 的写入（规格 §2.5 第 1 步）。在同一个写事务里先校验租约
 * （审查三 P1-1）：只有租约持有者能清掉残留的扫描行与日志，心跳超时后被接管的旧运行醒来时
 * 在这里以 lease-lost 停下，不会清掉接管者的日志。必须在扫描开始之前提交。
 */
export function startReferenceLog(db: DatabaseSync, runId: string, now: number): void {
  db.exec("begin immediate");
  try {
    assertLeaseHeld(db, runId, now);
    db.exec("delete from session_purge_scan; delete from session_purge_reference_log");
    db.prepare("insert into session_purge_scan(run_id, started_at) values(?, ?)").run(runId, now);
    db.exec("commit");
  } catch (error) {
    db.exec("rollback");
    throw error;
  }
}

/**
 * 结束本运行的写入日志（规格 §2.5 第 4 步）：只删本运行自己的扫描行；日志行只在没有任何扫描行
 * 且租约仍属本运行时清空。被接管的旧运行醒来只会删掉自己的行（通常已被接管者清掉），
 * 不会关掉或清空接管者的日志（审查三 P1-1）。
 */
export function stopReferenceLog(db: DatabaseSync, runId: string): void {
  db.exec("begin immediate");
  try {
    db.prepare("delete from session_purge_scan where run_id = ?").run(runId);
    const ownsLease = readSetting(db, LEASE_KEY)?.runId === runId;
    if (ownsLease && !db.prepare("select 1 from session_purge_scan limit 1").get())
      db.exec("delete from session_purge_reference_log");
    db.exec("commit");
  } catch (error) {
    db.exec("rollback");
    throw error;
  }
}

/**
 * 崩溃留下的写入日志（扫描行还在，之后每次带 URI 的写入都会被记下）：没有存活的租约持有者时
 * 清掉扫描行与日志（审查三 P2-2）。保留期清理在报告 skipped/disabled 或 skipped/recent 前调用；
 * 压缩在拿到租约后用 holderRunId 调用（租约在自己手里，不可能有保留期清理在记录）。
 * 返回是否清理了。
 */
export function clearStaleReferenceLogIfIdle(
  db: DatabaseSync,
  input: { now: number; isProcessAlive: (pid: number) => boolean; holderRunId?: string },
): boolean {
  db.exec("begin immediate");
  try {
    if (!db.prepare("select 1 from session_purge_scan limit 1").get()) {
      db.exec("rollback");
      return false;
    }
    if (input.holderRunId) assertLeaseHeld(db, input.holderRunId, input.now);
    else if (liveLease(db, input.now, input.isProcessAlive)) {
      db.exec("rollback");
      return false;
    }
    db.exec("delete from session_purge_scan; delete from session_purge_reference_log");
    db.exec("commit");
    return true;
  } catch (error) {
    db.exec("rollback");
    throw error;
  }
}

/**
 * 清掉进程已不在的驻留行（审查三 P1-2）：被强杀、崩溃的后端来不及在 store.close() 里删自己的行，
 * 这些行会一直挡住压缩，pid 被复用后还会挡住保留期清理。只删 pid 非法或不在运行的行（与
 * isPresenceLive 同一判定），在持有租约的短写事务里执行。返回删除的行数。
 */
export function sweepDeadPresence(
  db: DatabaseSync,
  input: { runId: string; now: number; isProcessAlive: (pid: number) => boolean },
): number {
  const rows = db
    .prepare("select session_id, owner_id, process_id from session_runtime_presence")
    .all() as Array<{ session_id: string; owner_id: string; process_id: unknown }>;
  const dead = rows.filter((row) => !isPresenceLive(row, input.now, input.isProcessAlive));
  db.exec("begin immediate");
  try {
    assertLeaseHeld(db, input.runId, input.now);
    const remove = db.prepare(
      "delete from session_runtime_presence where session_id = ? and owner_id = ? and process_id = ?",
    );
    let removed = 0;
    for (const row of dead)
      removed += Number(remove.run(row.session_id, row.owner_id, row.process_id as number).changes);
    db.exec("commit");
    return removed;
  } catch (error) {
    db.exec("rollback");
    throw error;
  }
}

/** 还在 deleting 的保留期凭据数（只认 retention: 前缀）。 */
export function countUnfinishedRetention(db: DatabaseSync): number {
  return Number(
    (
      db
        .prepare(
          `select count(*) as n from session_purge
           where state = 'deleting' and operation_id like '${RETENTION_OPERATION_PREFIX}%'`,
        )
        .get() as { n: number }
    ).n,
  );
}

/** 引用扫描后把每棵树要保留的附件写回凭据（删除文件前；租约校验）。 */
export function storeRetainedArtifacts(
  db: DatabaseSync,
  input: {
    runId: string;
    now: number;
    retained: ReadonlyArray<{ sessionIds: readonly string[]; retained: Map<string, string[]> }>;
  },
): void {
  const update = db.prepare(
    "update session_purge set retained_artifacts = ? where session_id = ? and state = 'deleting'",
  );
  db.exec("begin immediate");
  try {
    assertLeaseHeld(db, input.runId, input.now);
    for (const tree of input.retained)
      for (const id of tree.sessionIds) update.run(JSON.stringify(tree.retained.get(id) ?? []), id);
    db.exec("commit");
  } catch (error) {
    db.exec("rollback");
    throw error;
  }
}

/** 文件已删除的树：一个事务删行并把凭据标记为 deleted（凭据作为墓碑保留）。返回删除的会话数。 */
export function completeRetentionBatch(
  db: DatabaseSync,
  rootIds: readonly string[],
  lease?: { runId: string; now: number },
): number {
  if (!rootIds.length) return 0;
  db.exec("begin immediate");
  try {
    if (lease) assertLeaseHeld(db, lease.runId, lease.now);
    const ids: string[] = [];
    for (const chunk of chunks(rootIds)) {
      for (const row of db
        .prepare(`select session_id from session_purge where root_id in (${marks(chunk)})`)
        .all(...chunk) as Array<{ session_id: string }>)
        ids.push(row.session_id);
    }
    deleteSessionRows(db, ids);
    for (const chunk of chunks(rootIds))
      db.prepare(
        `update session_purge set state = 'deleted' where root_id in (${marks(chunk)})`,
      ).run(...chunk);
    db.exec("commit");
    return ids.length;
  } catch (error) {
    db.exec("rollback");
    throw error;
  }
}

function parseRetained(raw: string): string[] | null {
  try {
    const parsed = JSON.parse(raw) as unknown;
    if (Array.isArray(parsed) && parsed.every((v) => typeof v === "string"))
      return parsed as string[];
  } catch {
    // 损坏：按「尚未扫描」处理，由本次引用扫描重新确定。
  }
  return null;
}

export interface InterruptedPurges {
  trees: PurgeTree[];
  /** 有存活驻留的中断树：本次不动，留给之后的运行。 */
  live: string[];
}

/**
 * 上次保留期清理中断（崩溃或文件删除失败）留下的 deleting 凭据，按根分组（规格 §2.3.4）。
 * 只认 `retention:` 前缀：手动彻底删除（deletionExecute）有自己的恢复流程，不能被这里接管。
 */
export function listInterruptedPurges(db: DatabaseSync, live: LivenessCheck): InterruptedPurges {
  const byRoot = new Map<string, PurgeTree>();
  for (const row of db
    .prepare(
      `select root_id, session_id, retained_artifacts from session_purge
       where state = 'deleting' and operation_id like '${RETENTION_OPERATION_PREFIX}%'
       order by root_id, session_id`,
    )
    .all() as Array<{ root_id: string; session_id: string; retained_artifacts: string }>) {
    const tree = byRoot.get(row.root_id) ?? {
      rootId: row.root_id,
      kind: "task" as const,
      parentId: null,
      sessionIds: [],
      storedRetained: new Map<string, string[]>(),
      resumed: true,
    };
    tree.sessionIds.push(row.session_id);
    const retained = parseRetained(row.retained_artifacts);
    if (retained?.length) tree.storedRetained.set(row.session_id, retained);
    byRoot.set(row.root_id, tree);
  }
  const root = db.prepare("select parent_id, task_type from session where id = ?");
  const result: InterruptedPurges = { trees: [], live: [] };
  for (const tree of byRoot.values()) {
    if (blockedIds(db, tree.sessionIds, live).size) {
      result.live.push(tree.rootId);
      continue;
    }
    // 根行还在（行与凭据标记同一事务删除）：按根的类型计入报告，任务根进入 deletedTaskIds。
    const row = root.get(tree.rootId) as
      | { parent_id: string | null; task_type: string }
      | undefined;
    if (row?.task_type === SUBAGENT_TASK_TYPE) {
      tree.kind = "subagent";
      tree.parentId = row.parent_id;
    }
    result.trees.push(tree);
  }
  return result;
}

export function reclaimableBytes(db: DatabaseSync): number {
  const free = db.prepare("pragma freelist_count").get() as { freelist_count: number };
  const page = db.prepare("pragma page_size").get() as { page_size: number };
  return Number(free.freelist_count) * Number(page.page_size);
}

function readSetting(db: DatabaseSync, key: string): Record<string, unknown> | null {
  const row = db
    .prepare(
      "select value from local_setting where scope = ? and scope_id = ? and namespace = ? and key = ?",
    )
    .get(LEASE_SCOPE.scope, LEASE_SCOPE.scopeId, LEASE_SCOPE.namespace, key) as
    | { value: string }
    | undefined;
  if (!row) return null;
  try {
    const value = JSON.parse(row.value) as unknown;
    return value && typeof value === "object" ? (value as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}

function writeSetting(db: DatabaseSync, key: string, value: unknown, now: number): void {
  db.prepare(
    `insert into local_setting(scope, scope_id, namespace, key, value, schema_version, time_created, time_updated)
     values(?, ?, ?, ?, ?, 1, ?, ?)
     on conflict(scope, scope_id, namespace, key) do update set value = excluded.value, time_updated = excluded.time_updated`,
  ).run(
    LEASE_SCOPE.scope,
    LEASE_SCOPE.scopeId,
    LEASE_SCOPE.namespace,
    key,
    JSON.stringify(value),
    now,
    now,
  );
}

export type MaintenanceKind = "retention" | "compaction";

interface LeaseRecord {
  runId: string;
  kind: MaintenanceKind;
  pid: number;
  startedAt: number;
  heartbeatAt: number;
  staleAfterMs: number;
}

/** 当前有效的持有者：pid 合法且存活、心跳未超过持有者声明的失效时长。 */
function liveLease(
  db: DatabaseSync,
  now: number,
  isAlive: (pid: number) => boolean,
): LeaseRecord | null {
  const lease = readSetting(db, LEASE_KEY);
  if (!lease) return null;
  const pid = Number(lease.pid);
  const heartbeatAt = Number(lease.heartbeatAt ?? lease.startedAt);
  const staleAfterMs = Number(lease.staleAfterMs);
  if (!Number.isSafeInteger(pid) || pid <= 0 || !isAlive(pid)) return null;
  if (!Number.isFinite(heartbeatAt) || !Number.isFinite(staleAfterMs)) return null;
  if (now - heartbeatAt >= staleAfterMs) return null;
  return lease as unknown as LeaseRecord;
}

export type LeaseResult =
  | { acquired: true }
  | { acquired: false; reason: "running" | "recent"; holder?: MaintenanceKind };

/**
 * 跨进程只允许一个维护任务（保留期清理或压缩）在跑：两个 GPUI 实例、手动「立即清理」与自动运行重叠、
 * 清理与压缩重叠。持有者 pid 非法/已死或心跳超时视为失效；非强制运行在上次成功清理后 minIntervalMs 内跳过。
 */
export function acquireMaintenanceLease(
  db: DatabaseSync,
  input: {
    runId: string;
    kind: MaintenanceKind;
    now: number;
    force: boolean;
    minIntervalMs: number;
    staleAfterMs: number;
    isProcessAlive: (pid: number) => boolean;
  },
): LeaseResult {
  db.exec("begin immediate");
  try {
    const holder = liveLease(db, input.now, input.isProcessAlive);
    if (holder && holder.runId !== input.runId) {
      db.exec("rollback");
      return { acquired: false, reason: "running", holder: holder.kind };
    }
    const lastSuccessAt = Number(readSetting(db, LAST_RUN_KEY)?.finishedAt);
    if (
      !input.force &&
      Number.isFinite(lastSuccessAt) &&
      input.now - lastSuccessAt < input.minIntervalMs
    ) {
      db.exec("rollback");
      return { acquired: false, reason: "recent" };
    }
    const record: LeaseRecord = {
      runId: input.runId,
      kind: input.kind,
      pid: process.pid,
      startedAt: input.now,
      heartbeatAt: input.now,
      staleAfterMs: input.staleAfterMs,
    };
    writeSetting(db, LEASE_KEY, record, input.now);
    db.exec("commit");
    return { acquired: true };
  } catch (error) {
    db.exec("rollback");
    throw error;
  }
}

/**
 * 在调用方已开启的写事务里校验租约仍属本运行并续心跳；被接管则抛 MaintenanceLeaseLostError
 * （调用方回滚，本批不写任何凭据或删行）。
 */
export function assertLeaseHeld(db: DatabaseSync, runId: string, now: number): void {
  const lease = readSetting(db, LEASE_KEY);
  if (lease?.runId !== runId) throw new MaintenanceLeaseLostError(runId);
  writeSetting(db, LEASE_KEY, { ...lease, heartbeatAt: now }, now);
}

/** 引用扫描期间的心跳：一个只更新租约的短事务。 */
export function heartbeatMaintenanceLease(db: DatabaseSync, runId: string, now: number): void {
  db.exec("begin immediate");
  try {
    assertLeaseHeld(db, runId, now);
    db.exec("commit");
  } catch (error) {
    db.exec("rollback");
    throw error;
  }
}

export function releaseMaintenanceLease(
  db: DatabaseSync,
  input: { runId: string; now: number; success?: Record<string, unknown> },
): void {
  db.exec("begin immediate");
  try {
    if (readSetting(db, LEASE_KEY)?.runId === input.runId)
      db.prepare(
        "delete from local_setting where scope = ? and scope_id = ? and namespace = ? and key = ?",
      ).run(LEASE_SCOPE.scope, LEASE_SCOPE.scopeId, LEASE_SCOPE.namespace, LEASE_KEY);
    if (input.success)
      writeSetting(db, LAST_RUN_KEY, { ...input.success, finishedAt: input.now }, input.now);
    db.exec("commit");
  } catch (error) {
    db.exec("rollback");
    throw error;
  }
}
