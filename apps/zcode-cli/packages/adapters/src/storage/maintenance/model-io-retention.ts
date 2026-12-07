// model-io 诊断轨迹的保留规则：只保留最近 N 个会话文件（按 mtime），`model-io-no-session.jsonl`
// 不是会话文件，不计数也不删除（它已有单文件大小上限）。生产写入时的轮转与启动裁剪共用此规则。
// 规格 §6：docs/superpowers/specs/2026-12-07-storage-retention-and-compaction.md。
import { readdir, rm, stat } from "node:fs/promises";
import { join } from "node:path";

export const MODEL_IO_KEEP_SESSION_FILES = 3;
export const MODEL_IO_NO_SESSION_FILE = "model-io-no-session.jsonl";

export function isModelIoSessionFile(name: string): boolean {
  return (
    name.startsWith("model-io-") && name.endsWith(".jsonl") && name !== MODEL_IO_NO_SESSION_FILE
  );
}

/** 最近修改过的文件可能正被别的进程追加：启动裁剪不删（规格 §6）。 */
export const MODEL_IO_PRUNE_GRACE_MS = 10 * 60 * 1000;

/** `model-io-<sessionId>.jsonl` → sessionId；不是会话文件时为 undefined。 */
export function modelIoSessionId(name: string): string | undefined {
  return isModelIoSessionFile(name) ? name.slice("model-io-".length, -".jsonl".length) : undefined;
}

/**
 * 返回应删除的会话文件名（最旧的先列出）；保留最新的 keep 个。isProtected 命中的文件
 * （启动裁剪：最近修改或会话仍驻留）不删，但照样占用保留名额，因此可能保留多于 keep 个。
 */
export function selectModelIoFilesToPrune(
  entries: ReadonlyArray<{ name: string; mtimeMs: number }>,
  keep: number,
  isProtected: (entry: { name: string; mtimeMs: number }) => boolean = () => false,
): string[] {
  const sessions = entries
    .filter((entry) => isModelIoSessionFile(entry.name))
    // mtime 相同（粗粒度时钟下连续写入）时按文件名倒序视为更新，与旧轮转的稳定升序淘汰结果一致。
    .sort((a, b) => b.mtimeMs - a.mtimeMs || b.name.localeCompare(a.name));
  return sessions
    .slice(Math.max(0, keep))
    .filter((entry) => !isProtected(entry))
    .reverse()
    .map((entry) => entry.name);
}

export interface ModelIoPruneOptions {
  keep?: number;
  now?: number;
  graceMs?: number;
  /** 有存活驻留的会话（session_runtime_presence）：它们的文件可能正在写入。 */
  liveSessionIds?: ReadonlySet<string>;
}

export interface ModelIoPruneResult {
  deletedFiles: number;
  bytes: number;
}

/**
 * 启动裁剪：目录不存在或单个文件删除失败都不阻断，返回实际删除的数量与字节。
 * 最近 graceMs 内修改过的文件与存活驻留会话的文件不删（审查 P1-8：别的进程可能正在追加）。
 */
export async function pruneModelIoDirectories(
  directories: readonly string[],
  options: ModelIoPruneOptions = {},
): Promise<ModelIoPruneResult> {
  const keep = options.keep ?? MODEL_IO_KEEP_SESSION_FILES;
  const now = options.now ?? Date.now();
  const graceMs = options.graceMs ?? MODEL_IO_PRUNE_GRACE_MS;
  const live = options.liveSessionIds ?? new Set<string>();
  const isProtected = (entry: { name: string; mtimeMs: number }) =>
    now - entry.mtimeMs < graceMs || live.has(modelIoSessionId(entry.name) ?? "");
  const result: ModelIoPruneResult = { deletedFiles: 0, bytes: 0 };
  for (const dir of directories) {
    let names: string[];
    try {
      names = await readdir(dir);
    } catch {
      continue;
    }
    const entries: Array<{ name: string; mtimeMs: number; size: number }> = [];
    for (const name of names.filter(isModelIoSessionFile)) {
      try {
        const info = await stat(join(dir, name));
        if (info.isFile()) entries.push({ name, mtimeMs: info.mtimeMs, size: info.size });
      } catch {
        // 并发进程刚删掉：跳过。
      }
    }
    for (const name of selectModelIoFilesToPrune(entries, keep, isProtected)) {
      try {
        await rm(join(dir, name), { force: true });
        result.deletedFiles += 1;
        result.bytes += entries.find((entry) => entry.name === name)?.size ?? 0;
      } catch {
        // Windows 上被占用的文件留到下次。
      }
    }
  }
  return result;
}
