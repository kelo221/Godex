// ============================================================
// Antigravity Usage Port - agy 套餐配额（GCode fork）
// ============================================================
//
// 数据只来自官方 `agy usage --json`（见 docs/design/v2/tool/22-antigravity-usage.md）。
// core 只通过这个端口读配额，不启动 agy；端口在场即注册 AntigravityUsage 工具。

export interface AntigravityUsageBucket {
  id: string;
  name: string;
  /** "5h" | "weekly"（agy 的取值，未知值原样保留）。 */
  window: string;
  /** 0..1 */
  remainingFraction: number;
  /** ISO 时间；agy 用 1970 表示从未用过，这里省略。 */
  resetsAt?: string;
}

export interface AntigravityUsageGroup {
  name: string;
  /** 组内模型的显示名（来自 agy 的组说明）。 */
  models: string[];
  buckets: AntigravityUsageBucket[];
}

export interface AntigravityUsageReport {
  accountLabel: string;
  /** ISO 时间：这份数据从 agy 读到的时刻。 */
  checkedAt: string;
  groups: AntigravityUsageGroup[];
}

export type AntigravityUsageReadResult =
  | { status: "ok"; report: AntigravityUsageReport }
  | { status: "unavailable"; reason: string };

export type AntigravityQuotaCheck =
  | { status: "ok" | "unknown" }
  | {
      status: "low" | "exhausted";
      group: string;
      bucket: string;
      remainingFraction: number;
      resetsAt?: string;
      /** 给模型看的一句话（已含重置时间）。 */
      message: string;
    };

export interface AntigravityUsagePort {
  read(options?: { refresh?: boolean; signal?: AbortSignal }): Promise<AntigravityUsageReadResult>;
  /** 非 Antigravity 模型或读不到配额时返回 unknown；从不抛错。 */
  check(
    selection: { providerId: string; modelId: string },
    options?: { signal?: AbortSignal },
  ): Promise<AntigravityQuotaCheck>;
}
