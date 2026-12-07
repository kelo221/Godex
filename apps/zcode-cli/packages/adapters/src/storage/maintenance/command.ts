// `storage-maintenance <stats|retention|compact>`：一次性进程入口，NDJSON 写 stdout。
// 与 `storage-migrate` 同类：不初始化 Provider/MCP/Agent；配置解析由 cli/run.ts 完成后传入路径。
// 规格 §7：docs/superpowers/specs/2026-12-07-storage-retention-and-compaction.md。
import { DatabaseSync } from "node:sqlite";
import type { Logger } from "@zcode/contracts";
import { createNodeSessionDataFiles } from "../session-data-files/index.js";
import { openStartupSqliteSessionStore } from "../session-store/sqlite-session-store.js";
import { compactDatabase, inspectStorage } from "./compaction.js";
import type { RetentionPolicy } from "./contract.js";
import { runRetention } from "./retention.js";

const HOUR_MS = 60 * 60 * 1000;
/** 与后端打开库时同一 busy 超时（DEFAULT_SQLITE_STARTUP_LOCK_TIMEOUT_MS）。 */
const RETENTION_BUSY_TIMEOUT_MS = 5_000;
const MAX_DAYS = 3650;

export interface StorageMaintenanceCommandInput {
  argv: readonly string[];
  stdout: { write(chunk: string): unknown };
  stderr: { write(chunk: string): unknown };
  dbPath: string;
  cliStorageRoot: string;
  logger?: Logger;
}

export interface RetentionArguments {
  policy: RetentionPolicy;
  force: boolean;
  minIntervalMs: number;
  batchSize?: number;
}

function parseDays(flag: string, value: string | undefined): number | null {
  if (value === "off") return null;
  const days = Number(value);
  if (!value || !Number.isInteger(days) || days < 1 || days > MAX_DAYS)
    throw new Error(`${flag} expects a day count (1-${MAX_DAYS}) or "off"`);
  return days;
}

export function parseRetentionArguments(args: readonly string[]): RetentionArguments {
  let subagentDays: number | null | undefined;
  let taskDays: number | null | undefined;
  let force = false;
  let minIntervalMs = 0;
  let batchSize: number | undefined;
  const exclude: string[] = [];
  for (let i = 0; i < args.length; i += 1) {
    const flag = args[i]!;
    const value = () => {
      const next = args[i + 1];
      if (next === undefined) throw new Error(`${flag} needs a value`);
      i += 1;
      return next;
    };
    switch (flag) {
      case "--subagent-days":
        subagentDays = parseDays(flag, value());
        break;
      case "--task-days":
        taskDays = parseDays(flag, value());
        break;
      case "--min-interval-hours": {
        const hours = Number(value());
        if (!Number.isFinite(hours) || hours < 0) throw new Error(`${flag} expects hours >= 0`);
        minIntervalMs = hours * HOUR_MS;
        break;
      }
      case "--batch-size": {
        const size = Number(value());
        if (!Number.isInteger(size) || size < 1) throw new Error(`${flag} expects an integer >= 1`);
        batchSize = size;
        break;
      }
      case "--exclude":
        exclude.push(value());
        break;
      case "--force":
        force = true;
        break;
      default:
        throw new Error(`Unknown storage-maintenance retention argument: ${flag}`);
    }
  }
  // 两个天数都必须由调用方（GPUI 偏好的唯一所有者）显式给出，CLI 不保存也不猜默认值。
  if (subagentDays === undefined || taskDays === undefined)
    throw new Error("retention needs --subagent-days and --task-days");
  return {
    policy: { subagentDays, taskDays, excludeSessionIds: exclude },
    force,
    minIntervalMs,
    batchSize,
  };
}

export async function runStorageMaintenanceCommand(
  input: StorageMaintenanceCommandInput,
): Promise<number> {
  const emit = (value: unknown) => input.stdout.write(`${JSON.stringify(value)}\n`);
  const [subcommand, ...args] = input.argv;
  try {
    switch (subcommand) {
      case "stats":
        if (args.length) throw new Error("stats accepts no arguments");
        emit(await inspectStorage({ dbPath: input.dbPath }));
        return 0;
      case "compact":
        if (args.length) throw new Error("compact accepts no arguments");
        emit(await compactDatabase({ dbPath: input.dbPath, logger: input.logger }));
        return 0;
      case "retention": {
        const parsed = parseRetentionArguments(args);
        // 先经正常入口打开一次：迁移到当前 schema（session_purge 等表与守卫触发器必须存在）。
        (await openStartupSqliteSessionStore({ dbPath: input.dbPath })).close();
        const db = new DatabaseSync(input.dbPath, { timeout: RETENTION_BUSY_TIMEOUT_MS });
        try {
          db.exec("pragma foreign_keys = on");
          emit(
            await runRetention(
              {
                db,
                files: createNodeSessionDataFiles({
                  cliStorageRoot: input.cliStorageRoot,
                  // 保留期清理只删会话文件，从不删目录记忆。
                  memoryRoot: () => {
                    throw new Error("session-data.memory-unavailable");
                  },
                }),
                logger: input.logger,
              },
              {
                policy: parsed.policy,
                force: parsed.force,
                minIntervalMs: parsed.minIntervalMs,
                batchSize: parsed.batchSize,
                onProgress: emit,
              },
            ),
          );
        } finally {
          db.close();
        }
        return 0;
      }
      default:
        throw new Error("Usage: storage-maintenance <stats|retention|compact> [options]");
    }
  } catch (error) {
    input.stderr.write(`${error instanceof Error ? error.message : String(error)}\n`);
    return 1;
  }
}
