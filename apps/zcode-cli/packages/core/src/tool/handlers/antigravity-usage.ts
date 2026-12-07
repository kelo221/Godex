// ============================================================
// AntigravityUsage Tool Handler（GCode fork）
// ============================================================
// 读 agy 套餐配额（官方 `agy usage --json`，宿主缓存 60 秒），见
// docs/design/v2/tool/22-antigravity-usage.md。端口在场即注册；只读、免审批、延迟加载。

import {
  ANTIGRAVITY_USAGE_TOOL_NAME,
  AntigravityUsageInputJsonSchema,
  AntigravityUsageInputSchema,
  AntigravityUsageOutputJsonSchema,
  AntigravityUsageOutputSchema,
  formatAntigravityResetTime,
  type AntigravityUsageOutput,
  type ModelMessageContent,
} from "@zcode/contracts";
import type { ToolEntry, ToolHandler, ToolHandlerFailure } from "../types.js";

const USAGE_TIMEOUT_MS = 45_000;
const USAGE_MODEL_BYTES = 4_000;
const USAGE_ERROR_CODE = { UNAVAILABLE: 42 } as const;

const USAGE_DESCRIPTION =
  "Check the Antigravity (agy) plan quota: percent left and reset time of the 5-hour and weekly limits for each model group. Use it before delegating to an agent whose model is antigravity/*, or to find out when an exhausted group is usable again.";

const antigravityUsageHandler: ToolHandler = async (input, context) => {
  const parsed = AntigravityUsageInputSchema.parse(input ?? {});
  const port = context.antigravityUsagePort;
  if (port === undefined) {
    return {
      result: false,
      errorCode: USAGE_ERROR_CODE.UNAVAILABLE,
      message: "antigravity_unavailable: this session has no Antigravity runtime.",
    } satisfies ToolHandlerFailure;
  }
  return (await port.read({
    ...(parsed.refresh ? { refresh: true } : {}),
    ...(context.abortSignal ? { signal: context.abortSignal } : {}),
  })) satisfies AntigravityUsageOutput;
};

export function formatAntigravityUsageModelContent(
  output: unknown,
  nowMs: number = Date.now(),
): ModelMessageContent {
  const parsed = AntigravityUsageOutputSchema.safeParse(output);
  if (!parsed.success) return "AntigravityUsage returned an invalid result.";
  if (parsed.data.status === "unavailable") {
    return `Antigravity quota is not available: ${parsed.data.reason}`;
  }
  const { report } = parsed.data;
  const lines = [
    `Antigravity quota for account "${report.accountLabel}" (checked ${report.checkedAt.slice(0, 16).replace("T", " ")} UTC; within a group all models share each limit):`,
  ];
  for (const group of report.groups) {
    lines.push(`${group.name}${group.models.length > 0 ? ` (${group.models.join(", ")})` : ""}:`);
    for (const bucket of group.buckets) {
      const left = `${Math.floor(bucket.remainingFraction * 100)}% left`;
      const reset = bucket.resetsAt
        ? `, resets ${formatAntigravityResetTime(bucket.resetsAt, nowMs)}`
        : bucket.remainingFraction >= 1
          ? " (unused)"
          : "";
      const flag = bucket.remainingFraction <= 0 ? " — EXHAUSTED" : "";
      lines.push(`  ${bucket.name}: ${left}${reset}${flag}`);
    }
  }
  lines.push(
    "The Agent tool refuses agents on a group with an exhausted limit and notes limits under 10%. Do not switch the user's model or account on your own.",
  );
  return lines.join("\n");
}

export const antigravityUsageToolEntry: ToolEntry = {
  capability: "Read the Antigravity plan quota",
  metadata: {
    name: ANTIGRAVITY_USAGE_TOOL_NAME,
    description: USAGE_DESCRIPTION,
    readOnly: true,
    destructive: false,
    concurrentSafe: true,
    shouldDefer: true,
    timeoutMs: USAGE_TIMEOUT_MS,
    maxOutputBytes: USAGE_MODEL_BYTES,
    sideEffectScope: "session",
    riskLevel: "low",
    needsApproval: false,
  },
  handler: antigravityUsageHandler,
  inputSchema: AntigravityUsageInputJsonSchema,
  outputSchema: AntigravityUsageOutputJsonSchema,
  runtimeInputSchema: AntigravityUsageInputSchema,
  runtimeOutputSchema: AntigravityUsageOutputSchema,
  formatModelContent: (output) => formatAntigravityUsageModelContent(output),
  permission: {
    permission: "antigravity_usage",
    reason: "AntigravityUsage reads the plan quota through agy's own usage command",
    riskLevel: "low",
    sideEffectScope: "session",
    needsApproval: false,
    patternSources: ["toolName"],
    alwaysAllowPatternSources: ["toolName"],
    denyPriority: "beforeAsk",
  },
  resultBudget: {
    maxInlineBytes: USAGE_MODEL_BYTES,
    maxModelBytes: USAGE_MODEL_BYTES,
    strategy: "truncate",
    preview: { maxBytes: USAGE_MODEL_BYTES, direction: "head" },
  },
  timeout: {
    kind: "timed",
    defaultMs: USAGE_TIMEOUT_MS,
    maxMs: USAGE_TIMEOUT_MS,
    allowCallOverride: false,
  },
  cancellation: {
    supported: true,
    cleanup: "none",
    userVisibleMessage: "AntigravityUsage was cancelled",
  },
  trace: {
    required: true,
    propagateToAdapters: false,
    recordInput: "summary",
    recordOutput: "summary",
  },
};
