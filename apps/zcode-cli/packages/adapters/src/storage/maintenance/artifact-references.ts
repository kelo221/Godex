// 保留期清理的附件引用：一次前置扫描 + 运行期间的写入日志（规格 §2.5、§4）。
// - 扫描与永久删除同一组来源（ARTIFACT_REFERENCE_SOURCES），按 rowid 分段执行，单条语句与读事务
//   都不会横跨整张 part 表（实测 8.7 GB），后端的 WAL checkpoint 因而能在扫描期间推进。
// - 扫描在任何准入之前跑完；扫描开始前先打开写入日志（session_purge_scan，迁移 0027），之后任何
//   带附件 URI 的插入或更新都记下 (表, rowid)。每批准入后排空日志、重读这些行，扫描结果对该批完整：
//   准入前的写入在日志里，准入后的新增引用被守卫触发器拒绝（审查二 P1-1；rowid 水位线漏掉更新）。
import type { DatabaseSync } from "node:sqlite";
import {
  ARTIFACT_REFERENCE_SOURCES,
  ARTIFACT_REFERENCE_URI,
} from "../session-store/repositories/sessions.js";

/** 目标会话 → 附件 ID → 引用它的其他未软删除会话。 */
export type ArtifactReferenceIndex = Map<string, Map<string, Set<string>>>;

/** 扫描遇到 SQLITE_BUSY/LOCKED 时的重试：100 ms 起翻倍，共 6 次（约 6 s），之后整次运行以 busy 失败。 */
export const SCAN_BUSY_ATTEMPTS = 6;
export const SCAN_BUSY_BACKOFF_MS = 100;

export interface ReferenceScanOptions {
  rowidChunk?: number;
  /** 每段之间让出事件循环与写锁（并续租）。 */
  pause?: () => Promise<void>;
  sleep?: (ms: number) => Promise<void>;
  isBusy?: (error: unknown) => boolean;
}

function addReferences(
  index: ArtifactReferenceIndex,
  targets: ReadonlySet<string>,
  row: { session_id: string; body: string },
): void {
  for (const match of row.body.matchAll(ARTIFACT_REFERENCE_URI)) {
    let target: string;
    let artifactId: string;
    try {
      target = decodeURIComponent(match[1]!);
      artifactId = decodeURIComponent(match[2]!);
    } catch {
      continue;
    }
    if (target === row.session_id || !targets.has(target)) continue;
    const artifacts = index.get(target) ?? new Map<string, Set<string>>();
    const referrers = artifacts.get(artifactId) ?? new Set<string>();
    referrers.add(row.session_id);
    artifacts.set(artifactId, referrers);
    index.set(target, artifacts);
  }
}

/** 读路径的 busy 退避（扫描与运行开始前的只读查询共用）。 */
export async function withBusyBackoff<T>(
  fn: () => T,
  options: Pick<ReferenceScanOptions, "sleep" | "isBusy">,
): Promise<T> {
  const sleep = options.sleep ?? ((ms: number) => new Promise<void>((r) => setTimeout(r, ms)));
  for (let attempt = 1; ; attempt += 1) {
    try {
      return fn();
    } catch (error) {
      if (!options.isBusy?.(error) || attempt >= SCAN_BUSY_ATTEMPTS) throw error;
      await sleep(SCAN_BUSY_BACKOFF_MS * 2 ** (attempt - 1));
    }
  }
}

export async function scanArtifactReferences(
  db: DatabaseSync,
  targets: ReadonlySet<string>,
  options: ReferenceScanOptions = {},
): Promise<ArtifactReferenceIndex> {
  const index: ArtifactReferenceIndex = new Map();
  if (!targets.size) return index;
  const chunk = Math.max(1, options.rowidChunk ?? 5_000);
  for (const source of ARTIFACT_REFERENCE_SOURCES) {
    // 从 min(rowid) 开始（审查三 P3-3）：早年删掉的行让 rowid 从很大的值起步，从 0 起会空转很多段。
    const bounds = await withBusyBackoff(
      () =>
        db.prepare(`select min(rowid) as lo, max(rowid) as hi from ${source.table}`).get() as
          | { lo: number | null; hi: number | null }
          | undefined,
      options,
    );
    if (bounds?.hi === null || bounds?.hi === undefined) continue;
    const first = Number(bounds.lo ?? 0) - 1;
    const last = Number(bounds.hi);
    const query = db.prepare(
      `select s.id as session_id, ${source.body} as body from ${source.from}
       where t.rowid > ? and t.rowid <= ? and s.time_deleted is null
         and instr(${source.body}, 'zcode-artifact://') > 0`,
    );
    for (let from = first; from < last; from += chunk) {
      const rows = await withBusyBackoff(
        () => query.all(from, from + chunk) as Array<{ session_id: string; body: string }>,
        options,
      );
      for (const row of rows) addReferences(index, targets, row);
      await options.pause?.();
    }
  }
  return index;
}

/**
 * 在调用方的写事务里排空写入日志：重读每个记下的行，把它现在持有的引用并入扫描结果，然后删除日志。
 * 写锁在手，排空期间不会有新的日志条目；之后再写的行会重新记入，下一次排空再读。
 */
export function drainReferenceLog(
  db: DatabaseSync,
  index: ArtifactReferenceIndex,
  targets: ReadonlySet<string>,
): number {
  const entries = db
    .prepare("select table_name, row_id from session_purge_reference_log")
    .all() as Array<{ table_name: string; row_id: number }>;
  const queries = new Map(
    ARTIFACT_REFERENCE_SOURCES.map((source) => [
      source.table,
      db.prepare(
        `select s.id as session_id, ${source.body} as body from ${source.from}
         where t.rowid = ? and s.time_deleted is null`,
      ),
    ]),
  );
  for (const entry of entries) {
    const row = queries.get(entry.table_name)?.get(entry.row_id) as
      | { session_id: string; body: string | null }
      | undefined;
    if (row?.body) addReferences(index, targets, { session_id: row.session_id, body: row.body });
  }
  db.exec("delete from session_purge_reference_log");
  return entries.length;
}

/**
 * 树外仍引用的附件按会话列出（需保留的文件）。同一次运行里另一棵待删树的引用也算树外：
 * 那棵树之后仍可能删除失败而留下，保守保留。
 */
export function retainedArtifacts(
  index: ArtifactReferenceIndex,
  treeIds: readonly string[],
): Map<string, string[]> {
  const inside = new Set(treeIds);
  const retained = new Map<string, string[]>();
  for (const id of treeIds) {
    for (const [artifactId, referrers] of index.get(id) ?? []) {
      if (![...referrers].some((referrer) => !inside.has(referrer))) continue;
      retained.set(id, [...(retained.get(id) ?? []), artifactId]);
    }
  }
  return retained;
}
