// ACP（Agent Client Protocol）agent 子进程客户端：stdio 上的换行分隔 JSON-RPC。
// 设计见 docs/plans/2026-11-16-antigravity-acp-accounts-plan.md（Phase 2）。
// GCode 只做 client：不声明 fs/terminal 能力，agent 用它自己的工具；GCode 的工具通过 MCP 提供。

import { spawn, type ChildProcess } from "node:child_process";
import {
  ClientSideConnection,
  PROTOCOL_VERSION,
  type AnyMessage,
  type Client,
  type ContentBlock,
  type InitializeResponse,
  type LoadSessionResponse,
  type McpServer,
  type NewSessionResponse,
  type PromptResponse,
  type RequestPermissionRequest,
  type RequestPermissionResponse,
  type SessionNotification,
  type SetSessionConfigOptionResponse,
  type Stream,
} from "@agentclientprotocol/sdk";
import { resolveExecutionCommand } from "../exec/execution-command.js";
import { terminateMcpStdioProcessTree } from "../mcp/process-tree.js";
import {
  attachProcessToWindowsJobObject,
  type WindowsJobObjectController,
} from "../mcp/windows-job-object.js";

/** 单行上限：超长行视为协议损坏，直接终止进程，避免无界缓冲。 */
export const ACP_MAX_LINE_BYTES = 16 * 1024 * 1024;

export type AcpSessionUpdate = SessionNotification["update"];

export interface AcpSessionHandlers {
  onUpdate(update: AcpSessionUpdate): void;
  /** 未提供时一律拒绝：agent 的写入/命令不能在无人值守时被默认放行。 */
  onPermission?(request: RequestPermissionRequest): Promise<RequestPermissionResponse>;
}

export interface AcpAgentLogger {
  debug(message: string, context?: Record<string, unknown>): void;
  warn(message: string, context?: Record<string, unknown>): void;
}

export interface AcpExitInfo {
  code: number | null;
  signal: NodeJS.Signals | null;
  reason?: string;
}

export interface AcpAgentConnectionOptions {
  command: string;
  args: string[];
  cwd: string;
  /** 完整环境：不与 process.env 合并，调用方负责剔除不该继承的凭据变量。 */
  env: NodeJS.ProcessEnv;
  clientInfo: { name: string; version: string };
  logger?: AcpAgentLogger;
  /** stdout 上不是 JSON 的行（例如 agy 打印的登录链接）以及 stderr 的每一行。 */
  onOutputLine?(line: string, stream: "stdout" | "stderr"): void;
  /** 测试注入；生产走 resolveExecutionCommand + child_process.spawn。 */
  spawnProcess?: (
    command: string,
    args: string[],
    cwd: string,
    env: NodeJS.ProcessEnv,
  ) => ChildProcess;
}

export class AcpAgentExitedError extends Error {
  constructor(readonly info: AcpExitInfo) {
    super(`ACP agent exited (${info.reason ?? `code ${info.code ?? "?"}`})`);
  }
}

export class AcpAgentConnection {
  private readonly sessions = new Map<string, AcpSessionHandlers>();
  private readonly exitListeners = new Set<(info: AcpExitInfo) => void>();
  private exited?: AcpExitInfo;
  private jobObject?: WindowsJobObjectController;
  private connection!: ClientSideConnection;
  private initializeResult?: InitializeResponse;

  private constructor(
    private readonly child: ChildProcess,
    private readonly options: AcpAgentConnectionOptions,
  ) {}

  /** 启动进程并完成 initialize；失败时进程树已被回收。 */
  static async start(options: AcpAgentConnectionOptions): Promise<AcpAgentConnection> {
    const child = options.spawnProcess
      ? options.spawnProcess(options.command, options.args, options.cwd, options.env)
      : spawnAgent(options.command, options.args, options.cwd, options.env);
    const agent = new AcpAgentConnection(child, options);
    agent.wire();
    try {
      agent.initializeResult = await agent.untilExit(() =>
        agent.connection.initialize({
          protocolVersion: PROTOCOL_VERSION,
          clientCapabilities: {
            fs: { readTextFile: false, writeTextFile: false },
            terminal: false,
          },
          clientInfo: options.clientInfo,
        }),
      );
    } catch (error) {
      await agent.close();
      throw error;
    }
    return agent;
  }

  get alive(): boolean {
    return this.exited === undefined;
  }

  get pid(): number | undefined {
    return this.child.pid;
  }

  get initialize(): InitializeResponse {
    return this.initializeResult!;
  }

  onExit(listener: (info: AcpExitInfo) => void): void {
    if (this.exited) listener(this.exited);
    else this.exitListeners.add(listener);
  }

  /** 同一 session 只有一组 handlers；prompt 前挂上，session 结束后摘掉。 */
  attachSession(sessionId: string, handlers: AcpSessionHandlers): () => void {
    this.sessions.set(sessionId, handlers);
    return () => {
      if (this.sessions.get(sessionId) === handlers) this.sessions.delete(sessionId);
    };
  }

  newSession(params: { cwd: string; mcpServers: McpServer[] }): Promise<NewSessionResponse> {
    return this.untilExit(() => this.connection.newSession(params));
  }

  loadSession(params: {
    sessionId: string;
    cwd: string;
    mcpServers: McpServer[];
  }): Promise<LoadSessionResponse> {
    if (!this.initialize.agentCapabilities?.loadSession) {
      return Promise.reject(new Error("ACP agent does not support session/load"));
    }
    return this.untilExit(() => this.connection.loadSession(params));
  }

  setConfigOption(
    sessionId: string,
    configId: string,
    value: string,
  ): Promise<SetSessionConfigOptionResponse> {
    return this.untilExit(() =>
      this.connection.setSessionConfigOption({ sessionId, configId, value }),
    );
  }

  /**
   * 发送一轮 prompt。abort 只发 session/cancel 通知：协议要求 agent 以 stopReason=cancelled
   * 结束这轮，所以仍等待响应，不用超时伪造完成。
   */
  async prompt(
    sessionId: string,
    prompt: ContentBlock[],
    signal?: AbortSignal,
  ): Promise<PromptResponse> {
    const onAbort = () => {
      void this.connection.cancel({ sessionId }).catch(() => undefined);
    };
    if (signal?.aborted) onAbort();
    else signal?.addEventListener("abort", onAbort, { once: true });
    try {
      return await this.untilExit(() => this.connection.prompt({ sessionId, prompt }));
    } finally {
      signal?.removeEventListener("abort", onAbort);
    }
  }

  authenticate(methodId: string): Promise<unknown> {
    return this.untilExit(() => this.connection.authenticate({ methodId }));
  }

  logout(): Promise<unknown> {
    return this.untilExit(() => this.connection.unstable_logout({}));
  }

  /** 杀掉整个进程树；幂等。 */
  async close(reason = "closed"): Promise<void> {
    const pid = this.child.pid;
    try {
      this.jobObject?.terminate();
    } catch {
      // 退回 taskkill / 信号。
    }
    if (this.exited === undefined && typeof pid === "number" && pid > 0) {
      await terminateMcpStdioProcessTree(pid).catch(() => undefined);
    }
    this.jobObject?.close();
    this.jobObject = undefined;
    this.markExited({ code: null, signal: null, reason });
  }

  private wire(): void {
    const pid = this.child.pid;
    if (typeof pid === "number") {
      void attachProcessToWindowsJobObject(pid).then((job) => {
        if (this.exited) job?.close();
        else this.jobObject = job;
      });
    }
    this.child.stdin?.on("error", () => undefined);
    this.child.on("error", (error) =>
      this.markExited({ code: null, signal: null, reason: error.message }),
    );
    this.child.on("exit", (code, signal) => this.markExited({ code, signal }));
    if (this.child.stderr) {
      splitLines(
        this.child.stderr,
        (line) => this.options.onOutputLine?.(line, "stderr"),
        () => this.overflow("stderr"),
      );
    }
    this.connection = new ClientSideConnection(() => this.client(), this.stream());
    // 协议通道断了，进程就没有用了：回收进程树，让 exit 事实成为唯一的失败出口。
    void this.connection.closed.then(() => {
      if (this.alive) void this.close("connection closed");
    });
  }

  private client(): Client {
    return {
      sessionUpdate: async (notification) => {
        const handlers = this.sessions.get(notification.sessionId);
        if (!handlers) {
          this.options.logger?.debug("ACP update for an unattached session", {
            event: "acp.update_unattached",
            kind: notification.update.sessionUpdate,
          });
          return;
        }
        handlers.onUpdate(notification.update);
      },
      requestPermission: async (request) => {
        const handlers = this.sessions.get(request.sessionId);
        if (handlers?.onPermission) return handlers.onPermission(request);
        return rejectPermission(request);
      },
    };
  }

  /** 自己拆行：SDK 的 ndJsonStream 会把非 JSON 行 console.error 出去，而 agy 的登录链接就在 stdout。 */
  private stream(): Stream {
    const stdout = this.child.stdout;
    const stdin = this.child.stdin;
    const readable = new ReadableStream<AnyMessage>({
      start: (controller) => {
        if (!stdout) {
          controller.close();
          return;
        }
        splitLines(
          stdout,
          (line) => {
            const trimmed = line.trim();
            if (!trimmed) return;
            if (trimmed.startsWith("{")) {
              try {
                controller.enqueue(JSON.parse(trimmed) as AnyMessage);
                return;
              } catch {
                // 不是合法 JSON 就当作普通输出行。
              }
            }
            this.options.onOutputLine?.(line, "stdout");
          },
          () => this.overflow("stdout"),
          () => {
            try {
              controller.close();
            } catch {
              // 已关闭。
            }
          },
        );
      },
    });
    const writable = new WritableStream<AnyMessage>({
      write: (message) =>
        new Promise<void>((resolve) => {
          if (this.exited || !stdin || stdin.destroyed) {
            resolve();
            return;
          }
          stdin.write(`${JSON.stringify(message)}\n`, () => resolve());
        }),
    });
    return { readable, writable };
  }

  private overflow(stream: "stdout" | "stderr"): void {
    this.options.logger?.warn("ACP agent sent an oversized line", {
      event: "acp.line_overflow",
      stream,
    });
    void this.close();
  }

  /** 进程退出时让在途请求立即失败，而不是永远挂起。 */
  // 修复原因：原先先发请求再判断退出，退出后的请求在 SDK 里以 "ACP connection closed" 拒绝且无人处理
  // （unhandled rejection）；改为传入函数，已退出时不再发送。
  private untilExit<T>(send: () => Promise<T>): Promise<T> {
    if (this.exited) return Promise.reject(new AcpAgentExitedError(this.exited));
    const promise = send();
    return new Promise<T>((resolve, reject) => {
      const onExit = (info: AcpExitInfo) => reject(new AcpAgentExitedError(info));
      this.exitListeners.add(onExit);
      // 每个请求一个监听：结束即摘掉，长寿连接上不能累积。
      promise
        .then(resolve, (error: unknown) => {
          // stdout 先于 exit 事件结束时 SDK 报 "connection closed"；此时等退出事实到达
          // （connection.closed 会触发 close()），统一成 AcpAgentExitedError。
          if (this.connection.signal.aborted) return;
          reject(error);
        })
        .finally(() => {
          if (!this.connection.signal.aborted) this.exitListeners.delete(onExit);
        });
    });
  }

  private markExited(info: AcpExitInfo): void {
    if (this.exited) return;
    this.exited = info;
    this.sessions.clear();
    const listeners = [...this.exitListeners];
    this.exitListeners.clear();
    for (const listener of listeners) listener(info);
  }
}

/** 选第一个 reject 选项；没有就回 cancelled（协议允许）。 */
export function rejectPermission(request: RequestPermissionRequest): RequestPermissionResponse {
  const reject =
    request.options.find((option) => option.kind === "reject_once") ??
    request.options.find((option) => option.kind === "reject_always");
  return {
    outcome: reject ? { outcome: "selected", optionId: reject.optionId } : { outcome: "cancelled" },
  };
}

function splitLines(
  source: NodeJS.ReadableStream,
  onLine: (line: string) => void,
  onOverflow: () => void,
  onEnd?: () => void,
): void {
  const decoder = new TextDecoder();
  let pending = "";
  source.on("data", (chunk: Buffer) => {
    pending += decoder.decode(chunk, { stream: true });
    const lines = pending.split("\n");
    pending = lines.pop() ?? "";
    if (pending.length > ACP_MAX_LINE_BYTES) {
      pending = "";
      onOverflow();
      return;
    }
    for (const line of lines) onLine(line.endsWith("\r") ? line.slice(0, -1) : line);
  });
  source.on("end", () => {
    const rest = pending + decoder.decode();
    pending = "";
    if (rest) onLine(rest);
    onEnd?.();
  });
}

function spawnAgent(
  command: string,
  args: string[],
  cwd: string,
  env: NodeJS.ProcessEnv,
): ChildProcess {
  const resolved = resolveExecutionCommand({ mode: "argv", file: command, args }, { cwd, env });
  return spawn(resolved.file, resolved.args, {
    cwd,
    env,
    shell: resolved.shell,
    stdio: ["pipe", "pipe", "pipe"],
    windowsHide: true,
  });
}
