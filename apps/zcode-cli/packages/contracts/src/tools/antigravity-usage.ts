// ============================================================
// AntigravityUsage Tool - 读 agy 套餐配额（GCode fork）
// ============================================================
//
// 注入了 AntigravityUsagePort 才注册；见 docs/design/v2/tool/22-antigravity-usage.md。

import { z } from "zod";
import { toToolJsonSchema } from "./json-schema.js";

export const ANTIGRAVITY_USAGE_TOOL_NAME = "AntigravityUsage";

export const AntigravityUsageInputSchema = z
  .object({
    refresh: z.boolean().optional(),
  })
  .strict();

export type AntigravityUsageInput = z.infer<typeof AntigravityUsageInputSchema>;

export const AntigravityUsageInputJsonSchema = toToolJsonSchema(AntigravityUsageInputSchema);

const BucketSchema = z
  .object({
    id: z.string(),
    name: z.string(),
    window: z.string(),
    remainingFraction: z.number(),
    resetsAt: z.string().optional(),
  })
  .strict();

export const AntigravityUsageOutputSchema = z.union([
  z
    .object({
      status: z.literal("ok"),
      report: z
        .object({
          accountLabel: z.string(),
          checkedAt: z.string(),
          groups: z.array(
            z
              .object({
                name: z.string(),
                models: z.array(z.string()),
                buckets: z.array(BucketSchema),
              })
              .strict(),
          ),
        })
        .strict(),
    })
    .strict(),
  z.object({ status: z.literal("unavailable"), reason: z.string() }).strict(),
]);

export type AntigravityUsageOutput = z.infer<typeof AntigravityUsageOutputSchema>;

export const AntigravityUsageOutputJsonSchema = toToolJsonSchema(AntigravityUsageOutputSchema);

/** "2026-12-08 07:59 UTC (in 2 d 14 h)"：工具结果与 Agent 守卫共用。 */
export function formatAntigravityResetTime(iso: string, nowMs: number): string {
  const at = Date.parse(iso);
  if (!Number.isFinite(at)) return iso;
  const stamp = `${new Date(at).toISOString().slice(0, 16).replace("T", " ")} UTC`;
  const minutes = Math.max(0, Math.round((at - nowMs) / 60_000));
  if (minutes === 0) return `${stamp} (now)`;
  const days = Math.floor(minutes / 1440);
  const hours = Math.floor((minutes % 1440) / 60);
  const mins = minutes % 60;
  const parts =
    days > 0
      ? [`${days} d`, `${hours} h`]
      : hours > 0
        ? [`${hours} h`, `${mins} min`]
        : [`${mins} min`];
  return `${stamp} (in ${parts.join(" ")})`;
}
