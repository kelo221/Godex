import type { Logger, LoggerFactory } from "@zcode/contracts";
import { pruneModelIoDirectories } from "@zcode/adapters/storage";
import { resolveZCodeRuntimeEnv } from "@zcode/shared";
import { getModelIoDir } from "./app/paths.js";

interface RetentionAwareLoggerFactory extends LoggerFactory {
  scheduleLogRetentionCleanup(options?: { logger?: Logger }): unknown;
}

export function scheduleStartupLogRetentionCleanup(
  loggerFactory: LoggerFactory,
  logger: Logger,
): void {
  if (!hasRetentionScheduler(loggerFactory)) return;

  loggerFactory.scheduleLogRetentionCleanup({
    logger: logger.child({
      module: "adapters.logging",
    }),
  });
}

function hasRetentionScheduler(
  loggerFactory: LoggerFactory,
): loggerFactory is RetentionAwareLoggerFactory {
  return (
    "scheduleLogRetentionCleanup" in loggerFactory &&
    typeof loggerFactory.scheduleLogRetentionCleanup === "function"
  );
}

/** 启动后延迟执行，避开启动关键路径。 */
export const MODEL_IO_STARTUP_PRUNE_DELAY_MS = 30_000;
const scheduledModelIoRoots = new Set<string>();

/**
 * 启动时把 `cli/debug` 与 `cli/rollout` 裁剪到最近 3 个会话文件（no-session 文件保留）。
 * 开发态 debug 目录写入时不轮转（多个 Agent/subagent 并发追加，按数量轮转会删掉正在写的文件），
 * 实测累积到 1.3 GB，所以在进程启动时裁剪。每个进程每个存储根只调度一次；多个后端同时裁剪是幂等的。
 * 测试态不写 model-io，也不裁剪，避免单测碰到开发者真实目录。
 * 用户开启了 model-io 全量保留（显式诊断模式）时整次跳过；该开关可在运行中切换，所以在执行时读取。
 * 最近修改的文件与存活驻留会话的文件不删（审查 P1-8）。
 * 规格 §6：docs/superpowers/specs/2026-12-07-storage-retention-and-compaction.md。
 */
export function scheduleStartupModelIoRetention(input: {
  cliStorageRoot: string;
  env: Record<string, string | undefined>;
  logger?: Logger;
  delayMs?: number;
  /** 执行时读取的全量保留开关。 */
  isFullRetentionEnabled?: () => boolean;
  /** 执行时读取的存活驻留会话（session_runtime_presence）。 */
  liveSessionIds?: () => Promise<readonly string[]> | readonly string[] | undefined;
}): boolean {
  // 测试运行器（vitest / bun test）设置 NODE_ENV=test；真实入口会先清洗掉 NODE_ENV。
  if (resolveZCodeRuntimeEnv(input.env) === "test" || process.env.NODE_ENV === "test") return false;
  if (scheduledModelIoRoots.has(input.cliStorageRoot)) return false;
  scheduledModelIoRoots.add(input.cliStorageRoot);
  const timer = setTimeout(() => {
    void runStartupModelIoPrune(input)
      .then((result) => {
        if (!result.deletedFiles) return;
        input.logger?.info("Model I/O logs pruned", {
          event: "storage.model_io.pruned",
          deletedFiles: result.deletedFiles,
          bytes: result.bytes,
        });
      })
      .catch((error: unknown) => {
        input.logger?.warn("Model I/O log pruning failed", {
          event: "storage.model_io.prune_failed",
          error: error instanceof Error ? error.message : String(error),
        });
      });
  }, input.delayMs ?? MODEL_IO_STARTUP_PRUNE_DELAY_MS);
  timer.unref?.();
  return true;
}

/** 一次启动裁剪（可单独测试）：全量保留开启时什么都不删。 */
export async function runStartupModelIoPrune(input: {
  cliStorageRoot: string;
  isFullRetentionEnabled?: () => boolean;
  liveSessionIds?: () => Promise<readonly string[]> | readonly string[] | undefined;
  now?: number;
}): Promise<{ deletedFiles: number; bytes: number }> {
  if (input.isFullRetentionEnabled?.()) return { deletedFiles: 0, bytes: 0 };
  let live: readonly string[] | undefined;
  try {
    live = await input.liveSessionIds?.();
  } catch {
    // 驻留查询失败（库忙或已关闭）时不知道哪些会话在写：这次不删，下次启动再裁剪。
    return { deletedFiles: 0, bytes: 0 };
  }
  return pruneModelIoDirectories(
    [getModelIoDir(input.cliStorageRoot, true), getModelIoDir(input.cliStorageRoot, false)],
    { liveSessionIds: new Set(live ?? []), now: input.now },
  );
}
