// Antigravity 账号的唯一所有者：账号列表、当前使用的账号、登录流程。
// 设计见 docs/plans/2026-11-16-antigravity-acp-accounts-plan.md（§0 约束、§1 合规、§2 所有权）。
// 合规：Google 登录 / 登出只走 agy 自己的 ACP authenticate / logout，GCode 不读写 token；
// 账号只由用户手动切换，不按额度自动换号。
// 账号表是 <root>/accounts.json（不含密钥）；API Key 在共享凭据库；Google 登录 token 归 agy
// 自己（系统凭据库共享条目），所以同机只允许一个 Google 登录账号。

import { randomBytes } from "node:crypto";
import { readFile, rm } from "node:fs/promises";
import { join } from "node:path";
import {
  AcpAgentConnection,
  antigravityAuthIssue,
  antigravityProfileDir,
  antigravityUsesGoogleLogin,
  buildAntigravityLaunch,
  parseAntigravitySignInUrl,
  prepareAntigravityProfile,
  probeAntigravityCli,
  resolveAntigravityExecutable,
  type AcpAgentConnectionOptions,
  type AntigravityAccountAuth,
  type AntigravityAccountLaunch,
  type AntigravityCliProbe,
} from "@zcode/adapters/acp";
import {
  ANTIGRAVITY_MAX_ACCOUNTS,
  type AntigravityAuthMethod,
  type ZCodeAntigravityAccount,
  type ZCodeAntigravityOperation,
  type ZCodeAntigravityView,
} from "@zcode/shared";
import { atomicWritePrivateTextFile } from "@zcode/shared/node";

export interface AntigravityCredentials {
  load(key: string): Promise<string | null>;
  save(key: string, value: string): Promise<void>;
  delete(key: string): Promise<void>;
}

export interface AntigravityAccountServiceOptions {
  /** <ZCODE_DATA_BASE_DIR|home>/.zcode/v2/antigravity */
  readonly root: string;
  readonly env: NodeJS.ProcessEnv;
  readonly credentials: AntigravityCredentials;
  readonly clientInfo: { name: string; version: string };
  /** 每次状态变化推送整份 view（antigravity/changed）。 */
  readonly onChanged?: (view: ZCodeAntigravityView) => void;
  readonly logger?: {
    info(message: string, context?: Record<string, unknown>): void;
    warn(message: string, context?: Record<string, unknown>): void;
  };
  /** 测试注入。 */
  readonly resolveExecutable?: () => Promise<string | undefined>;
  readonly probeCli?: (executable: string) => Promise<AntigravityCliProbe>;
  readonly connect?: (options: AcpAgentConnectionOptions) => Promise<AcpAgentConnection>;
  readonly fetchCallback?: (url: string) => Promise<void>;
}

interface StoredAccount {
  accountId: string;
  label: string;
  authMethod: AntigravityAuthMethod;
  gcpProject?: string;
  gcpLocation?: string;
  /** 只对 Google 登录账号有意义：最近一次登录成功且未登出。 */
  googleSignedIn?: boolean;
}

interface StoredState {
  version: 1;
  revision: number;
  /** 用户选定的账号；缺省或已删除时用列表第一个。 */
  activeAccountId?: string;
  accounts: StoredAccount[];
}

interface SignInFlow {
  flowId: string;
  accountId: string;
  agent?: AcpAgentConnection;
  callbackSent: boolean;
  error?: string;
}

export class AntigravityAccountError extends Error {}

const EMPTY_STATE: StoredState = { version: 1, revision: 0, accounts: [] };

export class AntigravityAccountService {
  private queue: Promise<unknown> = Promise.resolve();
  private readonly flows = new Map<string, SignInFlow>();
  /** 最近一次登录失败的原因（只在内存）；下次成功登录清除。 */
  private readonly lastErrors = new Map<string, string>();
  private cli?: { executable?: string; probe: AntigravityCliProbe | { status: "missing" } };

  constructor(private readonly options: AntigravityAccountServiceOptions) {}

  read(refresh = false): Promise<ZCodeAntigravityView> {
    return this.serial(async () => {
      if (refresh) this.cli = undefined;
      return this.view(await this.load());
    });
  }

  mutate(
    operation: ZCodeAntigravityOperation,
  ): Promise<{ view: ZCodeAntigravityView; accountId?: string }> {
    return this.serial(async () => {
      const state = await this.load();
      let accountId: string | undefined;
      switch (operation.type) {
        case "addAccount": {
          if (state.accounts.length >= ANTIGRAVITY_MAX_ACCOUNTS) {
            throw new AntigravityAccountError("Too many Antigravity accounts.");
          }
          this.assertSingleGoogleAccount(state, operation.authMethod);
          accountId = `acc_${randomBytes(6).toString("hex")}`;
          state.accounts.push({
            accountId,
            label: operation.label,
            authMethod: operation.authMethod,
            ...gcpFields(operation),
          });
          if (operation.apiKey)
            await this.options.credentials.save(keyName(accountId), operation.apiKey);
          break;
        }
        case "updateAccount": {
          const account = requireAccount(state, operation.accountId);
          if (operation.authMethod && operation.authMethod !== account.authMethod) {
            this.assertSingleGoogleAccount(state, operation.authMethod, account.accountId);
            account.authMethod = operation.authMethod;
            account.googleSignedIn = false;
          }
          if (operation.label !== undefined) account.label = operation.label;
          if (operation.gcpProject !== undefined)
            account.gcpProject = operation.gcpProject || undefined;
          if (operation.gcpLocation !== undefined) {
            account.gcpLocation = operation.gcpLocation || undefined;
          }
          if (operation.apiKey !== undefined) {
            if (operation.apiKey)
              await this.options.credentials.save(keyName(account.accountId), operation.apiKey);
            else await this.options.credentials.delete(keyName(account.accountId));
          }
          accountId = account.accountId;
          break;
        }
        case "removeAccount": {
          const account = requireAccount(state, operation.accountId);
          await this.cancelFlowsFor(account.accountId);
          state.accounts = state.accounts.filter((item) => item.accountId !== account.accountId);
          if (state.activeAccountId === account.accountId) delete state.activeAccountId;
          await this.options.credentials.delete(keyName(account.accountId));
          // profile 只属于 GCode；Google 登录在共享凭据库里，删除账号不替用户登出。
          await rm(this.profileDir(account.accountId), { recursive: true, force: true });
          break;
        }
        case "reorderAccounts": {
          const byId = new Map(state.accounts.map((account) => [account.accountId, account]));
          const ordered = operation.accountIds.flatMap((id) => byId.get(id) ?? []);
          const rest = state.accounts.filter(
            (account) => !operation.accountIds.includes(account.accountId),
          );
          state.accounts = [...ordered, ...rest];
          break;
        }
        case "setActiveAccount":
          state.activeAccountId = requireAccount(state, operation.accountId).accountId;
          break;
      }
      const view = await this.commit(state);
      return { view, ...(accountId ? { accountId } : {}) };
    });
  }

  /**
   * Google 登录：启动该账号的 agy 并 authenticate；agy 在 stdout 打印登录链接并自己打开浏览器。
   * 链接一出现就返回（手机端需要它）；authenticate 完成后在后台标记已登录并推送 view。
   * Key 类账号无需交互，立即返回且不带链接。
   */
  signInStart(accountId: string): Promise<{ flowId: string; authorizationUrl?: string }> {
    return this.serial(async () => {
      const state = await this.load();
      const account = requireAccount(state, accountId);
      const flowId = `flow_${randomBytes(6).toString("hex")}`;
      if (!antigravityUsesGoogleLogin(account.authMethod)) {
        const issue = antigravityAuthIssue(account, Boolean(await this.apiKey(accountId)));
        if (issue) throw new AntigravityAccountError(issue);
        return { flowId };
      }
      await this.cancelFlowsFor(accountId);
      const flow: SignInFlow = { flowId, accountId, callbackSent: false };
      this.flows.set(flowId, flow);
      let resolveUrl!: (url: string | undefined) => void;
      const urlSeen = new Promise<string | undefined>((resolve) => (resolveUrl = resolve));
      try {
        flow.agent = await this.startAgent(account, (line) => {
          const url = parseAntigravitySignInUrl(line);
          if (url) resolveUrl(url);
        });
      } catch (error) {
        this.flows.delete(flowId);
        throw error;
      }
      const authenticated = flow.agent.authenticate(account.authMethod).then(() => undefined);
      void authenticated.then(
        () => this.finishFlow(flow, undefined),
        (error: unknown) => this.finishFlow(flow, errorMessage(error)),
      );
      // 已有登录时 authenticate 直接成功，不会打印链接。
      const url = await Promise.race([
        urlSeen,
        authenticated.then(
          () => undefined,
          () => undefined,
        ),
      ]);
      return { flowId, ...(url ? { authorizationUrl: url } : {}) };
    });
  }

  /** 手机 / 远程：把浏览器最终跳到的本机回调地址转发给 agy 的本地监听端口。 */
  async signInComplete(flowId: string, callbackUrl: string): Promise<ZCodeAntigravityView> {
    const flow = this.flows.get(flowId);
    if (!flow)
      throw new AntigravityAccountError("This sign-in has already finished or was cancelled.");
    if (flow.callbackSent) throw new AntigravityAccountError("The callback was already sent.");
    flow.callbackSent = true;
    await (this.options.fetchCallback ?? defaultFetchCallback)(callbackUrl);
    return this.read();
  }

  async signInCancel(flowId: string): Promise<ZCodeAntigravityView> {
    const flow = this.flows.get(flowId);
    if (flow) await this.finishFlow(flow, "Sign-in cancelled.");
    return this.read();
  }

  /**
   * Google 账号登出会清掉 agy 的共享登录（也影响用户自己在终端里用的 agy），
   * 所以 UI 必须先确认；Key 类账号登出 = 删除已存的 Key。
   */
  signOut(accountId: string): Promise<ZCodeAntigravityView> {
    return this.serial(async () => {
      const state = await this.load();
      const account = requireAccount(state, accountId);
      await this.cancelFlowsFor(accountId);
      if (antigravityUsesGoogleLogin(account.authMethod)) {
        const agent = await this.startAgent(account);
        try {
          if (agent.initialize.agentCapabilities?.auth?.logout) await agent.logout();
        } finally {
          await agent.close();
        }
        account.googleSignedIn = false;
      } else {
        await this.options.credentials.delete(keyName(accountId));
      }
      return this.commit(state);
    });
  }

  /**
   * 回合使用的账号（用户选定的，否则第一个）。只读取 GCode 自己的账号表；Google 登录凭据
   * 仍由 agy 自己读取。没有可用账号时抛出给用户看的错误，不换用其它账号。
   */
  activeLaunch(): Promise<AntigravityAccountLaunch> {
    return this.serial(async () => {
      const account = activeAccount(await this.load());
      if (!account) {
        throw new AntigravityAccountError(
          "No Antigravity account yet. Add one under Settings › Models › Antigravity.",
        );
      }
      const issue = antigravityAuthIssue(account, Boolean(await this.apiKey(account.accountId)));
      if (issue)
        throw new AntigravityAccountError(`Antigravity account "${account.label}": ${issue}`);
      if (antigravityUsesGoogleLogin(account.authMethod) && !account.googleSignedIn) {
        throw new AntigravityAccountError(
          `Antigravity account "${account.label}" is not signed in. Sign in under Settings › Models › Antigravity.`,
        );
      }
      const snapshot = { ...account };
      return {
        accountId: account.accountId,
        label: account.label,
        profileDir: this.profileDir(account.accountId),
        usesGoogleLogin: antigravityUsesGoogleLogin(account.authMethod),
        launch: (sandbox: boolean) => this.launchOptions(snapshot, sandbox),
      };
    });
  }

  /** 进程退出时回收登录用的 agy。 */
  async dispose(): Promise<void> {
    await Promise.all(
      [...this.flows.values()].map((flow) => this.finishFlow(flow, "Shutting down.")),
    );
  }

  // ── 内部 ─────────────────────────────────────────

  private async finishFlow(flow: SignInFlow, error: string | undefined): Promise<void> {
    if (this.flows.get(flow.flowId) !== flow) return;
    this.flows.delete(flow.flowId);
    await flow.agent?.close();
    if (error) {
      this.options.logger?.warn("Antigravity sign-in failed", {
        event: "antigravity.sign_in_failed",
        accountId: flow.accountId,
        error,
      });
    }
    await this.serial(async () => {
      const state = await this.load();
      const account = state.accounts.find((item) => item.accountId === flow.accountId);
      if (account && !error) account.googleSignedIn = true;
      if (account && error) this.lastErrors.set(account.accountId, error);
      if (account && !error) this.lastErrors.delete(account.accountId);
      await this.commit(state);
    });
  }

  private async cancelFlowsFor(accountId: string): Promise<void> {
    // Map 迭代中删除当前项是安全的。
    for (const flow of this.flows.values()) {
      if (flow.accountId !== accountId) continue;
      this.flows.delete(flow.flowId);
      await flow.agent?.close();
    }
  }

  private async startAgent(
    account: StoredAccount,
    onStdoutLine?: (line: string) => void,
  ): Promise<AcpAgentConnection> {
    const launch = await this.launchOptions(account, false);
    return (this.options.connect ?? AcpAgentConnection.start)({
      ...launch,
      cwd: this.profileDir(account.accountId),
      clientInfo: this.options.clientInfo,
      onOutputLine: (line, stream) => {
        if (stream === "stdout") onStdoutLine?.(line);
      },
    });
  }

  /** 登录与回合共用的启动参数：profile 准备 + 干净环境，只放回本账号自己的 Key。 */
  private async launchOptions(account: StoredAccount, sandbox: boolean) {
    const cli = await this.resolveCli();
    if (!cli.executable || cli.probe.status !== "ready") {
      throw new AntigravityAccountError(
        cli.probe.status === "missing"
          ? "Antigravity CLI (agy) is not installed."
          : (cli.probe.message ?? "Antigravity CLI is not supported."),
      );
    }
    const profileDir = this.profileDir(account.accountId);
    await prepareAntigravityProfile(profileDir, account);
    return buildAntigravityLaunch({
      executable: cli.executable,
      profileDir,
      auth: account,
      apiKey: (await this.apiKey(account.accountId)) ?? undefined,
      baseEnv: this.options.env,
      sandbox,
    });
  }

  private async resolveCli() {
    if (this.cli) return this.cli;
    const executable = await (
      this.options.resolveExecutable ?? (() => resolveAntigravityExecutable(this.options.env))
    )();
    this.cli = executable
      ? { executable, probe: await (this.options.probeCli ?? probeAntigravityCli)(executable) }
      : { probe: { status: "missing" as const } };
    return this.cli;
  }

  private profileDir(accountId: string): string {
    return antigravityProfileDir(this.options.root, accountId);
  }

  private apiKey(accountId: string): Promise<string | null> {
    return this.options.credentials.load(keyName(accountId));
  }

  private assertSingleGoogleAccount(
    state: StoredState,
    method: AntigravityAuthMethod,
    exceptAccountId?: string,
  ): void {
    if (!antigravityUsesGoogleLogin(method)) return;
    const other = state.accounts.find(
      (account) =>
        account.accountId !== exceptAccountId && antigravityUsesGoogleLogin(account.authMethod),
    );
    if (other) {
      throw new AntigravityAccountError(
        `"${other.label}" already uses the Google login, and agy shares one Google login per computer. Add this account with a Gemini API key or Agent Platform instead.`,
      );
    }
  }

  private async view(state: StoredState): Promise<ZCodeAntigravityView> {
    const cli = await this.resolveCli();
    const accounts: ZCodeAntigravityAccount[] = [];
    for (const account of state.accounts) {
      const hasApiKey = Boolean(await this.apiKey(account.accountId));
      const signingIn = [...this.flows.values()].some(
        (flow) => flow.accountId === account.accountId,
      );
      const issue = antigravityAuthIssue(account, hasApiKey);
      const google = antigravityUsesGoogleLogin(account.authMethod);
      const lastError = this.lastErrors.get(account.accountId);
      const status: ZCodeAntigravityAccount["status"] = signingIn
        ? "signing-in"
        : lastError
          ? "error"
          : issue
            ? "signed-out"
            : google && !account.googleSignedIn
              ? "signed-out"
              : "signed-in";
      const message =
        status === "error" ? lastError : status === "signed-out" ? (issue ?? undefined) : undefined;
      accounts.push({
        accountId: account.accountId,
        label: account.label,
        authMethod: account.authMethod,
        ...gcpFields(account),
        hasApiKey,
        status,
        ...(message ? { message } : {}),
      });
    }
    return {
      revision: state.revision,
      cli: {
        status: cli.probe.status,
        ...("version" in cli.probe && cli.probe.version ? { version: cli.probe.version } : {}),
        ...("message" in cli.probe && cli.probe.message ? { message: cli.probe.message } : {}),
      },
      ...(activeAccount(state) ? { activeAccountId: activeAccount(state)!.accountId } : {}),
      accounts,
    };
  }

  private async load(): Promise<StoredState> {
    try {
      const parsed = JSON.parse(await readFile(this.stateFile(), "utf8")) as Partial<StoredState>;
      if (parsed.version !== 1 || !Array.isArray(parsed.accounts))
        return structuredClone(EMPTY_STATE);
      return {
        version: 1,
        revision: Number.isInteger(parsed.revision) ? parsed.revision! : 0,
        ...(typeof parsed.activeAccountId === "string"
          ? { activeAccountId: parsed.activeAccountId }
          : {}),
        accounts: parsed.accounts,
      };
    } catch {
      return structuredClone(EMPTY_STATE);
    }
  }

  private async commit(state: StoredState): Promise<ZCodeAntigravityView> {
    state.revision += 1;
    await atomicWritePrivateTextFile(this.stateFile(), `${JSON.stringify(state, null, 2)}\n`);
    const view = await this.view(state);
    try {
      this.options.onChanged?.(view);
    } catch {
      // 通知失败不改变已提交的事实；客户端重连后 read 对账。
    }
    return view;
  }

  private stateFile(): string {
    return join(this.options.root, "accounts.json");
  }

  /** 所有读写串行：账号表只有这一条写入路径。 */
  private serial<T>(task: () => Promise<T>): Promise<T> {
    const run = this.queue.then(task, task);
    this.queue = run.catch(() => undefined);
    return run;
  }
}

function keyName(accountId: string): string {
  return `antigravity:${accountId}:api_key`;
}

function gcpFields(source: { gcpProject?: string; gcpLocation?: string }) {
  return {
    ...(source.gcpProject ? { gcpProject: source.gcpProject } : {}),
    ...(source.gcpLocation ? { gcpLocation: source.gcpLocation } : {}),
  };
}

/** 会话使用的账号：用户选定的，否则列表第一个。 */
function activeAccount(state: StoredState): StoredAccount | undefined {
  return (
    state.accounts.find((account) => account.accountId === state.activeAccountId) ??
    state.accounts[0]
  );
}

function requireAccount(state: StoredState, accountId: string): StoredAccount {
  const account = state.accounts.find((item) => item.accountId === accountId);
  if (!account) throw new AntigravityAccountError(`Unknown Antigravity account: ${accountId}`);
  return account;
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

async function defaultFetchCallback(url: string): Promise<void> {
  // 只转发到本机回调；地址已由协议 schema 限定为 127.0.0.1 / localhost。
  const response = await fetch(url, { redirect: "manual" });
  await response.body?.cancel();
}

export type { AntigravityAccountAuth };
