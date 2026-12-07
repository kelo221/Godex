import { lstat, readFile, readdir, rename, rm, writeFile } from "node:fs/promises";
import { basename, dirname, join, relative, isAbsolute } from "node:path";

import type { SessionDataDirectory, SessionDataFilesPort, SessionDataFile } from "./contract.js";

export type { SessionDataDirectory, SessionDataFilesPort } from "./contract.js";

export interface NodeSessionDataFilesOptions {
  cliStorageRoot: string;
  /** 返回 `<cli>/memories/projects/<slug>-<hash>/memory`；删除其父目录。 */
  memoryRoot(directory: SessionDataDirectory): string;
}

/** 会话目录（每个会话一个子目录）与模型调用轨迹（每个会话一个文件）所在的位置。 */
const SESSION_DIRECTORY_ROOTS = ["artifacts", "exec", "agents", "sessions"] as const;
const MODEL_IO_DIRECTORIES = ["debug", "rollout"] as const;
const MEMORY_PROJECTS_PATH = ["memories", "projects"] as const;
// 会话 ID 直接拼进路径，必须是单个安全文件名段。
const SAFE_SESSION_ID = /^[A-Za-z0-9_-]+$/;
/** 被存储清理删除的 subagent 记录目录里留下的墓碑文件名（core/subagent/agent-index.ts 读取）。 */
export const SUBAGENT_TOMBSTONE = "purged.json";

export function createNodeSessionDataFiles(
  options: NodeSessionDataFilesOptions,
): SessionDataFilesPort {
  const root = options.cliStorageRoot;
  const sessionPaths = (sessionId: string) => {
    if (!SAFE_SESSION_ID.test(sessionId)) throw new Error("session-data.invalid-session-id");
    return [
      ...SESSION_DIRECTORY_ROOTS.map((name) => join(root, name, sessionId)),
      ...MODEL_IO_DIRECTORIES.map((name) => join(root, name, `model-io-${sessionId}.jsonl`)),
    ];
  };
  const memoryPath = (directory: SessionDataDirectory) => {
    const projectFolder = dirname(options.memoryRoot(directory));
    const projects = join(root, ...MEMORY_PROJECTS_PATH);
    const inside = relative(projects, projectFolder);
    // 只允许 memories/projects 的直接子目录，防止解析结果越界删到别处。
    if (
      !inside ||
      inside.startsWith("..") ||
      isAbsolute(inside) ||
      inside.includes("/") ||
      inside.includes("\\")
    )
      throw new Error("session-data.memory-outside-storage");
    return projectFolder;
  };
  const measureAll = async (paths: string[]) =>
    (await Promise.all(paths.map(measurePath))).reduce((sum, bytes) => sum + bytes, 0);
  const removeAll = async (paths: string[]) => {
    const bytes = await measureAll(paths);
    // rm 不跟随目录内的符号链接；顶层是链接时只删除链接本身。
    await Promise.all(paths.map((path) => rm(path, { recursive: true, force: true })));
    return bytes;
  };
  const listSessionFiles = async (sessionId: string): Promise<SessionDataFile[]> => {
    const result: SessionDataFile[] = [];
    for (const path of sessionPaths(sessionId)) {
      const kind = path === join(root, "artifacts", sessionId) ? "artifact" : "record";
      const walk = async (current: string): Promise<void> => {
        let stats;
        try {
          stats = await lstat(current);
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code === "ENOENT") return;
          throw error;
        }
        if (stats.isSymbolicLink()) {
          result.push({
            name: basename(current),
            relativePath: relative(root, current),
            kind,
            bytes: 0,
          });
          return;
        }
        if (stats.isDirectory()) {
          for (const entry of await readdir(current)) await walk(join(current, entry));
          return;
        }
        result.push({
          name: basename(current),
          relativePath: relative(root, current),
          kind,
          bytes: stats.size,
        });
      };
      // 存储类别目录若被换成链接，不能沿祖先链接清理用户文件。
      const parent = await lstat(dirname(path)).catch((error) => {
        if (error.code === "ENOENT") return null;
        throw error;
      });
      if (parent?.isSymbolicLink()) throw new Error("session-data.symlink-root");
      await walk(path);
    }
    return result.sort((a, b) => a.relativePath.localeCompare(b.relativePath));
  };
  const removeSession = async (
    sessionId: string,
    retained: readonly string[] = [],
  ): Promise<number> => {
    const paths = sessionPaths(sessionId);
    const manifest = await listSessionFiles(sessionId);
    if (!retained.length) {
      await removeAll(paths);
      return manifest.reduce((sum, file) => sum + file.bytes, 0);
    }
    // 保留 URI 定位所需的附件文件，绝不因为引用而留下正文、执行日志或其他独占附件。
    const keep = (file: SessionDataFile) =>
      file.kind === "artifact" && retained.some((id) => file.name.includes(id));
    let bytes = 0;
    for (const file of manifest) {
      if (keep(file)) continue;
      await rm(join(root, file.relativePath), { force: true });
      bytes += file.bytes;
    }
    for (const path of paths.slice(1)) await rm(path, { recursive: true, force: true });
    return bytes;
  };
  /**
   * subagent 记录在父会话目录下（`agents/<parent>/<agentId>/`，Agent 运行时写入），不在子会话自己的路径里。
   * 子会话被保留期清理删除而父任务保留时，只删 subagent 的记录文件、留墓碑，ListAgents/SendMessage 据此
   * 不再宣传或尝试恢复一个已经没有会话的 subagent（审查 P1-4）。
   */
  const removeSubagentRecord = async (
    parentSessionId: string,
    childSessionId: string,
  ): Promise<number> => {
    if (!SAFE_SESSION_ID.test(parentSessionId) || !SAFE_SESSION_ID.test(childSessionId))
      throw new Error("session-data.invalid-session-id");
    const agentsRoot = join(root, "agents");
    const parentDir = join(agentsRoot, parentSessionId);
    for (const dir of [agentsRoot, parentDir]) {
      const stats = await lstat(dir).catch((error: NodeJS.ErrnoException) => {
        if (error.code === "ENOENT") return null;
        throw error;
      });
      if (!stats) return 0;
      if (stats.isSymbolicLink()) throw new Error("session-data.symlink-root");
    }
    const readRecord = async (path: string) => {
      try {
        return JSON.parse(await readFile(path, "utf8")) as {
          agentId?: unknown;
          childSessionId?: unknown;
        };
      } catch {
        return undefined;
      }
    };
    for (const entry of await readdir(parentDir, { withFileTypes: true })) {
      if (!entry.isDirectory() || !SAFE_SESSION_ID.test(entry.name)) continue;
      const agentDir = join(parentDir, entry.name);
      // 中断过的删除只剩墓碑（metadata.json 可能已删）：按墓碑的 childSessionId 也能找到并补完。
      const metadata =
        (await readRecord(join(agentDir, "metadata.json"))) ??
        (await readRecord(join(agentDir, SUBAGENT_TOMBSTONE)));
      if (!metadata || metadata.childSessionId !== childSessionId) continue;
      const bytes = await measurePath(agentDir);
      // 先写墓碑（临时文件 + rename，原子出现）再删其他文件（审查二 P2-3）：中途崩溃时目录已被
      // 视为已清理（墓碑优先于残留的 metadata.json），不会出现「记录没了却没有墓碑」的状态。
      const tombstone = join(agentDir, SUBAGENT_TOMBSTONE);
      const temporary = `${tombstone}.${process.pid}.tmp`;
      await writeFile(
        temporary,
        `${JSON.stringify({
          agentId: typeof metadata.agentId === "string" ? metadata.agentId : entry.name,
          childSessionId,
          purgedAt: new Date().toISOString(),
          reason: "storage-cleanup",
        })}\n`,
        "utf8",
      );
      await rename(temporary, tombstone);
      for (const file of await readdir(agentDir))
        if (file !== SUBAGENT_TOMBSTONE)
          await rm(join(agentDir, file), { recursive: true, force: true });
      return bytes;
    }
    return 0;
  };
  return {
    measureSession: async (sessionId) => measureAll(sessionPaths(sessionId)),
    removeSession,
    removeSubagentRecord,
    listSessionFiles,
    measureMemory: async (directory) => measureAll([memoryPath(directory)]),
    removeMemory: async (directory) => removeAll([memoryPath(directory)]),
  };
}

async function measurePath(path: string): Promise<number> {
  let stats;
  try {
    stats = await lstat(path);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return 0;
    throw error;
  }
  if (stats.isSymbolicLink()) return 0;
  if (!stats.isDirectory()) return stats.size;
  const entries = await readdir(path);
  const sizes = await Promise.all(entries.map((entry) => measurePath(join(path, entry))));
  return sizes.reduce((sum, bytes) => sum + bytes, 0);
}
