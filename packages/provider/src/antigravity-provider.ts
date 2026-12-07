// Antigravity（agy ACP）模型目录 → Registry Provider 的唯一构造处。
// CLI 进程（回合用）和 services 宿主（设置页 / 子 agent 选择器用）各有一个 Registry，
// 两边都从这里生成同一份 Provider，避免两条发布路径不一致。
// 设计见 docs/plans/2026-11-16-antigravity-acp-accounts-plan.md §4。

import { parseModelConfig, parseProviderConfig } from "./config/index.js";
import {
  createRegistryModelConfig,
  createRegistryProviderConfig,
  type Provider,
  type ProviderModel,
} from "./resolver.js";

export const ANTIGRAVITY_PROVIDER_ID = "antigravity";
/** agy 没有报告思考档位时的唯一占位档位；executor 不会把它传给 agy。 */
export const ANTIGRAVITY_DEFAULT_REASONING_LEVEL = "default";
/** agy 自己管理上下文与压缩；给一个足够大的窗口，GCode 不对这类会话自动压缩。 */
const ANTIGRAVITY_CONTEXT_WINDOW = 1_000_000;
const ANTIGRAVITY_MAX_OUTPUT_TOKENS = 65_536;

/** catalog.json 的内容（由 CLI 进程的 AntigravityAgentHost 在 session/new 后写入）。 */
export interface AntigravityModelCatalog {
  readonly accountId: string;
  readonly models: readonly { readonly id: string; readonly name: string }[];
  readonly thoughtLevels: readonly string[];
  readonly defaultThoughtLevel?: string;
  readonly supportsImages: boolean;
}

/** 宽松解析 catalog.json；形状不对时返回 undefined（当作还没有目录）。 */
export function parseAntigravityModelCatalog(input: unknown): AntigravityModelCatalog | undefined {
  if (!input || typeof input !== "object") return undefined;
  const raw = input as Record<string, unknown>;
  if (typeof raw.accountId !== "string" || !Array.isArray(raw.models)) return undefined;
  const models = raw.models.filter(
    (model): model is { id: string; name: string } =>
      !!model &&
      typeof (model as { id?: unknown }).id === "string" &&
      typeof (model as { name?: unknown }).name === "string",
  );
  const thoughtLevels = Array.isArray(raw.thoughtLevels)
    ? raw.thoughtLevels.filter((level): level is string => typeof level === "string")
    : [];
  return {
    accountId: raw.accountId,
    models,
    thoughtLevels,
    ...(typeof raw.defaultThoughtLevel === "string"
      ? { defaultThoughtLevel: raw.defaultThoughtLevel }
      : {}),
    supportsImages: raw.supportsImages === true,
  };
}

/** 目录 → Registry Provider；没有模型时不发布。 */
export function createAntigravityProviders(
  catalog: AntigravityModelCatalog | undefined,
): Provider[] {
  if (!catalog || catalog.models.length === 0) return [];
  const providerConfig = createRegistryProviderConfig(
    // access / api 只是 Registry 完整性要求的占位：antigravity 模型由 AgentModelFactory 创建，
    // 从不经过 AI SDK，也不会向这个地址发请求。
    parseProviderConfig({
      group: "standard-personal",
      access: { type: "api-key", apiKey: "agy-acp" },
      api: { type: "openai-chat-completions", baseUrl: "http://127.0.0.1/antigravity-acp" },
      modelOrder: catalog.models.map((model) => model.id),
    }),
  );
  if (!providerConfig.ok) return [];
  const levels =
    catalog.thoughtLevels.length > 0
      ? orderedLevels(catalog.thoughtLevels, catalog.defaultThoughtLevel)
      : [ANTIGRAVITY_DEFAULT_REASONING_LEVEL];
  const models: ProviderModel[] = [];
  for (const model of catalog.models) {
    const config = createRegistryModelConfig(
      parseModelConfig({
        enabled: true,
        properties: {
          requiresMfjsToolSchema: false,
          contextWindow: ANTIGRAVITY_CONTEXT_WINDOW,
          inputFormat: {
            supportsText: true,
            supportsImage: catalog.supportsImages,
            supportsVideo: false,
            supportsAudio: false,
            supportsPdf: false,
          },
          outputFormat: { supportsText: true },
          // GCode 照常附带工具列表；executor 忽略它们（agy 用自己的工具）。
          supportsToolCall: true,
          supportsJsonSchemaOutput: false,
          supportsNativeWebSearch: false,
          supportsMidConversationSystem: true,
        },
        optionSpecs: {
          reasoningLevel: { values: levels, map: "{}" },
          maxOutputTokens: { max: ANTIGRAVITY_MAX_OUTPUT_TOKENS, map: "{}" },
        },
      }),
    );
    if (config.ok) models.push({ modelId: model.id, config: config.config });
  }
  return [
    {
      providerId: ANTIGRAVITY_PROVIDER_ID,
      providerName: "Antigravity",
      config: providerConfig.config,
      models,
    },
  ];
}

/** Registry 约定 values 的最后一项是默认档位，把 agy 的当前值挪到末尾。 */
function orderedLevels(levels: readonly string[], preferred: string | undefined): string[] {
  if (!preferred || !levels.includes(preferred)) return [...levels];
  return [...levels.filter((level) => level !== preferred), preferred];
}
