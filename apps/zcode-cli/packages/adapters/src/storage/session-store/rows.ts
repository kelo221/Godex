export interface SessionRow {
  id: string;
  project_id: string;
  workspace_id: string | null;
  parent_id: string | null;
  trace_id: string | null;
  task_type: string;
  slug: string;
  directory: string;
  path: string | null;
  title: string;
  title_source: string | null;
  title_message_id: string | null;
  version: string;
  share_url: string | null;
  summary_additions: number | null;
  summary_deletions: number | null;
  summary_files: number | null;
  summary_diffs: string | null;
  revert: string | null;
  permission: string | null;
  time_created: number;
  time_updated: number;
  time_title_updated: number | null;
  time_compacting: number | null;
  time_archived: number | null;
  time_deleted: number | null;
  last_outcome: "completed" | "error" | "interrupted" | null;
}

export interface MessageRow {
  id: string;
  session_id: string;
  sequence: number | null;
  time_created: number;
  time_updated: number;
  data: string;
}

export interface PartRow {
  id: string;
  message_id: string;
  session_id: string;
  sequence: number | null;
  time_created: number;
  time_updated: number;
  data: string;
}

export interface SessionEntryRow {
  id: string;
  session_id: string;
  type: string;
  time_created: number;
  time_updated: number;
  data: string;
}

export interface TodoRow {
  session_id: string;
  content: string;
  status: string;
  priority: string;
  position: number;
  time_created: number;
  time_updated: number;
}

export interface PermissionRow {
  project_id: string;
  time_created: number;
  time_updated: number;
  data: string;
}

export interface LocalSettingRow {
  value: string;
}

export interface InputHistoryRow {
  id: string;
  project_id: string;
  session_id: string | null;
  text: string;
  attachments: string | null;
  kind: string;
  time_created: number;
}

// 跨进程会话驻留（session_runtime_presence）的存活判定，永久删除、保留期清理、压缩与 model-io 裁剪共用。
// 规格 §2.4：docs/superpowers/specs/2026-12-07-storage-retention-and-compaction.md。

/** 每个 store 重新写入（upsert）自己驻留行的间隔；heartbeat_at 只作诊断，不决定存活。 */
export const PRESENCE_HEARTBEAT_INTERVAL_MS = 60_000;

/**
 * 进程是否存活：只有进程不存在（ESRCH）才算死，权限不足按存活保守处理。
 * pid 必须是正整数：`process.kill(0, 0)` 探测的是本进程组，负数是进程组，NaN/小数会抛 TypeError
 * 而被误判为「存活」或「死亡」，都不是驻留行该有的含义（审查 P1-7）。
 */
export function isProcessAlive(pid: unknown): boolean {
  if (typeof pid !== "number" || !Number.isSafeInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code !== "ESRCH";
  }
}

export interface PresenceRow {
  process_id: unknown;
  heartbeat_at?: unknown;
}

/**
 * 驻留行是否仍代表一个活着的 runtime：pid 合法且进程存活，心跳新旧不论（审查二 P1-3）。
 * 睡眠唤醒后所有活进程的心跳都是旧的，按心跳判死会删掉正打开的会话。Bun/Node 在 Windows 上
 * 无法不借助原生代码读取别的进程的启动时间来识别 pid 复用，所以复用的 pid 也按存活处理：
 * 偏安全，代价是那个会话要等复用进程退出后才会被清理（规格 §2.4、§9）。
 * `now` 保留在签名里，调用方无需改动；心跳只用于诊断。
 */
export function isPresenceLive(
  row: PresenceRow,
  _now: number,
  isAlive: (pid: number) => boolean = isProcessAlive,
): boolean {
  const pid = Number(row.process_id);
  return Number.isSafeInteger(pid) && pid > 0 && isAlive(pid);
}

/** 旧库（迁移 0026 之前）没有 heartbeat_at 列；读取前按列存在与否选择 SQL。 */
export function presenceHeartbeatColumn(db: {
  prepare(sql: string): { all(): unknown[] };
}): boolean {
  return (
    db.prepare("pragma table_info(session_runtime_presence)").all() as Array<{ name: string }>
  )
    .map((row) => row.name)
    .includes("heartbeat_at");
}
