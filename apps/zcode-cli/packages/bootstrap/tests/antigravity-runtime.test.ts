import { existsSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { AcpAgentConnection } from "@zcode/adapters/acp";
import { runWithModelInvocationContext, type ModelEvent } from "@zcode/contracts";
import {
  ModelConfigRules,
  ProviderConfigMap,
  ProviderRegistryService,
  ProviderTemplateMap,
  type AccountProviderConfigSnapshot,
  type ExternalProviderSnapshot,
  type ProviderConfigSnapshot,
  type ProviderSource,
} from "@zcode/provider";
import {
  createAntigravityCatalogFileSource,
  createNodeModelSelectionFacade,
} from "@zcode/provider-node";
import { AntigravityRuntime } from "../src/antigravity/antigravity-runtime.js";
import { ApiProviderModelRuntime } from "../src/app/provider-registry-model-runtime.js";

const FIXTURE = join(__dirname, "..", "..", "adapters", "tests", "fixtures", "fake-acp-agent.mjs");

let root: string;
let runtimes: AntigravityRuntime[];

beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), "gcode-agy-runtime-"));
  runtimes = [];
});

afterEach(async () => {
  await Promise.all(runtimes.map((runtime) => runtime.dispose()));
  await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
});

function setup() {
  const secrets = new Map<string, string>();
  const runtime = new AntigravityRuntime({
    root,
    env: { ...process.env },
    credentials: {
      load: async (key) => secrets.get(key) ?? null,
      save: async (key, value) => void secrets.set(key, value),
      delete: async (key) => void secrets.delete(key),
    },
    clientInfo: { name: "gcode-test", version: "0" },
    resolveExecutable: async () => "agy-fake",
    probeCli: async () => ({ status: "ready", version: "1.5.9" }),
    // 进程 cwd 是账号 profile（在 root 下）；测试里改到系统临时目录，Windows 才删得掉 root。
    connect: (launch) =>
      AcpAgentConnection.start({
        ...launch,
        cwd: tmpdir(),
        command: process.execPath,
        args: [FIXTURE, ...launch.args],
        env: { ...launch.env, FAKE_ACP_AUTH: "signed" },
      }),
  });
  runtimes.push(runtime);
  return runtime;
}

function registryFor(source: ProviderSource<ExternalProviderSnapshot>) {
  const config: ProviderConfigSnapshot = {
    revision: "c1",
    zcodeBuiltinRevision: "b1",
    personalRevision: "p1",
    zcodeBuiltinProviders: ProviderConfigMap.empty(),
    zcodeBuiltinProviderTemplates: ProviderTemplateMap.empty(),
    personalProviders: ProviderConfigMap.empty(),
    zcodeBuiltinModelRules: ModelConfigRules.empty(),
    personalModels: ModelConfigRules.empty(),
  };
  const account: AccountProviderConfigSnapshot = {
    revision: "a1",
    basedOnZCodeBuiltinRevision: "b1",
    providers: ProviderConfigMap.empty(),
  };
  return new ProviderRegistryService({
    configSource: { read: async () => config, onDidChange: () => () => undefined },
    accountSource: { read: async () => account, onDidChange: () => () => undefined },
    externalSource: source,
  });
}

async function collect(stream: AsyncIterable<ModelEvent>): Promise<ModelEvent[]> {
  const events: ModelEvent[] = [];
  for await (const event of stream) events.push(event);
  return events;
}

describe("AntigravityRuntime", () => {
  it("publishes the account's agy models in the registry and runs turns through them", async () => {
    const runtime = setup();
    const registry = registryFor(runtime.providerSource);
    await registry.start();
    expect(registry.getProvider("antigravity")).toBeUndefined();

    await runtime.accounts.mutate({
      type: "addAccount",
      label: "Key",
      authMethod: "gemini-api-key",
      apiKey: "AIza-test",
    });
    await runtime.ensureCatalog();
    expect(existsSync(join(root, "catalog.json"))).toBe(true);
    await registry.refresh("test");

    const provider = registry.getProvider("antigravity");
    expect(provider?.providerName).toBe("Antigravity");
    expect(provider?.models.map((model) => model.modelId)).toEqual(["gemini-pro", "gemini-flash"]);
    // agy 的当前思考深度排在最后 = Registry 默认档位。
    expect(provider?.models[0]?.config.optionSpecs.reasoningLevel.values).toEqual(["low", "high"]);

    const models = new ApiProviderModelRuntime({
      registry: {
        getView: () => registry.getView(),
        getProvider: (id) => registry.getProvider(id),
        getModel: (id, modelId) => registry.getModel(id, modelId),
        validateSelection: (selection) => registry.validateSelection(selection),
        onDidChange: () => () => undefined,
      },
      modelAdapter: {
        createModel: () => {
          throw new Error("antigravity models must not go through the AI SDK adapter");
        },
      },
      agentModels: runtime,
    });
    models.start();
    const model = models.modelFactory({
      selection: {
        providerId: "antigravity",
        modelId: "gemini-flash",
        options: { reasoningLevel: "low" },
      },
    } as never);
    const events = await collect(
      runWithModelInvocationContext(
        {
          agentSession: { sessionId: "sess_1", cwd: tmpdir(), readOnly: false },
        },
        () =>
          model.streamText({
            messages: [{ role: "user", content: "hi" }],
            options: { maxOutputTokens: 1000 },
          }),
      ),
    );
    const text = events.map((event) => (event.type === "text_delta" ? event.text : "")).join("");
    expect(text).toMatch(/^echo\(s\d+\): hi$/);
  });

  // 回归：子 agent 选择器读的是 services 宿主的 Registry（model-selection.getView），
  // 之前只有 CLI 进程发布 antigravity，选择器里没有这些模型。这里用 CLI 真实写下的文件
  // 驱动 services 侧的只读文件来源，并检查 GPUI 解析 ModelSelectionView 依赖的字段。
  it("publishes the same models to the services-side model selection view from the CLI files", async () => {
    const runtime = setup();
    const source = createAntigravityCatalogFileSource({ root, pollIntervalMs: 20 });
    const registry = registryFor(source);
    await registry.start();
    try {
      const changed = new Promise<void>((resolve) => {
        const stop = source.onDidChange(() => {
          stop();
          resolve();
        });
      });
      await runtime.accounts.mutate({
        type: "addAccount",
        label: "Key",
        authMethod: "gemini-api-key",
        apiKey: "AIza-test",
      });
      await runtime.ensureCatalog();
      await changed;
      await registry.refresh("test");

      // 经过一次 JSON 往返 = services RPC 发给 GPUI 的形状。
      const view = JSON.parse(
        JSON.stringify(createNodeModelSelectionFacade(registry).getView()),
      ) as {
        providers: {
          providerId: string;
          config: { api?: { type?: string }; visibility?: string };
          models: {
            modelId: string;
            config: { optionSpecs: { reasoningLevel: { values: string[] } } };
          }[];
        }[];
      };
      const agy = view.providers.find((provider) => provider.providerId === "antigravity");
      expect(agy?.config.api?.type).toBe("openai-chat-completions");
      expect(agy?.config.visibility).not.toBe("hidden");
      expect(agy?.models.map((model) => model.modelId)).toEqual(["gemini-pro", "gemini-flash"]);
      expect(agy?.models[0]?.config.optionSpecs.reasoningLevel.values).toEqual(["low", "high"]);
      // 与 CLI 进程 Registry 发布的是同一份。
      const cli = registryFor(runtime.providerSource);
      await cli.start();
      expect(cli.getProvider("antigravity")?.models).toEqual(
        registry.getProvider("antigravity")?.models,
      );
      cli.dispose();

      // 账号表清空（或损坏）时撤下模型。
      await writeFile(join(root, "accounts.json"), "{}");
      expect((await source.read()).providers).toEqual([]);
    } finally {
      registry.dispose();
      source.dispose();
    }
  });

  it("withdraws the models when the last account is removed", async () => {
    const runtime = setup();
    const { accountId } = await runtime.accounts.mutate({
      type: "addAccount",
      label: "Key",
      authMethod: "gemini-api-key",
      apiKey: "AIza-test",
    });
    await runtime.ensureCatalog();
    expect((await runtime.providerSource.read()).providers).toHaveLength(1);
    await runtime.accounts.mutate({ type: "removeAccount", accountId: accountId! });
    expect((await runtime.providerSource.read()).providers).toEqual([]);
  });

  it("fails a turn with a clear message when no account is usable", async () => {
    const runtime = setup();
    await expect(runtime.accounts.activeLaunch()).rejects.toThrow(/No Antigravity account/);
    const { accountId } = await runtime.accounts.mutate({
      type: "addAccount",
      label: "Me",
      authMethod: "oauth-personal",
    });
    expect(accountId).toBeDefined();
    await expect(runtime.accounts.activeLaunch()).rejects.toThrow(/not signed in/);
  });
});
