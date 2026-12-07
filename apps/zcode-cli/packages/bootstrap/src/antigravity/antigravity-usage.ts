// Antigravity 配额：只通过官方 `agy usage --json` 读取（不碰 agy 的 token），内存缓存 60 秒。
// 设计见 apps/zcode-cli/docs/design/v2/tool/22-antigravity-usage.md。
//
//   AntigravityUsage 工具 / Agent launch 守卫 → read() → 缓存（同账号、未过期）
//                                                     └→ 当前账号 launch env → agy usage --json → 解析

import { execFile } from "node:child_process";
import { ANTIGRAVITY_PROVIDER_ID, type AntigravityAccountLaunch } from "@zcode/adapters/acp";
import {
  formatAntigravityResetTime,
  type AntigravityQuotaCheck,
  type AntigravityUsageBucket,
  type AntigravityUsageGroup,
  type AntigravityUsagePort,
  type AntigravityUsageReadResult,
} from "@zcode/contracts";

const DEFAULT_TTL_MS = 60_000;
const USAGE_TIMEOUT_MS = 30_000;
/** 低于这个比例时 Agent 结果附提示（规则见设计文档）。 */
export const ANTIGRAVITY_LOW_QUOTA_FRACTION = 0.1;
const GROUP_MODELS_PREFIX = "Models within this group:";

export interface AntigravityUsageReaderOptions {
  resolveAccount(): Promise<AntigravityAccountLaunch>;
  /** catalog 里的显示名（agy 的组说明按显示名列模型）。 */
  resolveModelName(modelId: string): Promise<string | undefined>;
  /** 测试注入：执行 agy，返回 stdout。 */
  run?: (command: string, args: string[], env: NodeJS.ProcessEnv) => Promise<string>;
  now?: () => number;
  ttlMs?: number;
  logger?: { warn(message: string, context?: Record<string, unknown>): void };
}

interface CacheEntry {
  at: number;
  accountId: string | undefined;
  result: AntigravityUsageReadResult;
}

export class AntigravityUsageReader implements AntigravityUsagePort {
  private cache?: CacheEntry;
  private inflight?: Promise<CacheEntry>;

  constructor(private readonly options: AntigravityUsageReaderOptions) {}

  async read(options: { refresh?: boolean; signal?: AbortSignal } = {}) {
    options.signal?.throwIfAborted();
    const now = this.now();
    let account: AntigravityAccountLaunch;
    try {
      account = await this.options.resolveAccount();
    } catch (error) {
      return { status: "unavailable", reason: errorText(error) } as const;
    }
    const cached = this.cache;
    if (
      !options.refresh &&
      cached &&
      cached.accountId === account.accountId &&
      now - cached.at < (this.options.ttlMs ?? DEFAULT_TTL_MS)
    ) {
      return cached.result;
    }
    // 并发调用共用一次 agy 启动（Agent 并行派发时常见）；共享的这次不跟任何一个调用方的 abort，
    // 只受 30 秒超时约束，免得一个调用方取消就让其它调用方拿到失败结果。
    this.inflight ??= this.fetch(account).finally(() => {
      this.inflight = undefined;
    });
    const entry = await this.inflight;
    this.cache = entry;
    return entry.result;
  }

  async check(
    selection: { providerId: string; modelId: string },
    options: { signal?: AbortSignal } = {},
  ): Promise<AntigravityQuotaCheck> {
    if (selection.providerId !== ANTIGRAVITY_PROVIDER_ID) return { status: "unknown" };
    try {
      if (options.signal?.aborted) return { status: "unknown" };
      const result = await this.read();
      if (result.status !== "ok") return { status: "unknown" };
      const name = await this.options.resolveModelName(selection.modelId);
      const group = findGroup(result.report.groups, selection.modelId, name);
      return group ? decideQuota(group, this.now()) : { status: "unknown" };
    } catch (error) {
      // 读不到配额从不拦截调用。
      this.options.logger?.warn("Antigravity quota check failed", {
        event: "antigravity.usage_check_failed",
        error: errorText(error),
      });
      return { status: "unknown" };
    }
  }

  private async fetch(account: AntigravityAccountLaunch): Promise<CacheEntry> {
    const at = this.now();
    const entry = (result: AntigravityUsageReadResult): CacheEntry => ({
      at,
      accountId: account.accountId,
      result,
    });
    if (account.usesGoogleLogin === false) {
      // 密钥类账号：agy usage 会回落到共享 Google 登录，报的是别的账号，所以不读。
      return entry({
        status: "unavailable",
        reason: `Quota is only available for Google-login accounts; "${account.label}" uses a key.`,
      });
    }
    try {
      const launch = await account.launch(false);
      const stdout = await (this.options.run ?? runAgy)(
        launch.command,
        ["usage", "--json"],
        launch.env ?? process.env,
      );
      const parsed = parseAgyUsage(stdout);
      if ("error" in parsed) return entry({ status: "unavailable", reason: parsed.error });
      return entry({
        status: "ok",
        report: {
          accountLabel: account.label,
          checkedAt: new Date(at).toISOString(),
          groups: parsed.groups,
        },
      });
    } catch (error) {
      this.options.logger?.warn("agy usage failed", {
        event: "antigravity.usage_failed",
        error: errorText(error),
      });
      return entry({ status: "unavailable", reason: `agy usage failed: ${errorText(error)}` });
    }
  }

  private now(): number {
    return (this.options.now ?? Date.now)();
  }
}

/** 解析 `agy usage --json` 的 stdout。 */
export function parseAgyUsage(
  stdout: string,
): { groups: AntigravityUsageGroup[] } | { error: string } {
  let json: unknown;
  try {
    json = JSON.parse(stdout.trim());
  } catch {
    // agy 偶尔在 JSON 前打印提示行；取最后一个以 { 开头的行。
    const line = stdout
      .split(/\r?\n/u)
      .reverse()
      .find((item) => item.trimStart().startsWith("{"));
    try {
      json = line ? JSON.parse(line) : undefined;
    } catch {
      json = undefined;
    }
  }
  const root = asRecord(json);
  if (!root) return { error: "agy usage printed no JSON." };
  if (root.status !== "SUCCESS") {
    const message = typeof root.error === "string" && root.error ? root.error : String(root.status);
    return { error: `agy usage: ${message}` };
  }
  const groups = asRecord(asRecord(root.command)?.data)?.groups;
  if (!Array.isArray(groups)) return { error: "agy usage returned no quota groups." };
  return {
    groups: groups.flatMap((raw) => {
      const group = asRecord(raw);
      if (!group || typeof group.name !== "string") return [];
      const description = typeof group.description === "string" ? group.description : "";
      const at = description.indexOf(GROUP_MODELS_PREFIX);
      const models =
        at < 0
          ? []
          : description
              .slice(at + GROUP_MODELS_PREFIX.length)
              .split(",")
              .map((item) => item.trim())
              .filter(Boolean);
      const buckets = (Array.isArray(group.buckets) ? group.buckets : []).flatMap(
        (item): AntigravityUsageBucket[] => {
          const bucket = asRecord(item);
          if (!bucket || typeof bucket.remaining_fraction !== "number") return [];
          const reset = typeof bucket.reset_time === "string" ? Date.parse(bucket.reset_time) : NaN;
          return [
            {
              id: typeof bucket.id === "string" ? bucket.id : "",
              name: typeof bucket.name === "string" ? bucket.name : "",
              window: typeof bucket.window === "string" ? bucket.window : "",
              remainingFraction: Math.max(0, Math.min(1, bucket.remaining_fraction)),
              // 1970 = 从未用过，没有重置时间。
              ...(Number.isFinite(reset) && reset > Date.UTC(2000, 0, 1)
                ? { resetsAt: new Date(reset).toISOString() }
                : {}),
            },
          ];
        },
      );
      return [{ name: group.name, models, buckets }];
    }),
  };
}

/** 模型所在的组：先按 catalog 显示名，再按 id 与显示名的归一化形式（gemini-4-neon ↔ Gemini 4 Neon）。 */
export function findGroup(
  groups: readonly AntigravityUsageGroup[],
  modelId: string,
  displayName: string | undefined,
): AntigravityUsageGroup | undefined {
  const wanted = new Set([slug(modelId), ...(displayName ? [slug(displayName)] : [])]);
  return groups.find((group) => group.models.some((model) => wanted.has(slug(model))));
}

export function decideQuota(group: AntigravityUsageGroup, nowMs: number): AntigravityQuotaCheck {
  const empty = group.buckets.filter((bucket) => bucket.remainingFraction <= 0);
  if (empty.length > 0) {
    // 多个桶都空时，最晚的重置时间才是真正能再用的时刻。
    const bucket = empty.reduce((latest, item) =>
      (item.resetsAt ?? "") > (latest.resetsAt ?? "") ? item : latest,
    );
    return {
      status: "exhausted",
      group: group.name,
      bucket: bucket.name,
      remainingFraction: 0,
      ...(bucket.resetsAt ? { resetsAt: bucket.resetsAt } : {}),
      message: `Antigravity quota used up: ${group.name} ${bucket.name.toLowerCase()} is at 0%${resetClause(bucket, nowMs)}. Every model in this group is blocked until then. Pick an agent on another model or wait; do not retry earlier.`,
    };
  }
  const lowest = group.buckets.reduce<AntigravityUsageBucket | undefined>(
    (min, item) => (!min || item.remainingFraction < min.remainingFraction ? item : min),
    undefined,
  );
  if (lowest && lowest.remainingFraction < ANTIGRAVITY_LOW_QUOTA_FRACTION) {
    return {
      status: "low",
      group: group.name,
      bucket: lowest.name,
      remainingFraction: lowest.remainingFraction,
      ...(lowest.resetsAt ? { resetsAt: lowest.resetsAt } : {}),
      message: `Antigravity quota low: ${group.name} ${lowest.name.toLowerCase()} has ${percent(lowest.remainingFraction)} left${resetClause(lowest, nowMs)}. Keep further requests to these models short.`,
    };
  }
  return { status: "ok" };
}

function resetClause(bucket: AntigravityUsageBucket, nowMs: number): string {
  return bucket.resetsAt ? `, resets ${formatAntigravityResetTime(bucket.resetsAt, nowMs)}` : "";
}

function percent(fraction: number): string {
  return `${Math.floor(fraction * 100)}%`;
}

function slug(value: string): string {
  return value
    .toLowerCase()
    .replace(/[^a-z0-9]+/gu, "-")
    .replace(/^-|-$/gu, "");
}

function asRecord(value: unknown): Record<string, unknown> | undefined {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined;
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function runAgy(command: string, args: string[], env: NodeJS.ProcessEnv): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile(
      command,
      args,
      {
        env,
        timeout: USAGE_TIMEOUT_MS,
        windowsHide: true,
        maxBuffer: 1024 * 1024,
      },
      (error, stdout, stderr) => {
        // agy 出错时也可能在 stdout 打出 JSON（status 非 SUCCESS），交给解析器报原因。
        if (stdout.trim()) resolve(stdout);
        else reject(error ?? new Error(stderr.trim() || "no output"));
      },
    );
  });
}
