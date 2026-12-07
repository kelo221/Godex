// 外部 agent 模型（Antigravity agy）回合的会话上下文：会话 id、工作目录、只读判定、
// 授权入口。子 agent / 工作流子会话用同一份上下文（2026-12 起允许，§1 规则 5）。见 docs/plans/2026-11-16-antigravity-acp-accounts-plan.md §1 规则 5–7 与 §4。
// agy 在执行动作之前通过 ACP request_permission 询问；这里把询问交给与 GCode 工具相同的
// permissionBroker（子 agent 的 broker 已由 child-client-ports 路由到父会话），并发出同样的
// PermissionRequested / PermissionResolved 事件，所以桌面与手机看到的是同一张授权卡。

import {
  SessionEventType,
  type ModelAgentPermissionDecision,
  type ModelAgentPermissionRequest,
  type ModelAgentSessionContext,
  type PermissionBrokerRequest,
  type TraceContext,
} from "@zcode/contracts";
import type { AgentRuntimeInternal } from "../internal.js";
import { readRuntimeExecutionState } from "../execution-state.js";
import { resolveBuiltInToolAllowlist, resolveRuntimeDisallowedTools } from "./tool-allowlist.js";

/** 只读动作：只读会话里也放行。 */
const READ_ONLY_KINDS = new Set(["read", "search", "think", "fetch"]);
/** edit 模式（自动接受编辑）自动放行的文件动作。 */
const EDIT_KINDS = new Set(["edit", "move", "delete"]);

/** 能写文件的 GCode 工具（别名已由 resolveBuiltInToolAllowlist 归一）。 */
const FILE_WRITE_TOOLS = ["Write", "Edit", "ApplyPatch", "MultiEdit", "NotebookEdit"];

/**
 * 只读：计划模式，或工具白名单里没有写文件工具（§1 规则 7）。
 * agy 用自己的工具，不看 GCode 的白名单；只读评审类子 agent（tools 只有 Read/Grep…）
 * 若不在这里收紧，跑在 agy 上就能改文件、跑命令。
 */
export function isReadOnlyAgentRuntime(runtime: AgentRuntimeInternal): boolean {
  if (readRuntimeExecutionState(runtime).planEnabled) return true;
  const allowlist = resolveBuiltInToolAllowlist(runtime.config);
  if (!allowlist) return false;
  const disallowed = new Set(resolveRuntimeDisallowedTools(runtime.config) ?? []);
  return !FILE_WRITE_TOOLS.some((tool) => allowlist.includes(tool) && !disallowed.has(tool));
}

export function createAgentSessionContext(
  runtime: AgentRuntimeInternal,
  traceContext: TraceContext,
): ModelAgentSessionContext {
  // 只有子 agent 带 profile 提示词；主会话没有 subagentContext，不把 GCode 的 system prompt 送给 agy。
  const instructions = runtime.config.subagentContext?.profilePrompt?.trim();
  return {
    sessionId: runtime.sessionId,
    cwd: runtime.workingDirectory,
    readOnly: isReadOnlyAgentRuntime(runtime),
    ...(instructions ? { instructions } : {}),
    requestPermission: (request, signal) =>
      requestAgentPermission(runtime, traceContext, request, signal),
  };
}

async function requestAgentPermission(
  runtime: AgentRuntimeInternal,
  traceContext: TraceContext,
  request: ModelAgentPermissionRequest,
  signal: AbortSignal | undefined,
): Promise<ModelAgentPermissionDecision> {
  const { mode, planEnabled } = readRuntimeExecutionState(runtime);
  const kind = request.kind ?? "other";
  if (planEnabled) return READ_ONLY_KINDS.has(kind) ? "allow_once" : "reject";
  // 与 PermissionService 的模式语义一致：完全访问不询问，edit 自动接受文件编辑，auto 未实现即拒绝。
  if (mode === "yolo" || mode === "guarded") return "allow_once";
  if (mode === "auto") return "reject";
  if (READ_ONLY_KINDS.has(kind)) return "allow_once";
  if (mode === "edit" && EDIT_KINDS.has(kind)) return "allow_once";

  const requestId = crypto.randomUUID();
  const brokerRequest: PermissionBrokerRequest = {
    requestId,
    sessionId: runtime.sessionId,
    ...(traceContext.turnId ? { turnId: traceContext.turnId } : {}),
    traceId: traceContext.traceId,
    toolCallId: request.toolCallId as PermissionBrokerRequest["toolCallId"],
    toolName: request.toolName,
    input: request.input,
    mode,
    ruleId: "antigravity.agent_action",
    reason: `Antigravity wants to: ${request.title}`,
    riskLevel: kind === "execute" || kind === "delete" ? "high" : "medium",
    // agy 的"总是允许"由 agy 自己记住；GCode 不为外部动作写入项目规则。
    optionsPolicy: "no-always-allow",
    requestedAt: new Date(),
  };
  const response = runtime.permissionBroker.requestPermission(brokerRequest, {
    ...(signal ? { signal } : {}),
  });
  if (response.registered) await response.registered;
  await runtime.appendEvent(
    {
      id: crypto.randomUUID() as never,
      sessionId: runtime.sessionId,
      turnId: traceContext.turnId,
      type: SessionEventType.PermissionRequested,
      timestamp: new Date(),
      traceId: traceContext.traceId,
      sequenceNumber: 0,
      payload: {
        requestId,
        toolCallId: request.toolCallId,
        toolName: request.toolName,
        riskLevel: brokerRequest.riskLevel,
        reason: brokerRequest.reason,
        input: request.input,
        suggestedPermissionUpdates: [],
        optionsPolicy: "no-always-allow",
      },
    },
    traceContext,
  );
  const result = await response;
  await runtime.appendEvent(
    {
      id: crypto.randomUUID() as never,
      sessionId: runtime.sessionId,
      turnId: traceContext.turnId,
      type: SessionEventType.PermissionResolved,
      timestamp: new Date(),
      traceId: traceContext.traceId,
      sequenceNumber: 0,
      payload: {
        requestId,
        toolCallId: request.toolCallId,
        decision: result.decision,
        reason: result.reason,
      },
    },
    traceContext,
  );
  return result.decision === "allow" ? "allow_once" : "reject";
}
