// Antigravity（agy acp）回合的唯一执行者：每个账号一个常驻 agy 进程、GCode 会话 ↔ agy 会话绑定、
// 空闲回收。设计见 docs/plans/2026-11-16-antigravity-acp-accounts-plan.md §2–§4。
// 合规：只用用户选定的账号（resolveAccount），不按额度换号；登录凭据只由 agy 自己读取。

import { randomBytes } from "node:crypto";
import { mkdir, readFile, rename, writeFile } from "node:fs/promises";
import { dirname } from "node:path";
import type {
  PermissionOptionKind,
  RequestPermissionRequest,
  RequestPermissionResponse,
  SessionConfigOption,
} from "@agentclientprotocol/sdk";
import {
  ModelErrorCode,
  ModelFailureReason,
  ModelProtocolError,
  type ModelAgentPermissionDecision,
  type ModelAgentSessionContext,
  type ModelEvent,
  type ModelInputMessage,
} from "@zcode/contracts";
import {
  AcpAgentConnection,
  AcpAgentExitedError,
  rejectPermission,
  type AcpAgentConnectionOptions,
  type AcpAgentLogger,
} from "./acp-agent-connection.js";
import type { AntigravityModelCatalog } from "@zcode/provider";
import { AgentTurnMapper, buildAgentPrompt } from "./agent-turn.js";

/** 空闲多久回收 agy 进程（用户规则：子进程不用就不常驻）。 */
export const ANTIGRAVITY_IDLE_RELEASE_MS = 5 * 60_000;

/** ACP 只读类动作：只读会话（计划模式）放行这些，其余一律拒绝。 */
const READ_ONLY_KINDS = new Set(["read", "search", "think", "fetch"]);

export interface AntigravityAccountLaunch {
  readonly accountId: string;
  readonly label: string;
  /** 启动 agy 的命令、参数、环境；sandbox 由 host 决定。 */
  launch(sandbox: boolean): Promise<Pick<AcpAgentConnectionOptions, "command" | "args" | "env">>;
  /** agy 进程的 cwd（账号 profile 目录）。 */
  readonly profileDir: string;
  /** Google 登录类账号；只有这类账号能用 `agy usage` 读到自己的配额。 */
  readonly usesGoogleLogin?: boolean;
}

export type { AntigravityModelCatalog } from "@zcode/provider";

export interface AntigravityAgentHostOptions {
  /** 当前使用的账号；没有可用账号时抛出给用户看的错误。 */
  resolveAccount(): Promise<AntigravityAccountLaunch>;
  /** 绑定表 JSON 文件（GCode 会话 → agy 会话），后端重启后用 session/load 续上。 */
  readonly bindingsFile: string;
  readonly clientInfo: { name: string; version: string };
  readonly idleReleaseMs?: number;
  readonly logger?: AcpAgentLogger;
  /** 每次 session/new 都会带回模型列表；变化时通知 registry 刷新。 */
  onCatalog?(catalog: AntigravityModelCatalog): void;
  /** 测试注入。 */
  readonly connect?: (options: AcpAgentConnectionOptions) => Promise<AcpAgentConnection>;
}

export interface AntigravityTurnInput {
  readonly session: ModelAgentSessionContext;
  readonly modelId: string;
  readonly thoughtLevel?: string;
  readonly messages: readonly ModelInputMessage[];
  readonly abortSignal?: AbortSignal;
}

interface Binding {
  accountId: string;
  agySessionId: string;
  lastReply: string;
}

interface AgentProcess {
  readonly key: string;
  readonly accountId: string;
  readonly connection: Promise<AcpAgentConnection>;
  /** 本进程里已 new / load 过的 agy 会话，以及它们当前的配置值。 */
  readonly sessions: Map<string, Map<string, string>>;
  active: number;
  idleTimer?: ReturnType<typeof setTimeout>;
}

export class AntigravityAgentHost {
  private readonly processes = new Map<string, AgentProcess>();
  private bindings?: Map<string, Binding>;
  private bindingsWrite: Promise<void> = Promise.resolve();
  private catalog?: AntigravityModelCatalog;
  /** 同一 GCode 会话的回合串行，绑定只有一个写入者。 */
  private readonly sessionLocks = new Map<string, Promise<unknown>>();

  constructor(private readonly options: AntigravityAgentHostOptions) {}

  get lastCatalog(): AntigravityModelCatalog | undefined {
    return this.catalog;
  }

  streamTurn(input: AntigravityTurnInput): AsyncIterable<ModelEvent> {
    const queue = new EventQueue();
    const run = this.withSessionLock(input.session.sessionId, () => this.runTurn(input, queue));
    void run.then(
      () => queue.close(),
      (error: unknown) => queue.fail(error),
    );
    return queue;
  }

  /**
   * 读当前账号的模型列表：在账号 profile 里开一个 agy 会话（session/new 带回 model / thought_level
   * 选项）。只在还没有列表或换了账号时调用；进程照常空闲回收。
   */
  async refreshCatalog(): Promise<AntigravityModelCatalog | undefined> {
    const account = await this.options.resolveAccount();
    const process = this.acquire(account, false);
    try {
      const connection = await process.connection;
      await this.create(process, connection, account, account.profileDir);
      return this.catalog;
    } finally {
      this.release(process);
    }
  }

  async dispose(): Promise<void> {
    const processes = [...this.processes.values()];
    this.processes.clear();
    await Promise.all(processes.map((process) => this.closeProcess(process, "disposed")));
    await this.bindingsWrite;
  }

  // ── 回合 ────────────────────────────────────────────

  private async runTurn(input: AntigravityTurnInput, queue: EventQueue): Promise<void> {
    const account = await this.options.resolveAccount();
    const bindings = await this.loadBindings();
    const sessionKey = input.session.sessionId;
    const existing = bindings.get(sessionKey);
    const bound = existing?.accountId === account.accountId ? existing : undefined;
    const process = this.acquire(account, input.session.readOnly);
    try {
      const connection = await process.connection;
      const supportsImages = connection.initialize.agentCapabilities?.promptCapabilities?.image;
      let prompt = buildAgentPrompt({
        messages: input.messages,
        previousReply: bound?.lastReply,
        supportsImages: supportsImages === true,
        readOnly: input.session.readOnly,
        instructions: input.session.instructions,
      });
      let agySessionId =
        prompt.reuseSession && bound
          ? await this.reopen(process, connection, bound.agySessionId, input.session.cwd)
          : undefined;
      if (!agySessionId) {
        // 续不上（首次、换账号、rewind、load 失败）：新会话，带交接记录。
        prompt = buildAgentPrompt({
          messages: input.messages,
          previousReply: undefined,
          supportsImages: supportsImages === true,
          readOnly: input.session.readOnly,
          instructions: input.session.instructions,
        });
        agySessionId = await this.create(process, connection, account, input.session.cwd);
      }
      await this.configure(process, connection, agySessionId, input);
      queue.push({ type: "start" });
      const mapper = new AgentTurnMapper(`agy_${randomBytes(4).toString("hex")}`);
      const detach = connection.attachSession(agySessionId, {
        onUpdate: (update) => queue.push(...mapper.map(update)),
        onPermission: (request) => this.permission(request, mapper, input),
      });
      let stopReason: string;
      try {
        ({ stopReason } = await connection.prompt(agySessionId, prompt.blocks, input.abortSignal));
      } finally {
        detach();
      }
      queue.push(...mapper.finish());
      bindings.set(sessionKey, {
        accountId: account.accountId,
        agySessionId,
        lastReply: mapper.replyText,
      });
      await this.saveBindings();
      if (stopReason === "cancelled" || input.abortSignal?.aborted) throw cancelledError();
      // 2026-12-06：agy 在 GCode 拒绝一个动作后可能不写回复就结束回合（stopReason 仍是 end_turn）。
      // 当作成功会让子 agent 交回空报告、看起来永远没完成；所以报错并写明被拒的动作，不自动重试。
      if (!mapper.replyText.trim()) throw emptyReplyError(stopReason, mapper.deniedActions);
      queue.push({ type: "finish", finishReason: finishReason(stopReason), usage: {} });
    } catch (error) {
      throw toModelError(error, account.label);
    } finally {
      this.release(process);
    }
  }

  private async reopen(
    process: AgentProcess,
    connection: AcpAgentConnection,
    agySessionId: string,
    cwd: string,
  ): Promise<string | undefined> {
    if (process.sessions.has(agySessionId)) return agySessionId;
    try {
      // 后端或 agy 重启后：用 agy 自己保存的会话续上。load 期间的历史回放没有挂 handlers，会被丢弃。
      await connection.loadSession({ sessionId: agySessionId, cwd, mcpServers: [] });
      process.sessions.set(agySessionId, new Map());
      return agySessionId;
    } catch (error) {
      this.options.logger?.warn("Antigravity session/load failed; starting a new session", {
        event: "antigravity.session_load_failed",
        error: error instanceof Error ? error.message : String(error),
      });
      return undefined;
    }
  }

  private async create(
    process: AgentProcess,
    connection: AcpAgentConnection,
    account: AntigravityAccountLaunch,
    cwd: string,
  ): Promise<string> {
    const created = await connection.newSession({ cwd, mcpServers: [] });
    process.sessions.set(created.sessionId, currentValues(created.configOptions));
    this.updateCatalog(account.accountId, created.configOptions, connection);
    return created.sessionId;
  }

  /** 只在值变化时设置；agy 的模型和思考深度都是会话级配置。 */
  private async configure(
    process: AgentProcess,
    connection: AcpAgentConnection,
    agySessionId: string,
    input: AntigravityTurnInput,
  ): Promise<void> {
    const values = process.sessions.get(agySessionId)!;
    const wanted: [string, string | undefined][] = [
      ["model", input.modelId],
      ["thought_level", input.thoughtLevel],
    ];
    for (const [configId, value] of wanted) {
      if (!value || values.get(configId) === value) continue;
      const response = await connection.setConfigOption(agySessionId, configId, value);
      for (const [id, current] of currentValues(response.configOptions)) values.set(id, current);
      values.set(configId, value);
    }
  }

  private async permission(
    request: RequestPermissionRequest,
    mapper: AgentTurnMapper,
    input: AntigravityTurnInput,
  ): Promise<RequestPermissionResponse> {
    const kind = request.toolCall.kind ?? undefined;
    const tool = mapper.toolFor(request.toolCall.toolCallId);
    const title = request.toolCall.title ?? tool.title;
    const reject = () => {
      mapper.noteDenied(title);
      return rejectPermission(request);
    };
    if (input.session.readOnly && !(kind && READ_ONLY_KINDS.has(kind))) return reject();
    const ask = input.session.requestPermission;
    if (!ask) return reject();
    let decision: ModelAgentPermissionDecision;
    try {
      decision = await ask(
        {
          toolCallId: tool.id,
          toolName: tool.name,
          title,
          ...(kind ? { kind } : {}),
          input: request.toolCall.rawInput ?? tool.input,
        },
        input.abortSignal,
      );
    } catch {
      // 取消或应答失败：协议允许 cancelled，agy 据此结束这个动作。
      return { outcome: { outcome: "cancelled" } };
    }
    if (decision === "reject") return reject();
    const order: PermissionOptionKind[] =
      decision === "allow_always" ? ["allow_always", "allow_once"] : ["allow_once", "allow_always"];
    for (const optionKind of order) {
      const option = request.options.find((item) => item.kind === optionKind);
      if (option) return { outcome: { outcome: "selected", optionId: option.optionId } };
    }
    return rejectPermission(request);
  }

  private updateCatalog(
    accountId: string,
    configOptions: SessionConfigOption[] | null | undefined,
    connection: AcpAgentConnection,
  ): void {
    // 与 T3 一致：发布 agy 为当前账号列出的全部模型（套餐决定是否含 Claude / GPT）。
    const model = selectOptions(configOptions, "model");
    if (model.length === 0) return;
    const thought = configOptions?.find((option) => option.id === "thought_level");
    const catalog: AntigravityModelCatalog = {
      accountId,
      models: model,
      thoughtLevels: selectOptions(configOptions, "thought_level").map((option) => option.id),
      ...(thought && "currentValue" in thought && typeof thought.currentValue === "string"
        ? { defaultThoughtLevel: thought.currentValue }
        : {}),
      supportsImages: connection.initialize.agentCapabilities?.promptCapabilities?.image === true,
    };
    if (JSON.stringify(catalog) === JSON.stringify(this.catalog)) return;
    this.catalog = catalog;
    this.options.onCatalog?.(catalog);
  }

  // ── 进程 ────────────────────────────────────────────

  private acquire(account: AntigravityAccountLaunch, sandbox: boolean): AgentProcess {
    const key = `${account.accountId}:${sandbox ? "sandbox" : "full"}`;
    let process = this.processes.get(key);
    if (!process) {
      const connection = account.launch(sandbox).then((launch) =>
        (this.options.connect ?? AcpAgentConnection.start)({
          ...launch,
          cwd: account.profileDir,
          clientInfo: this.options.clientInfo,
          ...(this.options.logger ? { logger: this.options.logger } : {}),
        }),
      );
      const created: AgentProcess = {
        key,
        accountId: account.accountId,
        connection,
        sessions: new Map(),
        active: 0,
      };
      process = created;
      this.processes.set(key, created);
      connection.then(
        (agent) =>
          agent.onExit(() => {
            if (this.processes.get(key) === created) this.processes.delete(key);
          }),
        () => {
          if (this.processes.get(key) === created) this.processes.delete(key);
        },
      );
    }
    process.active += 1;
    if (process.idleTimer) clearTimeout(process.idleTimer);
    process.idleTimer = undefined;
    return process;
  }

  private release(process: AgentProcess): void {
    process.active -= 1;
    if (process.active > 0 || this.processes.get(process.key) !== process) return;
    process.idleTimer = setTimeout(() => {
      if (process.active > 0 || this.processes.get(process.key) !== process) return;
      this.processes.delete(process.key);
      void this.closeProcess(process, "idle");
    }, this.options.idleReleaseMs ?? ANTIGRAVITY_IDLE_RELEASE_MS);
    process.idleTimer.unref?.();
  }

  private async closeProcess(process: AgentProcess, reason: string): Promise<void> {
    if (process.idleTimer) clearTimeout(process.idleTimer);
    const agent = await process.connection.catch(() => undefined);
    await agent?.close(reason);
  }

  // ── 绑定表 ──────────────────────────────────────────

  private async loadBindings(): Promise<Map<string, Binding>> {
    if (this.bindings) return this.bindings;
    const loaded = new Map<string, Binding>();
    try {
      const parsed = JSON.parse(await readFile(this.options.bindingsFile, "utf8")) as {
        version?: number;
        sessions?: Record<string, Binding>;
      };
      if (parsed.version === 1 && parsed.sessions) {
        for (const [key, value] of Object.entries(parsed.sessions)) {
          if (
            typeof value?.accountId === "string" &&
            typeof value.agySessionId === "string" &&
            typeof value.lastReply === "string"
          ) {
            loaded.set(key, value);
          }
        }
      }
    } catch {
      // 没有文件或损坏：所有会话下一回合开新 agy 会话（带交接），不影响正确性。
    }
    this.bindings ??= loaded;
    return this.bindings;
  }

  private saveBindings(): Promise<void> {
    const file = this.options.bindingsFile;
    const body = `${JSON.stringify(
      { version: 1, sessions: Object.fromEntries(this.bindings ?? []) },
      null,
      2,
    )}\n`;
    const write = this.bindingsWrite.then(async () => {
      await mkdir(dirname(file), { recursive: true });
      const temp = `${file}.${randomBytes(4).toString("hex")}.tmp`;
      await writeFile(temp, body, { mode: 0o600 });
      await rename(temp, file);
    });
    this.bindingsWrite = write.catch(() => undefined);
    return write;
  }

  private withSessionLock<T>(key: string, task: () => Promise<T>): Promise<T> {
    const previous = this.sessionLocks.get(key) ?? Promise.resolve();
    const run = previous.then(task, task);
    const settled = run.catch(() => undefined);
    this.sessionLocks.set(key, settled);
    void settled.then(() => {
      if (this.sessionLocks.get(key) === settled) this.sessionLocks.delete(key);
    });
    return run;
  }
}

function currentValues(configOptions: SessionConfigOption[] | null | undefined) {
  const values = new Map<string, string>();
  for (const option of configOptions ?? []) {
    if ("currentValue" in option && typeof option.currentValue === "string") {
      values.set(option.id, option.currentValue);
    }
  }
  return values;
}

function selectOptions(
  configOptions: SessionConfigOption[] | null | undefined,
  id: string,
): { id: string; name: string }[] {
  const option = configOptions?.find((item) => item.id === id);
  if (!option || option.type !== "select") return [];
  return option.options.flatMap((entry) =>
    "options" in entry
      ? entry.options.map((item) => ({ id: item.value, name: item.name }))
      : [{ id: entry.value, name: entry.name }],
  );
}

function finishReason(stopReason: string): string {
  switch (stopReason) {
    case "max_tokens":
      return "length";
    case "refusal":
      return "content-filter";
    default:
      return "stop";
  }
}

function cancelledError(): ModelProtocolError {
  return new ModelProtocolError(ModelErrorCode.ModelRequestCancelled, "Request cancelled", {
    reason: ModelFailureReason.Cancelled,
    retryable: false,
    source: "provider",
  });
}

function emptyReplyError(stopReason: string, denied: readonly string[]): ModelProtocolError {
  const cause =
    denied.length > 0
      ? ` after GCode denied: ${denied.map((title) => `"${title}"`).join(", ")}`
      : "";
  return new ModelProtocolError(
    ModelErrorCode.ModelRequestFailed,
    `Antigravity ended the turn without a reply (stopReason: ${stopReason})${cause}.`,
    { reason: ModelFailureReason.Unknown, retryable: false, source: "provider" },
  );
}

/** agy 的错误原样展示（额度、登录、服务端），不重试（见"不为 provider 问题加绕过"）。 */
function toModelError(error: unknown, accountLabel: string): unknown {
  if (error instanceof ModelProtocolError) return error;
  if (error instanceof AcpAgentExitedError) {
    return new ModelProtocolError(
      ModelErrorCode.ModelRequestFailed,
      `Antigravity (agy) stopped: ${error.message}`,
      { reason: ModelFailureReason.Unknown, retryable: false, source: "provider" },
    );
  }
  const record = (error ?? {}) as { code?: unknown; message?: unknown; data?: unknown };
  // JSON-RPC 内部错误的正文在 data.details（SDK 的 RequestError.internalError）。
  const details =
    record.data && typeof record.data === "object"
      ? (record.data as { details?: unknown; message?: unknown })
      : undefined;
  const detail = typeof details?.details === "string" ? details.details : details?.message;
  const message =
    typeof detail === "string" && detail
      ? detail
      : typeof record.message === "string"
        ? record.message
        : String(error);
  const authRequired = record.code === -32000 || /auth/i.test(message);
  return new ModelProtocolError(
    ModelErrorCode.ModelRequestFailed,
    authRequired
      ? `Antigravity account "${accountLabel}" is not signed in. Sign in under Settings › Models › Antigravity. (${message})`
      : `Antigravity: ${message}`,
    {
      reason: authRequired ? ModelFailureReason.AuthFailed : ModelFailureReason.Unknown,
      retryable: false,
      source: "provider",
      ...(record.data !== undefined ? { data: record.data } : {}),
    },
  );
}

/** 推送式异步队列：ACP 通知回调写入，模型流按序读出。 */
class EventQueue implements AsyncIterable<ModelEvent> {
  private readonly items: ModelEvent[] = [];
  private waiter?: () => void;
  private done = false;
  private error?: { value: unknown };

  push(...events: ModelEvent[]): void {
    if (this.done || events.length === 0) return;
    this.items.push(...events);
    this.wake();
  }

  close(): void {
    this.done = true;
    this.wake();
  }

  fail(error: unknown): void {
    this.error = { value: error };
    this.done = true;
    this.wake();
  }

  private wake(): void {
    const waiter = this.waiter;
    this.waiter = undefined;
    waiter?.();
  }

  async *[Symbol.asyncIterator](): AsyncIterator<ModelEvent> {
    while (true) {
      while (this.items.length > 0) yield this.items.shift()!;
      if (this.done) {
        if (this.error) throw this.error.value;
        return;
      }
      await new Promise<void>((resolve) => (this.waiter = resolve));
    }
  }
}
