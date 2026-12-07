// cli-storage-maintenance 对外契约：保留期清理、数据库压缩与 model-io 裁剪。
// 规格：docs/superpowers/specs/2026-12-07-storage-retention-and-compaction.md。

/** 一次性维护命令名（与 `storage-migrate` 同类：不初始化 Provider/MCP/Agent 运行态）。 */
export const STORAGE_MAINTENANCE_COMMAND = "storage-maintenance";

/** 天数为 null 表示该规则关闭。 */
export interface RetentionPolicy {
  subagentDays: number | null;
  taskDays: number | null;
  /** Host 置顶等需要整棵保留的会话；GPUI 没有置顶，不传。 */
  excludeSessionIds?: readonly string[];
}

export interface RetentionProgress {
  kind: "progress";
  /** 已处理（含跳过、失败）的候选树数。 */
  done: number;
  total: number;
  deletedTrees: number;
}

/** skipped：disabled | running | recent；failed：lease-lost（维护租约被接管，本次停止）。 */
export type RetentionSkipReason = "disabled" | "running" | "recent" | "lease-lost" | "busy";

export interface RetentionReport {
  kind: "retention";
  status: "completed" | "skipped" | "failed";
  reason?: RetentionSkipReason;
  runId: string;
  /** 被整棵删除的任务根（Host 据此从任务列表与 sessions-index 移除）。 */
  deletedTaskIds: string[];
  deletedTasks: number;
  deletedSubagents: number;
  deletedSessions: number;
  /** 补完的上次中断（`deleting`）树数；它们同时计入 deletedTasks / deletedSubagents。 */
  resumed: number;
  /** 准入时复核不通过而保留的树：在用 / 规划后又有活动或结构变化。 */
  kept: { inUse: number; changed: number };
  failed: Array<{ sessionId: string; code: string }>;
  fileBytes: number;
  /** 运行结束时空闲页字节数（压缩可回收）。 */
  reclaimableBytes: number;
  durationMs: number;
}

export interface StorageStats {
  kind: "stats";
  dbPath: string;
  dbBytes: number;
  walBytes: number;
  pageSize: number;
  liveBytes: number;
  reclaimableBytes: number;
  diskFreeBytes: number;
}

/** incomplete：VACUUM 已完成，但之后的 WAL checkpoint 被其他连接挡住，文件尚未缩小。 */
export type CompactionStatus = "compacted" | "incomplete" | "busy" | "insufficient-disk" | "failed";

export interface CompactionReport {
  kind: "compaction";
  status: CompactionStatus;
  /** 压缩前库文件 + WAL 字节数。 */
  beforeBytes: number;
  afterBytes: number;
  /** insufficient-disk 时为不足的那个卷自己的需求与可用字节。 */
  requiredBytes?: number;
  diskFreeBytes?: number;
  volume?: "database" | "temp";
  message?: string;
  durationMs: number;
}

/**
 * 规划输入里的一条会话事实。activityAt = max(time_created, time_updated, time_deleted, 最新消息创建时间)，
 * 每项 coalesce 为 0；≤0 或非有限值表示活动未知，所在根树受保护（规格 §2.2）。
 */
export interface RetentionSessionFact {
  id: string;
  parentId: string | null;
  taskType: string;
  activityAt: number;
  /** 已有 session_purge 凭据（由其他操作或上次中断持有）。 */
  purging: boolean;
}

export interface RetentionFacts {
  sessions: readonly RetentionSessionFact[];
  /** session_task_link 的父子边。 */
  links: ReadonlyArray<{ parentId: string; childId: string }>;
  /** 在用、待处理工作或 Host 排除的会话；命中的会话所在根树整棵保留。 */
  blocked: ReadonlySet<string>;
}

/** 毫秒时间戳；活动时间早于它的树可删。null 表示规则关闭。 */
export interface RetentionCutoffs {
  subagent: number | null;
  task: number | null;
}

export interface RetentionCandidate {
  /** 被删子树的根（任务根或 subagent 会话）。 */
  rootId: string;
  sessionIds: string[];
  kind: "task" | "subagent";
  /** subagent 子树的父会话（subagent 记录在 cli/agents/<parentId>/ 下）；任务根为 null。 */
  parentId: string | null;
  activityAt: number;
  cutoffAt: number;
}
