// 保留期清理执行器：租约 → 写入日志 → 收集中断 → 规划 → 一次引用扫描 → 逐批（准入 → 排空日志 →
// 写保留列表 → 删文件 → 删行）。任一时刻至多一批处于 deleting（审查二 P1-1）。
// 只在一次性 `storage-maintenance retention` 进程里运行，不在 Agent 后端里跑（规格 §2.5、§3）。
import { randomUUID } from "node:crypto";
import type { DatabaseSync } from "node:sqlite";
import type { Logger } from "@zcode/contracts";
import type { SessionDataFilesPort } from "../session-data-files/index.js";
import {
  retainedArtifacts,
  scanArtifactReferences,
  withBusyBackoff,
  type ArtifactReferenceIndex,
} from "./artifact-references.js";
import type {
  RetentionCandidate,
  RetentionPolicy,
  RetentionProgress,
  RetentionReport,
} from "./contract.js";
import { planRetention } from "./retention-plan.js";
import {
  MaintenanceLeaseLostError,
  RETENTION_OPERATION_PREFIX,
  acquireMaintenanceLease,
  admitRetentionBatch,
  clearStaleReferenceLogIfIdle,
  completeRetentionBatch,
  countUnfinishedRetention,
  drainChunkReferences,
  heartbeatMaintenanceLease,
  isBusyError,
  isProcessAlive as defaultIsProcessAlive,
  listInterruptedPurges,
  loadRetentionFacts,
  reclaimableBytes,
  releaseMaintenanceLease,
  startReferenceLog,
  stopReferenceLog,
  storeRetainedArtifacts,
  sweepDeadPresence,
  type PurgeTree,
} from "./retention-store.js";

const DAY_MS = 24 * 60 * 60 * 1000;
export const DEFAULT_RETENTION_BATCH_SIZE = 20;
export const DEFAULT_RETENTION_PAUSE_MS = 25;
/** 心跳超过该时长未刷新的保留期租约视为持有者已卡死或崩溃（规格 §3）。 */
export const RETENTION_LEASE_STALE_MS = 10 * 60 * 1000;
/** 引用扫描期间续租的间隔（扫描本身没有写事务）。 */
export const RETENTION_SCAN_HEARTBEAT_MS = 30 * 1000;

export interface RetentionDeps {
  db: DatabaseSync;
  files: SessionDataFilesPort;
  logger?: Logger;
  now?: () => number;
  isProcessAlive?: (pid: number) => boolean;
  sleep?: (ms: number) => Promise<void>;
}

export interface RetentionRunOptions {
  policy: RetentionPolicy;
  /** 忽略最小间隔（「立即清理」）。 */
  force?: boolean;
  minIntervalMs?: number;
  batchSize?: number;
  pauseMs?: number;
  referenceRowidChunk?: number;
  runId?: string;
  onProgress?: (progress: RetentionProgress) => void;
  /** 测试钩子：引用扫描之后、第一批准入之前（验证扫描后、准入前写入的引用由日志补上）。 */
  afterScan?: () => void | Promise<void>;
  /** 测试钩子：每批准入之后、排空日志之前（验证准入后的新增引用被触发器拒绝）。 */
  afterAdmission?: (admitted: readonly PurgeTree[]) => void | Promise<void>;
}

function failureCode(error: unknown): string {
  if (error instanceof MaintenanceLeaseLostError) return error.code;
  if (isBusyError(error)) return "busy";
  const code = (error as NodeJS.ErrnoException | undefined)?.code;
  return typeof code === "string" && code ? code : "unknown";
}

function batches<T>(items: readonly T[], size: number): T[][] {
  const out: T[][] = [];
  for (let i = 0; i < items.length; i += size) out.push(items.slice(i, i + size));
  return out;
}

export async function runRetention(
  deps: RetentionDeps,
  options: RetentionRunOptions,
): Promise<RetentionReport> {
  const now = deps.now ?? Date.now;
  const startedAt = now();
  const isAlive = deps.isProcessAlive ?? defaultIsProcessAlive;
  const sleep = deps.sleep ?? ((ms: number) => new Promise<void>((r) => setTimeout(r, ms)));
  const pauseMs = options.pauseMs ?? DEFAULT_RETENTION_PAUSE_MS;
  const pause = () => sleep(pauseMs);
  const runId = options.runId ?? randomUUID();
  const batchSize = Math.max(1, options.batchSize ?? DEFAULT_RETENTION_BATCH_SIZE);
  const report: RetentionReport = {
    kind: "retention",
    status: "completed",
    runId,
    deletedTaskIds: [],
    deletedTasks: 0,
    deletedSubagents: 0,
    deletedSessions: 0,
    resumed: 0,
    kept: { inUse: 0, changed: 0 },
    failed: [],
    fileBytes: 0,
    reclaimableBytes: 0,
    durationMs: 0,
  };
  const finish = (status: RetentionReport["status"], reason?: RetentionReport["reason"]) => {
    report.status = status;
    if (reason) report.reason = reason;
    report.reclaimableBytes = reclaimableBytes(deps.db);
    report.durationMs = Math.max(0, now() - startedAt);
    return report;
  };
  const { subagentDays, taskDays } = options.policy;
  const policyOff = subagentDays === null && taskDays === null;
  // 只读查询遇到 busy 用扫描同样的退避；一直忙就报告 failed/busy（退出码 0），不让进程以 1 退出（审查三 P3-3）。
  const readBusyBackoff = <T>(fn: () => T) => withBusyBackoff(fn, { sleep, isBusy: isBusyError });
  // 崩溃留下的写入日志：没有存活租约时清掉（审查三 P2-2）。尽力而为，失败留给下一次。
  const clearStaleLog = async () => {
    try {
      await readBusyBackoff(() =>
        clearStaleReferenceLogIfIdle(deps.db, { now: now(), isProcessAlive: isAlive }),
      );
    } catch (error) {
      deps.logger?.warn("Storage retention could not clear a stale reference log", {
        event: "storage.retention.stale_log_clear_failed",
        code: failureCode(error),
      });
    }
  };
  // 两条规则都关闭时仍要补完中断的保留期凭据（审查二 P1-2）：deleting 的任务对所有列表隐藏且禁止写入，
  // 不能因为用户关了清理就永远卡住。没有要补完的才报 disabled，且不拿租约。
  let unfinished: number;
  try {
    unfinished = await readBusyBackoff(() => countUnfinishedRetention(deps.db));
  } catch (error) {
    if (!isBusyError(error)) throw error;
    return finish("failed", "busy");
  }
  if (policyOff && unfinished === 0) {
    await clearStaleLog();
    return finish("skipped", "disabled");
  }

  // 写锁忙时重试一次；仍忙则由调用方按失败处理，下次运行再处理。
  const withBusyRetry = async <T>(fn: () => T): Promise<T> => {
    try {
      return fn();
    } catch (error) {
      if (!isBusyError(error)) throw error;
      await sleep(Math.max(pauseMs, 250));
      return fn();
    }
  };

  const lease = await withBusyRetry(() =>
    acquireMaintenanceLease(deps.db, {
      runId,
      kind: "retention",
      now: now(),
      // 有中断凭据时忽略最小间隔：上次成功记录不代表之后没有崩溃的运行。
      force: (options.force ?? false) || unfinished > 0,
      minIntervalMs: options.minIntervalMs ?? 0,
      staleAfterMs: RETENTION_LEASE_STALE_MS,
      isProcessAlive: isAlive,
    }),
  );
  if (!lease.acquired) {
    // 「最近已运行」时没有别的运行持有租约，正好清掉崩溃留下的日志；running 时日志属于持有者。
    if (lease.reason === "recent") await clearStaleLog();
    return finish("skipped", lease.reason);
  }

  let succeeded = false;
  let leaseLost = false;
  let scanBusy = false;
  let logStarted = false;
  let logStopped = false;
  try {
    const liveness = () => ({ isProcessAlive: isAlive, now: now() });
    // 0. 清掉进程已不在的驻留行（审查三 P1-2）：被强杀的后端留下的行不该挡住它们的树。
    await withBusyRetry(() =>
      sweepDeadPresence(deps.db, { runId, now: now(), isProcessAlive: isAlive }),
    );
    // 1. 写入日志先于扫描提交：此后带附件 URI 的写入都会被记下，扫描不会漏掉运行期间的插入或更新。
    //    事务里校验租约（审查三 P1-1），被接管的旧运行在这里停下。
    await withBusyRetry(() => startReferenceLog(deps.db, runId, now()));
    logStarted = true;

    // 2. 上次中断的保留期凭据（只认 retention: 前缀；有存活驻留的留给之后）。
    // 3. 规划（两条规则都关闭时只补完中断）。两次只读查询 busy 时退避，一直忙则整次 failed/busy。
    const exclude = new Set(options.policy.excludeSessionIds ?? []);
    let interrupted: Awaited<ReturnType<typeof listInterruptedPurges>> = { trees: [], live: [] };
    let candidates: RetentionCandidate[] = [];
    try {
      interrupted = await readBusyBackoff(() => listInterruptedPurges(deps.db, liveness()));
      const at = now();
      candidates = policyOff
        ? []
        : planRetention(
            await readBusyBackoff(() => loadRetentionFacts(deps.db, { exclude, ...liveness() })),
            {
              subagent: subagentDays === null ? null : at - subagentDays * DAY_MS,
              task: taskDays === null ? null : at - taskDays * DAY_MS,
            },
          );
    } catch (error) {
      if (!isBusyError(error)) throw error;
      scanBusy = true;
    }
    report.kept.inUse += interrupted.live.length;
    const total = interrupted.trees.length + candidates.length;
    let done = 0;
    let deletedTrees = 0;
    options.onProgress?.({ kind: "progress", done, total, deletedTrees });

    // 4. 一次引用扫描，覆盖全部候选与中断的会话；此时还没有任何准入，扫描失败不留下 deleting 凭据。
    const targets = new Set([
      ...interrupted.trees.flatMap((tree) => tree.sessionIds),
      ...candidates.flatMap((candidate) => candidate.sessionIds),
    ]);
    let references: ArtifactReferenceIndex = new Map();
    if (targets.size && !scanBusy) {
      let lastHeartbeat = now();
      try {
        references = await scanArtifactReferences(deps.db, targets, {
          rowidChunk: options.referenceRowidChunk,
          sleep,
          isBusy: isBusyError,
          pause: async () => {
            await sleep(0);
            if (now() - lastHeartbeat < RETENTION_SCAN_HEARTBEAT_MS) return;
            try {
              heartbeatMaintenanceLease(deps.db, runId, now());
              lastHeartbeat = now();
            } catch (error) {
              // 忙就下一段再续；租约被接管则停止。
              if (!isBusyError(error)) throw error;
            }
          },
        });
      } catch (error) {
        if (!isBusyError(error)) throw error;
        scanBusy = true;
      }
    }
    if (!scanBusy) {
      await options.afterScan?.();
      // 5. 逐批：准入 → 排空日志 → 写保留列表 → 删文件（含 subagent 记录）→ 删行。
      //    中断的树已是 deleting，排在最前；失败只记受影响的树（审查 P2-11）。
      const chunks: Array<{ resumed: PurgeTree[]; candidates: RetentionCandidate[] }> = [
        ...batches(interrupted.trees, batchSize).map((resumed) => ({ resumed, candidates: [] })),
        ...batches<RetentionCandidate>(candidates, batchSize).map((batch) => ({
          resumed: [],
          candidates: batch,
        })),
      ];
      for (const chunk of chunks) {
        const work: PurgeTree[] = [...chunk.resumed];
        if (chunk.candidates.length) {
          try {
            const admission = await withBusyRetry(() =>
              admitRetentionBatch(deps.db, {
                candidates: chunk.candidates,
                runId,
                operationId: `${RETENTION_OPERATION_PREFIX}${runId}`,
                exclude,
                ...liveness(),
              }),
            );
            for (const { reason } of admission.skipped)
              if (reason === "in-use") report.kept.inUse += 1;
              else report.kept.changed += 1;
            done += admission.skipped.length;
            work.push(...admission.admitted);
          } catch (error) {
            if (error instanceof MaintenanceLeaseLostError) throw error;
            // 准入事务整体回滚：本批没有任何凭据，整批记为失败。
            for (const candidate of chunk.candidates)
              report.failed.push({ sessionId: candidate.rootId, code: failureCode(error) });
            done += chunk.candidates.length;
            options.onProgress?.({ kind: "progress", done, total, deletedTrees });
            await pause();
            continue;
          }
        }
        if (!work.length) {
          options.onProgress?.({ kind: "progress", done, total, deletedTrees });
          await pause();
          continue;
        }
        await options.afterAdmission?.(work);
        const plans = work.map((tree) => ({ tree, retained: new Map<string, string[]>() }));
        try {
          await withBusyRetry(() =>
            drainChunkReferences(deps.db, { runId, now: now(), index: references, targets }),
          );
          for (const plan of plans) {
            plan.retained = retainedArtifacts(references, plan.tree.sessionIds);
            for (const [id, list] of plan.tree.storedRetained)
              plan.retained.set(id, [...new Set([...(plan.retained.get(id) ?? []), ...list])]);
          }
          await withBusyRetry(() =>
            storeRetainedArtifacts(deps.db, {
              runId,
              now: now(),
              retained: plans.map((plan) => ({
                sessionIds: plan.tree.sessionIds,
                retained: plan.retained,
              })),
            }),
          );
        } catch (error) {
          if (error instanceof MaintenanceLeaseLostError) throw error;
          // 凭据仍是 deleting（保留列表未知）：不删文件，下次运行重新扫描后补完。
          for (const { tree } of plans)
            report.failed.push({ sessionId: tree.rootId, code: failureCode(error) });
          done += work.length;
          options.onProgress?.({ kind: "progress", done, total, deletedTrees });
          await pause();
          continue;
        }
        // 先删文件再删行：文件失败时凭据仍是 deleting，下次运行补完。
        const filesRemoved: PurgeTree[] = [];
        for (const { tree, retained } of plans) {
          try {
            for (const id of tree.sessionIds)
              report.fileBytes += await deps.files.removeSession(id, retained.get(id) ?? []);
            if (tree.kind === "subagent" && tree.parentId && deps.files.removeSubagentRecord)
              report.fileBytes += await deps.files.removeSubagentRecord(tree.parentId, tree.rootId);
            filesRemoved.push(tree);
          } catch (error) {
            report.failed.push({ sessionId: tree.rootId, code: failureCode(error) });
          }
        }
        try {
          report.deletedSessions += await withBusyRetry(() =>
            completeRetentionBatch(
              deps.db,
              filesRemoved.map((tree) => tree.rootId),
              { runId, now: now() },
            ),
          );
          for (const tree of filesRemoved) {
            deletedTrees += 1;
            if (tree.resumed) report.resumed += 1;
            if (tree.kind === "task") {
              report.deletedTasks += 1;
              report.deletedTaskIds.push(tree.rootId);
            } else report.deletedSubagents += 1;
          }
        } catch (error) {
          if (error instanceof MaintenanceLeaseLostError) throw error;
          // 删行事务回滚：只有文件已删的树受影响，它们的凭据仍是 deleting，下次补完。
          for (const tree of filesRemoved)
            report.failed.push({ sessionId: tree.rootId, code: failureCode(error) });
        }
        done += work.length;
        options.onProgress?.({ kind: "progress", done, total, deletedTrees });
        await pause();
      }
      succeeded = true;
    }
  } catch (error) {
    if (!(error instanceof MaintenanceLeaseLostError)) throw error;
    // 租约已被接管（本运行心跳超时后另一个运行开始了）：立即停止，不释放别人的租约。
    leaseLost = true;
    deps.logger?.warn("Storage retention lost its maintenance lease", {
      event: "storage.retention.lease_lost",
      runId,
    });
  } finally {
    if (logStarted)
      try {
        await withBusyRetry(() => stopReferenceLog(deps.db, runId));
        logStopped = true;
      } catch (error) {
        // 留着的日志行由下一次运行清掉；日志只记带附件 URI 的写入，增长有限。
        deps.logger?.warn("Storage retention could not stop its reference log", {
          event: "storage.retention.reference_log_stop_failed",
          code: failureCode(error),
        });
      }
    // 只有干净完成（日志已关闭、无失败、没有留下 deleting 的保留期凭据）才记录本次运行，否则下次
    // 启动重试（审查二 P1-2、审查三 P2-2）。
    let clean = succeeded && logStopped && report.failed.length === 0;
    if (clean)
      try {
        clean = countUnfinishedRetention(deps.db) === 0;
      } catch {
        clean = false;
      }
    const success = clean
      ? {
          runId,
          deletedTasks: report.deletedTasks,
          deletedSubagents: report.deletedSubagents,
          fileBytes: report.fileBytes,
        }
      : undefined;
    try {
      await withBusyRetry(() => releaseMaintenanceLease(deps.db, { runId, now: now(), success }));
    } catch (error) {
      // 释放失败只影响下次运行等待租约过期（心跳超时或进程退出），不改变本次结果。
      deps.logger?.warn("Storage retention lease release failed", {
        event: "storage.retention.lease_release_failed",
        code: failureCode(error),
      });
    }
  }
  if (leaseLost) finish("failed", "lease-lost");
  else if (scanBusy) finish("failed", "busy");
  else finish("completed");
  deps.logger?.info("Storage retention completed", {
    event: "storage.retention.completed",
    runId,
    outcome: report.status,
    deletedTasks: report.deletedTasks,
    deletedSubagents: report.deletedSubagents,
    deletedSessions: report.deletedSessions,
    resumed: report.resumed,
    keptInUse: report.kept.inUse,
    keptChanged: report.kept.changed,
    failed: report.failed.length,
    fileBytes: report.fileBytes,
    reclaimableBytes: report.reclaimableBytes,
    durationMs: report.durationMs,
  });
  return report;
}
