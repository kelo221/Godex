// 外部 ACP agent（agy）回合的纯转换：GCode 消息 → ACP prompt，ACP session/update → ModelEvent。
// 设计见 docs/plans/2026-11-16-antigravity-acp-accounts-plan.md §4（executor 方案）：
// agy 自己保存上下文、自己跑工具；它的工具调用以 provider-executed tool call + provider_tool_result
// 进入 GCode，core 只展示和持久化，不执行。

import type { ContentBlock, ToolCallContent } from "@agentclientprotocol/sdk";
import {
  modelMessageContentToText,
  type ModelEvent,
  type ModelInputMessage,
} from "@zcode/contracts";
import type { AcpSessionUpdate } from "./acp-agent-connection.js";

/** 交接正文上限：新 agy 会话只需要近期对话，过长的历史从前面截掉。 */
export const AGENT_HANDOFF_MAX_CHARS = 60_000;
/** 单个工具结果展示上限。 */
export const AGENT_TOOL_OUTPUT_MAX_CHARS = 20_000;

const SYSTEM_REMINDER = /<system-reminder>[\s\S]*?<\/system-reminder>/g;

/** 用户消息里给 GCode 模型的提醒（工具列表、todo 等）对 agy 无意义，去掉后只留用户正文。 */
export function stripRuntimeReminders(text: string): string {
  return text.replace(SYSTEM_REMINDER, "").trim();
}

/** 规范化后比较 assistant 文本，判断 GCode 历史是否接着我们上一次的回复。 */
export function normalizeReply(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

export interface AgentPromptInput {
  readonly messages: readonly ModelInputMessage[];
  /** 这个 agy 会话上一次回合产出的回复文本；undefined = 新 agy 会话。 */
  readonly previousReply: string | undefined;
  readonly supportsImages: boolean;
  /** 只读会话（计划模式、只读子 agent）：回合开头告诉 agy 哪些动作会被拒绝。 */
  readonly readOnly?: boolean;
  /** 子 agent 的 profile 提示词；只在新 agy 会话的第一段放入，沿用会话时 agy 已经有了。 */
  readonly instructions?: string;
}

/**
 * 2026-12-06：只读评审子 agent 的 `rg` 被 GCode 拒绝后，agy 取消了同批动作并空回复结束回合。
 * 事先说明只读规则，让 agy 只用读 / 搜索工具，不去试 shell 命令。
 */
export const AGENT_READ_ONLY_NOTE =
  "GCode runs this session read-only: it denies shell commands, file edits and every other " +
  "action that is not a read, search or fetch. Use your file read and search tools only, do not " +
  "try shell commands, and always finish with a written answer.";

export interface AgentPrompt {
  readonly blocks: ContentBlock[];
  /** true = GCode 历史正接着这个 agy 会话上次的回复，可以沿用会话；否则开新会话。 */
  readonly reuseSession: boolean;
}

/**
 * 只发最后一段回复之后的用户输入。历史接得上（最后一段回复的正文就是 agy 上次的回复）时沿用
 * agy 会话；否则（首次、rewind、换账号、换过模型）开新会话，有更早的对话时在前面加交接记录。
 */
export function buildAgentPrompt(input: AgentPromptInput): AgentPrompt {
  // system 消息里是 GCode 自己的提示词（工具列表等），不能发给 agy；子 agent 的 profile 提示词
  // 改由 input.instructions 显式传入，所以这里仍然整体过滤 system 消息。
  const messages = input.messages.filter((message) => message.role !== "system");
  const lastAssistant = messages.findLastIndex((message) => message.role === "assistant");
  const trailing = messages.slice(lastAssistant + 1).filter((message) => message.role === "user");
  const blocks = trailing.flatMap((message) => userBlocks(message, input.supportsImages));
  if (input.readOnly && blocks.length > 0) {
    blocks.unshift({ type: "text", text: AGENT_READ_ONLY_NOTE });
  }
  const reuseSession =
    input.previousReply !== undefined &&
    lastAssistant >= 0 &&
    normalizeReply(lastReplyText(messages, lastAssistant)) === normalizeReply(input.previousReply);
  const earlier = messages.slice(0, lastAssistant + 1);
  // 新 agy 会话才需要 profile 提示词，放在最前面（交接记录与只读说明之前）。
  const instructions = reuseSession ? undefined : agentInstructionsText(input.instructions);
  const head: ContentBlock[] = instructions ? [{ type: "text", text: instructions }] : [];
  if (reuseSession || earlier.length === 0) {
    return { blocks: nonEmpty([...head, ...blocks]), reuseSession };
  }
  return {
    blocks: nonEmpty([...head, { type: "text", text: handoffText(earlier) }, ...blocks]),
    reuseSession,
  };
}

/** 空白提示词视为没有；否则包成带说明的文本块，让 agy 知道这是它作为子 agent 的角色设定。 */
function agentInstructionsText(instructions: string | undefined): string | undefined {
  const text = instructions?.trim();
  if (!text) return undefined;
  return `GCode runs you as a subagent with these instructions:\n\n<agent_instructions>\n${text}\n</agent_instructions>`;
}

/**
 * 一次 agy 回合在 GCode 历史里可能被拆成多条 assistant（夹着 provider 工具结果），
 * 所以把最后一条 assistant 往前、直到上一条用户消息为止的正文拼起来比较。
 */
function lastReplyText(messages: readonly ModelInputMessage[], lastAssistant: number): string {
  const parts: string[] = [];
  for (let index = lastAssistant; index >= 0; index -= 1) {
    const message = messages[index]!;
    if (message.role === "user") break;
    if (message.role === "assistant") parts.unshift(assistantText(message));
  }
  return parts.join("");
}

function userBlocks(message: ModelInputMessage, supportsImages: boolean): ContentBlock[] {
  if (typeof message.content === "string") {
    const text = stripRuntimeReminders(message.content);
    return text ? [{ type: "text", text }] : [];
  }
  const blocks: ContentBlock[] = [];
  for (const block of message.content) {
    if (block.type === "text") {
      const text = stripRuntimeReminders(block.text);
      if (text) blocks.push({ type: "text", text });
    } else if (block.type === "image" && supportsImages) {
      const data = /^data:[^;]+;base64,(.*)$/s.exec(block.dataUrl)?.[1];
      if (data) blocks.push({ type: "image", mimeType: block.mediaType, data });
    } else if (block.type === "file" && block.text) {
      blocks.push({ type: "text", text: `File ${block.name ?? block.uri ?? ""}:\n${block.text}` });
    } else if (block.type === "resource_link") {
      blocks.push({ type: "resource_link", uri: block.uri, name: block.name ?? block.uri });
    }
  }
  return blocks;
}

function nonEmpty(blocks: ContentBlock[]): ContentBlock[] {
  return blocks.length > 0 ? blocks : [{ type: "text", text: "Continue." }];
}

function assistantText(message: ModelInputMessage): string {
  if (typeof message.content === "string") return message.content;
  return message.content
    .filter((block) => block.type === "text")
    .map((block) => block.text)
    .join("");
}

function handoffText(earlier: readonly ModelInputMessage[]): string {
  const lines: string[] = [];
  for (const message of earlier) {
    if (message.role === "user") {
      const text = stripRuntimeReminders(modelMessageContentToText(message.content));
      if (text) lines.push(`User: ${text}`);
    } else if (message.role === "assistant") {
      const text = assistantText(message).trim();
      if (text) lines.push(`Assistant: ${text}`);
    }
  }
  let transcript = lines.join("\n\n");
  if (transcript.length > AGENT_HANDOFF_MAX_CHARS) {
    transcript = `[earlier messages omitted]\n\n${transcript.slice(-AGENT_HANDOFF_MAX_CHARS)}`;
  }
  return [
    "This conversation started earlier in GCode (possibly with another model or session).",
    "Here is the transcript so far, for context only:",
    "<transcript>",
    transcript,
    "</transcript>",
    "The user's new message follows.",
  ].join("\n");
}

// ── session/update → ModelEvent ──────────────────────────────

interface ToolState {
  id: string;
  name: string;
  title: string;
  kind?: string;
  input: Record<string, unknown>;
  content: ToolCallContent[];
  rawOutput?: unknown;
  done: boolean;
}

/**
 * 一个回合内的有状态映射。文本 / 思考块按到达顺序开合；agy 的工具调用 id 只在它自己的会话里唯一，
 * 所以加回合前缀后才进入 GCode 历史。
 */
export class AgentTurnMapper {
  private open?: { kind: "text" | "reasoning"; id: string };
  private blockCounter = 0;
  private readonly tools = new Map<string, ToolState>();
  private reply = "";
  private readonly denied: string[] = [];

  constructor(private readonly idPrefix: string) {}

  /** 本回合 agy 回复的正文（用于下次判断历史是否接得上）。 */
  get replyText(): string {
    return this.reply;
  }

  /** 本回合被 GCode 拒绝的动作标题（空回复报错时说明原因）。 */
  get deniedActions(): readonly string[] {
    return this.denied;
  }

  noteDenied(title: string): void {
    this.denied.push(title);
  }

  /** GCode 侧 tool call id。 */
  toolCallId(acpToolCallId: string): string {
    return `${this.idPrefix}_${acpToolCallId}`;
  }

  toolFor(acpToolCallId: string): { id: string; name: string; title: string; input: unknown } {
    const state = this.tools.get(acpToolCallId);
    return state
      ? { id: state.id, name: state.name, title: state.title, input: state.input }
      : {
          id: this.toolCallId(acpToolCallId),
          name: "antigravity_tool",
          title: acpToolCallId,
          input: {},
        };
  }

  map(update: AcpSessionUpdate): ModelEvent[] {
    switch (update.sessionUpdate) {
      case "agent_message_chunk": {
        const text = update.content.type === "text" ? update.content.text : "";
        if (!text) return [];
        this.reply += text;
        return [...this.openBlock("text"), { type: "text_delta", id: this.open!.id, text }];
      }
      case "agent_thought_chunk": {
        const text = update.content.type === "text" ? update.content.text : "";
        if (!text) return [];
        return [
          ...this.openBlock("reasoning"),
          { type: "reasoning_delta", id: this.open!.id, text },
        ];
      }
      case "tool_call": {
        const state: ToolState = {
          id: this.toolCallId(update.toolCallId),
          name: toolName(update.kind),
          title: update.title,
          ...(update.kind ? { kind: update.kind } : {}),
          input: toolInput(update.title, update.rawInput, update.locations),
          content: update.content ?? [],
          rawOutput: update.rawOutput,
          done: false,
        };
        this.tools.set(update.toolCallId, state);
        const events: ModelEvent[] = [
          ...this.closeBlock(),
          { type: "tool_input_start", id: state.id, toolName: state.name, providerExecuted: true },
          { type: "tool_input_end", id: state.id },
          {
            type: "tool_call",
            toolCall: {
              id: state.id,
              name: state.name,
              input: state.input,
              providerExecuted: true,
            },
          },
        ];
        return [...events, ...this.settle(state, update.status)];
      }
      case "tool_call_update": {
        const state = this.tools.get(update.toolCallId);
        if (!state) return [];
        if (update.title) state.title = update.title;
        if (update.content) state.content = update.content;
        if (update.rawOutput !== undefined) state.rawOutput = update.rawOutput;
        return this.settle(state, update.status ?? undefined);
      }
      default:
        return [];
    }
  }

  /** 回合结束：关闭打开的块；没有结果的工具补一个失败结果，历史里不留悬空调用。 */
  finish(): ModelEvent[] {
    const events = this.closeBlock();
    for (const state of this.tools.values()) {
      if (state.done) continue;
      state.done = true;
      events.push({
        type: "provider_tool_result",
        toolCallId: state.id,
        toolName: state.name,
        output: "Antigravity did not report a result for this action.",
        isError: true,
      });
    }
    return events;
  }

  private settle(state: ToolState, status: string | null | undefined): ModelEvent[] {
    if (state.done || (status !== "completed" && status !== "failed")) return [];
    state.done = true;
    return [
      {
        type: "provider_tool_result",
        toolCallId: state.id,
        toolName: state.name,
        output: toolOutput(state),
        isError: status === "failed",
      },
    ];
  }

  private openBlock(kind: "text" | "reasoning"): ModelEvent[] {
    if (this.open?.kind === kind) return [];
    const events = this.closeBlock();
    this.blockCounter += 1;
    const id = `${this.idPrefix}_${kind}_${this.blockCounter}`;
    this.open = { kind, id };
    events.push(kind === "text" ? { type: "text_start", id } : { type: "reasoning_start", id });
    return events;
  }

  private closeBlock(): ModelEvent[] {
    const open = this.open;
    if (!open) return [];
    this.open = undefined;
    return [
      open.kind === "text"
        ? { type: "text_end", id: open.id }
        : { type: "reasoning_end", id: open.id },
    ];
  }
}

/** 工具名按 ACP kind 固定：卡片按名字分组，不能随标题变化。 */
export function toolName(kind: string | undefined): string {
  return `antigravity_${kind && /^[a-z_]+$/.test(kind) ? kind : "other"}`;
}

function toolInput(
  title: string,
  rawInput: unknown,
  locations: readonly { path: string; line?: number | null }[] | undefined,
): Record<string, unknown> {
  const input: Record<string, unknown> = { title };
  if (rawInput && typeof rawInput === "object" && !Array.isArray(rawInput)) {
    Object.assign(input, rawInput);
  } else if (rawInput !== undefined) {
    input.input = rawInput;
  }
  if (locations && locations.length > 0) {
    input.locations = locations.map((location) =>
      location.line ? `${location.path}:${location.line}` : location.path,
    );
  }
  return input;
}

function toolOutput(state: ToolState): string {
  const parts: string[] = [];
  for (const item of state.content) {
    if (item.type === "content") {
      if (item.content.type === "text") parts.push(item.content.text);
      else if (item.content.type === "resource_link") parts.push(item.content.uri);
    } else if (item.type === "diff") {
      parts.push(item.oldText == null ? `Created ${item.path}` : `Edited ${item.path}`);
    } else if (item.type === "terminal") {
      parts.push(`Terminal ${item.terminalId}`);
    }
  }
  if (parts.length === 0 && state.rawOutput !== undefined) {
    parts.push(
      typeof state.rawOutput === "string" ? state.rawOutput : JSON.stringify(state.rawOutput),
    );
  }
  const text = parts.join("\n").trim() || state.title;
  return text.length > AGENT_TOOL_OUTPUT_MAX_CHARS
    ? `${text.slice(0, AGENT_TOOL_OUTPUT_MAX_CHARS)}\n[truncated]`
    : text;
}
