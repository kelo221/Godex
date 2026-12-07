// Antigravity 模型的 ModelExecutor：把会话回合交给 AntigravityAgentHost。
// agy 自己跑工具，所以只有带 agentSession 的回合调用可用；标题、压缩摘要等辅助调用明确失败，
// 不能悄悄变成一次 agy 回合。子 agent / 工作流子会话可以用：2026-12 更新的条款明确允许
// "calling it as a tool or subagent from another harness"；每个回合都是一次完整、未修改的
// agy 回合，不是给外部循环当裸模型代理（plan 开头与 §1 规则 5）。见 §4。

import {
  getCurrentModelInvocationContext,
  ModelErrorCode,
  ModelFailureReason,
  ModelProtocolError,
  type ModelEvent,
  type ModelResult,
} from "@zcode/contracts";
import type { ModelExecutionRequest, ModelExecutor } from "../model/model.js";
import { ANTIGRAVITY_DEFAULT_REASONING_LEVEL } from "@zcode/provider";
import type { AntigravityAgentHost } from "./antigravity-agent-host.js";

// 常量与 Provider 构造在 @zcode/provider 统一定义（CLI 与 services 两个 Registry 共用）。
export { ANTIGRAVITY_DEFAULT_REASONING_LEVEL, ANTIGRAVITY_PROVIDER_ID } from "@zcode/provider";

export function createAntigravityModelExecutor(
  host: AntigravityAgentHost,
  modelId: string,
): ModelExecutor {
  return {
    generateText(): Promise<ModelResult> {
      return Promise.reject(helperCallError());
    },
    streamText(request: ModelExecutionRequest): AsyncIterable<ModelEvent> {
      const session = getCurrentModelInvocationContext()?.agentSession;
      if (!session) return failing(helperCallError());
      const level = request.options.reasoningLevel;
      return host.streamTurn({
        session,
        modelId,
        ...(level && level !== ANTIGRAVITY_DEFAULT_REASONING_LEVEL ? { thoughtLevel: level } : {}),
        messages: request.messages,
        ...(request.abortSignal ? { abortSignal: request.abortSignal } : {}),
      });
    },
  };
}

function helperCallError(): ModelProtocolError {
  return new ModelProtocolError(
    ModelErrorCode.InvalidModelRequest,
    "Antigravity models run as agents and can only answer conversation turns. Pick another model for titles, summaries and helper requests.",
    { reason: ModelFailureReason.InvalidRequest, retryable: false, source: "runtime" },
  );
}

async function* failing(error: unknown): AsyncIterable<ModelEvent> {
  throw error;
}
