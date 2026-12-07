// 数据库空间统计与压缩（原地 VACUUM）。只由用户在设置里触发，GPUI 先卸载全部后端。
// 规格 §5：docs/superpowers/specs/2026-12-07-storage-retention-and-compaction.md。
//
// 选原地 VACUUM 而不是 VACUUM INTO + 换文件：VACUUM 是一个 SQLite 事务，崩溃或被拒都保留原库，
// WAL/SHM 保持一致；换文件需要所有进程关闭句柄，Windows 上不能替换已打开的文件，
// 且换文件期间有后端重新打开库就会丢写入。
import { existsSync } from "node:fs";
import { stat, statfs } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname } from "node:path";
import { DatabaseSync } from "node:sqlite";
import type { Logger } from "@zcode/contracts";
import { randomUUID } from "node:crypto";
import { isPresenceLive, presenceHeartbeatColumn } from "../session-store/rows.js";
import type { CompactionReport, StorageStats } from "./contract.js";
import {
  acquireMaintenanceLease,
  clearStaleReferenceLogIfIdle,
  isBusyError,
  sweepDeadPresence,
  isProcessAlive as defaultIsProcessAlive,
  releaseMaintenanceLease,
} from "./retention-store.js";

/** VACUUM 等写锁的上限：超过即报告 busy（「稍后再试」），绝不挂起。 */
export const COMPACTION_BUSY_TIMEOUT_MS = 2_000;
const SAFETY_MARGIN_BYTES = 64 * 1024 * 1024;
/** VACUUM 是一条无法续心跳的语句：压缩持有的维护租约按 6 小时失效（规格 §3）。 */
export const COMPACTION_LEASE_STALE_MS = 6 * 60 * 60 * 1000;

export interface CompactionDeps {
  dbPath: string;
  busyTimeoutMs?: number;
  /** 路径所在卷的可用字节数。 */
  diskFree?: (path: string) => Promise<number>;
  tempDir?: string;
  isProcessAlive?: (pid: number) => boolean;
  logger?: Logger;
  now?: () => number;
}

async function defaultDiskFree(path: string): Promise<number> {
  const info = await statfs(path);
  return Number(info.bavail) * Number(info.bsize);
}

/** statfs 需要一个存在的路径：库目录还没建时退到最近的已存在祖先。 */
function existingAncestor(path: string): string {
  let current = path;
  while (!existsSync(current)) {
    const parent = dirname(current);
    if (parent === current) break;
    current = parent;
  }
  return current;
}

async function fileBytes(path: string): Promise<number> {
  try {
    return (await stat(path)).size;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return 0;
    throw error;
  }
}

function pageStats(db: DatabaseSync) {
  const pageSize = Number(
    (db.prepare("pragma page_size").get() as { page_size: number }).page_size,
  );
  const pageCount = Number(
    (db.prepare("pragma page_count").get() as { page_count: number }).page_count,
  );
  const freelist = Number(
    (db.prepare("pragma freelist_count").get() as { freelist_count: number }).freelist_count,
  );
  return {
    pageSize,
    liveBytes: (pageCount - freelist) * pageSize,
    reclaimableBytes: freelist * pageSize,
  };
}

export async function inspectStorage(deps: CompactionDeps): Promise<StorageStats> {
  const diskFree = deps.diskFree ?? defaultDiskFree;
  const dbBytes = await fileBytes(deps.dbPath);
  // 新安装还没有库：统计不应顺手创建它（目录也可能不存在），直接报告空库。
  if (dbBytes === 0) {
    return {
      kind: "stats",
      dbPath: deps.dbPath,
      dbBytes: 0,
      walBytes: 0,
      pageSize: 0,
      liveBytes: 0,
      reclaimableBytes: 0,
      diskFreeBytes: await diskFree(existingAncestor(dirname(deps.dbPath))),
    };
  }
  // 不用 readOnly：WAL 库在没有 -shm 时只读打开会失败；这里只执行只读 pragma。
  const db = new DatabaseSync(deps.dbPath, {
    timeout: deps.busyTimeoutMs ?? COMPACTION_BUSY_TIMEOUT_MS,
  });
  try {
    const pages = pageStats(db);
    return {
      kind: "stats",
      dbPath: deps.dbPath,
      dbBytes,
      walBytes: await fileBytes(`${deps.dbPath}-wal`),
      pageSize: pages.pageSize,
      liveBytes: pages.liveBytes,
      reclaimableBytes: pages.reclaimableBytes,
      diskFreeBytes: await diskFree(dirname(deps.dbPath)),
    };
  } finally {
    db.close();
  }
}

/**
 * 其他存活进程仍登记着会话运行态（终端里的 CLI、未卸载的后端）：VACUUM 会挡住它们的写入。
 * 存活判定与保留期清理相同（pid 合法且进程在运行，心跳只作诊断，规格 §2.4）。会话已不存在或
 * 已有删除凭据的行不算（审查三 P1-2）：那些会话不能再被写入，崩溃进程留下的这类行在 pid 被复用后
 * 不应永远挡住压缩。
 */
function foreignRuntimeAlive(
  db: DatabaseSync,
  isAlive: (pid: number) => boolean,
  now: number,
): boolean {
  const heartbeat = presenceHeartbeatColumn(db) ? "p.heartbeat_at" : "null as heartbeat_at";
  const filters = [
    hasTable(db, "session") ? "exists(select 1 from session s where s.id = p.session_id)" : "",
    hasTable(db, "session_purge")
      ? "not exists(select 1 from session_purge u where u.session_id = p.session_id)"
      : "",
  ].filter(Boolean);
  return (
    db
      .prepare(
        `select p.process_id, ${heartbeat} from session_runtime_presence p
         ${filters.length ? `where ${filters.join(" and ")}` : ""}`,
      )
      .all() as Array<{ process_id: unknown; heartbeat_at: unknown }>
  ).some((row) => Number(row.process_id) !== process.pid && isPresenceLive(row, now, isAlive));
}

function hasTable(db: DatabaseSync, name: string): boolean {
  return Boolean(
    db.prepare("select 1 from sqlite_master where type = 'table' and name = ?").get(name),
  );
}

function hasPresenceTable(db: DatabaseSync): boolean {
  return hasTable(db, "session_runtime_presence");
}

/** `pragma wal_checkpoint(TRUNCATE)` 不抛错，而是返回 {busy, log, checkpointed}；busy 非零表示没完成。 */
function checkpointBlocked(db: DatabaseSync): boolean {
  const row = db.prepare("pragma wal_checkpoint(TRUNCATE)").get() as
    | { busy?: number | bigint }
    | undefined;
  return Number(row?.busy ?? 0) !== 0;
}

export async function compactDatabase(deps: CompactionDeps): Promise<CompactionReport> {
  const now = deps.now ?? Date.now;
  const startedAt = now();
  const diskFree = deps.diskFree ?? defaultDiskFree;
  const isAlive = deps.isProcessAlive ?? defaultIsProcessAlive;
  const sizeNow = async () =>
    (await fileBytes(deps.dbPath)) + (await fileBytes(`${deps.dbPath}-wal`));
  // 是否有库只看主库文件（审查 P2-10）：只剩一个游离的 -wal 时打开会凭空建出空库。
  const mainFile = await fileBytes(deps.dbPath);
  const beforeBytes = mainFile === 0 ? 0 : await sizeNow();
  const result = (
    status: CompactionReport["status"],
    extra: Partial<CompactionReport> = {},
  ): CompactionReport => ({
    kind: "compaction",
    status,
    beforeBytes,
    afterBytes: beforeBytes,
    durationMs: Math.max(0, now() - startedAt),
    ...extra,
  });
  if (mainFile === 0) return result("failed", { message: "No database to compact." });
  let db: DatabaseSync;
  try {
    db = new DatabaseSync(deps.dbPath, {
      timeout: deps.busyTimeoutMs ?? COMPACTION_BUSY_TIMEOUT_MS,
    });
  } catch (error) {
    return result(isBusyError(error) ? "busy" : "failed", {
      message: error instanceof Error ? error.message : String(error),
    });
  }
  const runId = randomUUID();
  let leaseHeld = false;
  try {
    // 与保留期清理共用维护租约（审查 P1-7）：两者互斥由数据库保证，不只靠 GPUI。
    const lease = acquireMaintenanceLease(db, {
      runId,
      kind: "compaction",
      now: now(),
      force: true,
      minIntervalMs: 0,
      staleAfterMs: COMPACTION_LEASE_STALE_MS,
      isProcessAlive: isAlive,
    });
    if (!lease.acquired)
      return result("busy", { message: "Storage cleanup is running. Try again later." });
    leaseHeld = true;
    // 迁移过的库才有驻留表与写入日志（compact 不跑迁移）；旧库直接按「没有驻留」处理。
    if (hasPresenceTable(db)) {
      // 被强杀或崩溃的后端留下的驻留行先清掉，再判断还有没有别的进程在用（审查三 P1-2）。
      sweepDeadPresence(db, { runId, now: now(), isProcessAlive: isAlive });
      if (foreignRuntimeAlive(db, isAlive, now()))
        return result("busy", { message: "Another process still has sessions open." });
    }
    // 崩溃留下的写入日志：租约在本运行手里，不可能有保留期清理在记录（审查三 P2-2）。
    if (hasTable(db, "session_purge_scan"))
      clearStaleReferenceLogIfIdle(db, { now: now(), isProcessAlive: isAlive, holderRunId: runId });
    // checkpoint 的忙碌不抛错，只体现在返回行里（审查 P1-5）：有读者/写者挡着时不 VACUUM。
    if (checkpointBlocked(db))
      return result("busy", { message: "The database is in use. Try again later." });
    // 磁盘检查放在 checkpoint 之后：WAL 已截断，文件大小就是真实大小（审查 P2-10）。
    const pages = pageStats(db);
    const dbFile = await sizeNow();
    // VACUUM 先在临时目录写一份活页副本，WAL 模式下新页再写进 WAL，checkpoint 后才回到主库。
    const requiredOnDb = Math.max(dbFile, 2 * pages.liveBytes) + SAFETY_MARGIN_BYTES;
    const requiredOnTemp = pages.liveBytes + SAFETY_MARGIN_BYTES;
    const freeOnDbVolume = await diskFree(dirname(deps.dbPath));
    if (freeOnDbVolume < requiredOnDb)
      return result("insufficient-disk", {
        volume: "database",
        requiredBytes: requiredOnDb,
        diskFreeBytes: freeOnDbVolume,
        message: "Not enough free disk space next to the database to compact it.",
      });
    const freeOnTempVolume = await diskFree(deps.tempDir ?? tmpdir());
    if (freeOnTempVolume < requiredOnTemp)
      return result("insufficient-disk", {
        volume: "temp",
        requiredBytes: requiredOnTemp,
        diskFreeBytes: freeOnTempVolume,
        message: "Not enough free space in the temporary directory to compact the database.",
      });
    try {
      db.exec("vacuum");
    } catch (error) {
      if (isBusyError(error))
        return result("busy", { message: "The database is in use. Try again later." });
      throw error;
    }
    // VACUUM 已提交；之后的 checkpoint 被挡住时文件还没缩小，如实报告未完成而不是成功。
    const truncated = !checkpointBlocked(db);
    const report = result(truncated ? "compacted" : "incomplete", {
      afterBytes: await sizeNow(),
      requiredBytes: requiredOnDb,
      diskFreeBytes: freeOnDbVolume,
      ...(truncated
        ? {}
        : {
            message:
              "The database was compacted, but another process kept the log open; the file shrinks at its next checkpoint.",
          }),
    });
    deps.logger?.info("Storage compaction completed", {
      event: "storage.compaction.completed",
      outcome: report.status,
      beforeBytes: report.beforeBytes,
      afterBytes: report.afterBytes,
      durationMs: report.durationMs,
    });
    return report;
  } catch (error) {
    return result(isBusyError(error) ? "busy" : "failed", {
      message: error instanceof Error ? error.message : String(error),
    });
  } finally {
    if (leaseHeld)
      try {
        releaseMaintenanceLease(db, { runId, now: now() });
      } catch (error) {
        // 释放失败只让下一次维护等租约过期（进程退出即失效），不改变本次结果。
        deps.logger?.warn("Storage compaction lease release failed", {
          event: "storage.compaction.lease_release_failed",
          error: error instanceof Error ? error.message : String(error),
        });
      }
    db.close();
  }
}
