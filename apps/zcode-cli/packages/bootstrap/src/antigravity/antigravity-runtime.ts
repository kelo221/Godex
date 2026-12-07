// 进程级 Antigravity 运行时：账号服务、agy 回合宿主、模型目录（Provider Registry 的外部来源）、
// 以及 antigravity/* 模型的创建入口。设计见 docs/plans/2026-11-16-antigravity-acp-accounts-plan.md §2、§4。
//
// 事件顺序：
//   启动 → 读 catalog.json → registry 发布 "antigravity" Provider（有目录时）
//   账号变化（登录完成 / 选用账号）且目录不属于当前账号 → host.refreshCatalog → catalog.json → registry 刷新
//   回合 → modelFactory 创建 agent-backed Model → host.streamTurn（账号 = activeLaunch）

import { readFile, rename, writeFile, mkdir } from "node:fs/promises";
import { join } from "node:path";
import { randomBytes } from "node:crypto";
import {
  AntigravityAgentHost,
  ANTIGRAVITY_PROVIDER_ID,
  createAntigravityModelExecutor,
  type AcpAgentConnection,
  type AcpAgentConnectionOptions,
  type AntigravityModelCatalog,
} from "@zcode/adapters/acp";
import { createModel } from "@zcode/adapters/model";
import type { Model } from "@zcode/contracts";
import {
  createAntigravityProviders,
  parseAntigravityModelCatalog,
  type ExternalProviderSnapshot,
  type Provider,
  type ProviderModel,
  type ProviderSource,
} from "@zcode/provider";
import type { ZCodeAntigravityView } from "@zcode/shared";
import type { AgentModelFactory } from "../app/provider-registry-model-runtime.js";
import {
  AntigravityAccountService,
  type AntigravityAccountServiceOptions,
} from "./antigravity-accounts.js";
import { AntigravityUsageReader } from "./antigravity-usage.js";

export interface AntigravityRuntimeOptions extends Omit<
  AntigravityAccountServiceOptions,
  "onChanged" | "connect"
> {
  /** 测试注入（账号服务与回合宿主共用）。 */
  readonly connect?: (options: AcpAgentConnectionOptions) => Promise<AcpAgentConnection>;
  readonly idleReleaseMs?: number;
}

export class AntigravityRuntime implements AgentModelFactory {
  readonly accounts: AntigravityAccountService;
  readonly host: AntigravityAgentHost;
  readonly providerSource: ProviderSource<ExternalProviderSnapshot>;
  /** `agy usage` 配额（AntigravityUsage 工具与 Agent 守卫的端口）。 */
  readonly usage: AntigravityUsageReader;
  private catalog?: AntigravityModelCatalog;
  private catalogLoaded?: Promise<void>;
  private catalogRefresh?: Promise<void>;
  /** 最近一次目录落盘；ensureCatalog 等它完成，调用方看到的就是已持久化的目录。 */
  private catalogWrite: Promise<void> = Promise.resolve();
  private revision = 0;
  private readonly providerListeners = new Set<(reason: string) => void>();
  private readonly viewListeners = new Set<(view: ZCodeAntigravityView) => void>();

  constructor(private readonly options: AntigravityRuntimeOptions) {
    this.accounts = new AntigravityAccountService({
      ...options,
      onChanged: (view) => this.onAccountsChanged(view),
    });
    this.host = new AntigravityAgentHost({
      resolveAccount: () => this.accounts.activeLaunch(),
      bindingsFile: join(options.root, "sessions.json"),
      clientInfo: options.clientInfo,
      ...(options.idleReleaseMs !== undefined ? { idleReleaseMs: options.idleReleaseMs } : {}),
      ...(options.logger
        ? { logger: { debug: () => undefined, warn: options.logger.warn.bind(options.logger) } }
        : {}),
      ...(options.connect ? { connect: options.connect } : {}),
      onCatalog: (catalog) => {
        this.catalogWrite = this.storeCatalog(catalog);
      },
    });
    this.usage = new AntigravityUsageReader({
      resolveAccount: () => this.accounts.activeLaunch(),
      resolveModelName: async (modelId) => {
        await this.loadCatalog();
        return this.catalog?.models.find((model) => model.id === modelId)?.name;
      },
      ...(options.logger ? { logger: options.logger } : {}),
    });
    this.providerSource = {
      read: async () => {
        // revision 先取：读取期间的变化会再发一次 onDidChange，不会被同 revision 吞掉。
        const revision = `antigravity:${this.revision}`;
        await this.loadCatalog();
        // 没有账号时撤下模型（账号表是唯一事实，这里每次现读）。
        const view = await this.accounts.read();
        return {
          revision,
          providers: view.accounts.length > 0 ? createAntigravityProviders(this.catalog) : [],
        };
      },
      onDidChange: (listener) => {
        this.providerListeners.add(listener);
        return () => this.providerListeners.delete(listener);
      },
    };
  }

  /** 协议层订阅账号 view 变化（antigravity/changed）。 */
  onViewChanged(listener: (view: ZCodeAntigravityView) => void): () => void {
    this.viewListeners.add(listener);
    return () => this.viewListeners.delete(listener);
  }

  createModel(provider: Provider, model: ProviderModel, reasoningLevel: string): Model | undefined {
    if (provider.providerId !== ANTIGRAVITY_PROVIDER_ID) return undefined;
    return createModel({
      providerId: provider.providerId as Model["providerId"],
      modelId: model.modelId as Model["modelId"],
      properties: model.config.properties,
      optionSpecs: {
        maxOutputTokens: model.config.optionSpecs.maxOutputTokens,
        reasoningLevel: model.config.optionSpecs.reasoningLevel,
      },
      options: { reasoningLevel },
      executor: createAntigravityModelExecutor(this.host, model.modelId),
    });
  }

  /** 当前账号还没有模型目录时读一次（GPUI 刷新按钮也走这里）。失败只记日志：回合时会再报错。 */
  ensureCatalog(force = false): Promise<void> {
    this.catalogRefresh ??= (async () => {
      try {
        await this.loadCatalog();
        const view = await this.accounts.read();
        const active = view.accounts.find((account) => account.accountId === view.activeAccountId);
        if (!active || active.status !== "signed-in" || view.cli.status !== "ready") return;
        if (!force && this.catalog?.accountId === active.accountId) return;
        await this.host.refreshCatalog();
        await this.catalogWrite;
      } catch (error) {
        this.options.logger?.warn("Antigravity model list refresh failed", {
          event: "antigravity.catalog_refresh_failed",
          error: error instanceof Error ? error.message : String(error),
        });
      } finally {
        this.catalogRefresh = undefined;
      }
    })();
    return this.catalogRefresh;
  }

  async dispose(): Promise<void> {
    await Promise.all([this.accounts.dispose(), this.host.dispose()]);
  }

  // ── 内部 ─────────────────────────────────────────

  private onAccountsChanged(view: ZCodeAntigravityView): void {
    for (const listener of this.viewListeners) {
      try {
        listener(view);
      } catch {
        // 通知失败不改变账号事实。
      }
    }
    this.revision += 1;
    this.emitProviders("accounts-changed");
    // 登录完成或换了账号：目录可能需要换成当前账号的。
    void this.ensureCatalog();
  }

  private async loadCatalog(): Promise<void> {
    this.catalogLoaded ??= (async () => {
      try {
        const parsed = parseAntigravityModelCatalog(
          JSON.parse(await readFile(this.catalogFile(), "utf8")),
        );
        if (parsed) this.catalog ??= parsed;
      } catch {
        // 没有目录：等首次登录或回合后生成。
      }
    })();
    return this.catalogLoaded;
  }

  private async storeCatalog(catalog: AntigravityModelCatalog): Promise<void> {
    this.catalog = catalog;
    this.revision += 1;
    try {
      const file = this.catalogFile();
      await mkdir(this.options.root, { recursive: true });
      const temp = `${file}.${randomBytes(4).toString("hex")}.tmp`;
      await writeFile(temp, `${JSON.stringify(catalog, null, 2)}\n`, { mode: 0o600 });
      await rename(temp, file);
    } catch (error) {
      this.options.logger?.warn("Antigravity model list could not be saved", {
        event: "antigravity.catalog_save_failed",
        error: error instanceof Error ? error.message : String(error),
      });
    }
    this.emitProviders("catalog");
  }

  private emitProviders(reason: string): void {
    for (const listener of this.providerListeners) listener(reason);
  }

  private catalogFile(): string {
    return join(this.options.root, "catalog.json");
  }
}
