import {
  createConfiguredHookRunner,
  createInMemoryHookRunner,
  createSessionMailboxHookRegistrations,
  createToolExecutor,
  getCurrentTraceContext,
  registerBuiltInTools,
  traceContextToLogContext,
} from "../deps.js";
import type { HookRunner, Model, SessionId, ToolExecutor, TraceContext } from "../deps.js";
import type { AgentRuntimeInternal } from "../internal.js";
import type { AgentRuntimeDeps } from "../types.js";
import { resolveRuntimeEmbeddedSearchEnabled } from "../methods/embedded-search-branch.js";
import { getSessionShellSelectionFromConfig } from "../methods/session-shell-environment.js";
import { createRuntimeSessionModePort } from "../session-mode-port.js";
import { shouldSuppressSealedSubagentBashNotification } from "../../runtime-task/notification-policy.js";
import {
  resolveBuiltInToolAllowlist,
  resolveCodemodeMode,
  resolveRuntimeDisallowedTools,
  resolveRuntimeDynamicWorkflowToolsIncluded,
} from "./tool-allowlist.js";
import { isStaleBranchRuntimeTaskEvent } from "../methods/runtime-command-generation.js";
import { resolveEnabledProjectMemoryRoot } from "./project-memory.js";
import { sessionHasLoadedSkill } from "../../agent/loaded-skills.js";
import type { ResolveAuxiliaryModel } from "../../tool/executor/types.js";
import { EXPLORE_AGENT_TYPE } from "../../subagent/explore.js";
import { getOffPeakExecution } from "../off-peak/runtime.js";
import { createRuntimeModel } from "../methods/runtime-model.js";
import { sessionControlForRuntime } from "../../tool/session-control/contract.js";

const DEFAULT_SUBAGENT_BACKGROUND_BASH_MAX_MS = 3_600_000;
const EMPTY_RUNTIME_HOOK_CONFIG = {
  enabled: false,
  events: {},
  maxOutputBytes: 32_768,
  timeoutMs: 60_000,
} as const;

export function initializeRuntimeTooling(
  runtime: AgentRuntimeInternal,
  deps: AgentRuntimeDeps,
  sessionId: SessionId,
): { executor: ToolExecutor; hookRunner?: HookRunner } {
  registerRuntimeBuiltInTools(runtime, deps);
  const hookRunner = createRuntimeHookRunner(runtime, deps, sessionId);
  return {
    executor: deps.toolExecutor ?? createRuntimeToolExecutor(runtime, deps, hookRunner),
    hookRunner,
  };
}

function registerRuntimeBuiltInTools(runtime: AgentRuntimeInternal, deps: AgentRuntimeDeps): void {
  const nodeReplEnabled = runtime.config.runtimeFeatures?.nodeRepl === true;
  runtime.sessionControlKind = sessionControlForRuntime(
    deps.sessionControl,
    runtime.config.taskType,
    runtime.sessionId,
  )?.kind;
  const browserUseEnabled = resolveRuntimeBrowserUseEnabled(runtime, deps);
  registerBuiltInTools(runtime.registry, {
    bashTimeoutPolicy: runtime.config.bashTimeoutPolicy,
    includeSkill: Boolean(runtime.skillPort),
    includeAgent: Boolean(runtime.subagentPort),
    // subagent 的孙 agent 只在前台运行，SendMessage/ListAgents 对它没有意义。
    includeSendMessage:
      runtime.config.taskType !== "subagent_child" &&
      runtime.subagentPort?.sendMessage !== undefined,
    includeRespondToCoordinator:
      runtime.config.taskType === "subagent_child" && Boolean(deps.coordinatorResponsePort),
    // submit_result 只在注入了 workflowSubmitPort 的 workflow actor 会话注册。以端口存在为门，
    // 与 taskType 无关：workflow actor 是 workflow_child，其 runtimeScope 目前是 "main"。
    includeSubmitResult: Boolean(deps.workflowSubmitPort),
    // mono 子代理：typed 声明。门仍是端口。
    ...(deps.workflowSubmitSchema === undefined
      ? {}
      : { submitResultSchema: deps.workflowSubmitSchema }),
    // escalate 与 submit_result 同门同理由：端口在场即注册（不做 opt-in：最可能撞墙的 actor 恰是作者没标记的那个）。
    includeEscalate: Boolean(deps.workflowEscalatePort),
    includeWorkflow: Boolean(deps.workflowPort),
    sessionControlKind: runtime.sessionControlKind,
    includeAutomation: Boolean(deps.automationPort) && runtime.config.taskType !== "subagent_child",
    // offPeakPort 只在 host 下发 offPeakToolEnabled 时注入（灰度/远程门在 host 端），
    // 端口存在即代表曝光允许；subagent 子会话与 automation 同规则不暴露。
    includeOffPeak: Boolean(deps.offPeakPort) && runtime.config.taskType !== "subagent_child",
    // voicePort 只在 Host 的 runtime preferences 下发 voiceEnabled 时注入（GPUI 桌面）；
    // 子代理不暴露，避免并行 worker 抢着说话。
    includeSpeak: Boolean(deps.voicePort) && runtime.config.taskType !== "subagent_child",
    // agy 配额只读，子代理同享（docs/design/v2/tool/22-antigravity-usage.md）。
    includeAntigravityUsage: Boolean(deps.antigravityUsagePort),
    // codeSearchPort 只在 Host 下发 codeSearchEnabled 且 fff 原生库可加载时注入（GPUI）；子代理同享。
    includeCodeSearch: Boolean(deps.codeSearchPort),
    // diagnosticsPort 只在 Host 下发 lspDiagnosticsEnabled 时注入（GPUI）；子代理同享。
    includeDiagnostics: Boolean(deps.diagnosticsPort),
    // 话题资源只在 App 托管运行时可读；CLI 不知道会话是否为机器人会话，授权在调用时按可信输入校验。
    includeTopicResource: Boolean(deps.topicResourcePort),
    // 动态工作流灰度门：与 off-peak 相反，
    // 这里不能用端口在场做判据——十个工具的端口在任何 CLI 里都装配齐全，灰度是 Host 的决定。
    // 取值收在 tool-allowlist.ts，与分支刷新那个入口共用同一个推导。
    includeDynamicWorkflow: resolveRuntimeDynamicWorkflowToolsIncluded(runtime),
    includePluginDiscovery:
      Boolean(deps.pluginDiscoveryPort) && runtime.config.taskType !== "subagent_child",
    // 修复原因：browserControlPort 只是宿主能力，不应隐式暴露高权限 node_repl。
    // node_repl/browser-use 由 ZCode 官方 browser-use 插件启停推导出的 runtimeFeatures 控制。
    includeNodeRepl: nodeReplEnabled,
    includeBrowserUse: browserUseEnabled,
    // codemode（docs/design/v2/tool/21-codemode.md）：缺省 on，子 Agent 继承同一配置。
    includeCodemode: resolveCodemodeMode(runtime.config) !== "off",
    embeddedSearchEnabled: resolveRuntimeEmbeddedSearchEnabled(runtime),
    allowedTools: resolveBuiltInToolAllowlist(runtime.config),
    // workflow_child 的结构性禁用（CreateWorkflow/SaveWorkflow 因 alwaysAsk 隐形挂起；
    // ResumeWorkflowRun 已免确认但因「child 内不得再编排」仍在列）在 helper
    // 里与 turn 级名单合并，见 tool-allowlist.ts 的根因注释。
    disallowedTools: resolveRuntimeDisallowedTools(runtime.config),
  });
}

function createRuntimeHookRunner(
  runtime: AgentRuntimeInternal,
  deps: AgentRuntimeDeps,
  sessionId: SessionId,
): HookRunner | undefined {
  let hookRunner =
    deps.hookRunner ??
    ((runtime.config.hooks?.enabled || deps.workspaceHookSnapshot) && deps.executionPort
      ? createConfiguredHookRunner({
          config: runtime.config.hooks ?? EMPTY_RUNTIME_HOOK_CONFIG,
          emitEvent: async (event) => {
            await runtime.appendEvent(event, getCurrentTraceContext() ?? runtime.rootTraceContext);
          },
          executionPort: deps.executionPort,
          getWorkingDirectory: () => runtime.workingDirectory,
          logger: runtime.logger,
          workspaceHookAdmission: deps.workspaceHookAdmission,
          workspaceHookSnapshot: deps.workspaceHookSnapshot,
        })
      : undefined);

  if (!deps.sessionMailboxPort) {
    return hookRunner;
  }

  hookRunner ??= createInMemoryHookRunner({
    emitEvent: async (event) => {
      if (isStaleBranchRuntimeTaskEvent(runtime, event)) return;
      await runtime.appendEvent(event, getCurrentTraceContext() ?? runtime.rootTraceContext);
    },
    logger: runtime.logger,
  });
  for (const hook of createSessionMailboxHookRegistrations({
    enqueuePendingInput: async (input, traceContext) => {
      const result = await runtime.steerTurn({
        delivery: "guide",
        expectedTurnId: traceContext.turnId,
        input,
        traceContext,
      });
      if (result.kind === "rejected") {
        runtime.logger?.warn("Session mailbox input was not queued", {
          ...traceContextToLogContext(traceContext),
          event: "session.mailbox.queue_rejected",
          module: "core.runtime",
          reason: result.reason,
          status: "completed",
        });
      }
    },
    mailbox: deps.sessionMailboxPort,
    sessionId,
  })) {
    if ("register" in hookRunner && typeof hookRunner.register === "function") {
      hookRunner.register(hook);
    }
  }
  return hookRunner;
}

function createRuntimeToolExecutor(
  runtime: AgentRuntimeInternal,
  deps: AgentRuntimeDeps,
  hookRunner: HookRunner | undefined,
): ToolExecutor {
  const browserUseEnabled = resolveRuntimeBrowserUseEnabled(runtime, deps);
  return createToolExecutor({
    agentTelemetry: runtime.agentTelemetry.port,
    agentTelemetryActorKind: runtime.agentTelemetry.actorKind,
    registry: runtime.registry,
    permissionService: runtime.permissionService,
    permissionBroker: runtime.permissionBroker,
    emitEvent: async (event) => {
      await runtime.appendEvent(event, getCurrentTraceContext() ?? runtime.rootTraceContext);
    },
    enqueueBackgroundTaskNotification: (notification) => {
      runtime.enqueueBackgroundTaskNotification(notification);
    },
    shouldEnqueueBackgroundTaskNotification: (input) =>
      shouldEnqueueRuntimeBackgroundTaskNotification(runtime, input),
    logger: runtime.logger,
    backgroundTaskControlPort: {
      stopBackgroundTask: runtime.stopBackgroundTask.bind(runtime),
    },
    executionPort: deps.executionPort,
    browserControlPort: browserUseEnabled ? deps.browserControlPort : undefined,
    browserDocumentationRoot: browserUseEnabled
      ? runtime.config.runtimeFeatures?.browserDocumentationRoot
      : undefined,
    fileSystemPort: deps.fileSystemPort,
    httpClientPort: deps.httpClientPort,
    imageProcessorPort: deps.imageProcessorPort,
    // 合并删除旧模型连接时曾漏掉此端口；Read 分页渲染与整份 PDF 页数检查仍依赖宿主注入。
    pdfDocumentPort: deps.pdfDocumentPort,
    resolveAuxiliaryModel: createRuntimeAuxiliaryModelResolver(runtime, deps),
    embeddedSearchBackend: runtime.config.embeddedSearchBackend,
    nativeSearchEnhancementsEnabled: runtime.config.nativeSearchEnhancementsEnabled,
    skillPort: deps.skillPort,
    subagentPort: runtime.subagentPort,
    coordinatorResponsePort: deps.coordinatorResponsePort,
    workflowSubmitPort: deps.workflowSubmitPort,
    workflowEscalatePort: deps.workflowEscalatePort,
    webSearchBudget: deps.webSearchBudget,
    artifactStore: deps.artifactStore,
    sessionControl: sessionControlForRuntime(
      deps.sessionControl,
      runtime.config.taskType,
      runtime.sessionId,
    ),
    automationPort: deps.automationPort,
    offPeakPort: deps.offPeakPort,
    voicePort: runtime.config.taskType === "subagent_child" ? undefined : deps.voicePort,
    speakCadence: runtime.speakCadence,
    antigravityUsagePort: deps.antigravityUsagePort,
    codeSearchPort: deps.codeSearchPort,
    diagnosticsPort: deps.diagnosticsPort,
    topicResourcePort: deps.topicResourcePort,
    pluginDiscoveryPort: deps.pluginDiscoveryPort,
    sessionStore: deps.sessionStore,
    sessionModePort: createRuntimeSessionModePort(runtime),
    workflowPort: deps.workflowPort,
    dynamicWorkflowRunPort: deps.dynamicWorkflowRunPort,
    dynamicWorkflowSnippetPort: deps.dynamicWorkflowSnippetPort,
    modelCatalogPort: deps.modelCatalogPort,
    runtimeTaskRegistry: runtime.runtimeTaskRegistry,
    registerResidencyBlockingWork: (work) => {
      void runtime.trackResidencyBlockingWork(work).catch(() => undefined);
    },
    readFileState: runtime.readFileState,
    codemodeStore: runtime.codemodeStore,
    // 工作流创作工具的技能门（tool/handlers/workflow-skill-gate.ts）：按模型此刻看得见的历史回答
    // 「读过技能没有」。只在会话真有 Skill 工具时给探针——没有 skillPort 的会话装不上那个技能，
    // 门若仍然在场就成了一道谁也过不去的墙。
    ...(deps.skillPort === undefined
      ? {}
      : {
          hasLoadedSkill: (skillName: string) =>
            sessionHasLoadedSkill(runtime.messageHistory.borrowReadOnlyRuntimeEntries(), skillName),
        }),
    subagentBackgroundBashMaxMs:
      runtime.config.taskType === "subagent_child"
        ? normalizeSubagentBackgroundBashMaxMs(runtime.config.subagents?.backgroundBashMaxMs)
        : undefined,
    getBashShellSelection: () => getSessionShellSelectionFromConfig(runtime.config),
    hookRunner,
    getWorkingDirectory: () => runtime.workingDirectory,
    setWorkingDirectory: runtime.setWorkingDirectory.bind(runtime),
    getWorkspaceRoot: () => runtime.workspaceRoot,
    workspaceIdentity: runtime.config.workspaceIdentity?.toString(),
    workspaceKey: runtime.config.workspaceKey,
    remoteSessionId: runtime.config.remoteSessionId,
    clientMode: runtime.config.clientMode,
    deliveryKind: runtime.config.deliveryKind,
    getMemoryRoot: () =>
      deps.memoryRoot ?? resolveEnabledProjectMemoryRoot(runtime.config, runtime.workspaceRoot),
    runtimeScope: runtime.config.taskType === "subagent_child" ? "subagent" : "main",
    permissionTimeoutMs: runtime.config.permissionTimeoutMs,
    sessionId: runtime.sessionId,
    traceContext: runtime.rootTraceContext,
    getMode: () => runtime.config.mode ?? "build",
    maxConcurrency: runtime.config.toolConcurrency?.maxConcurrency,
  });
}

/**
 * 工具内部抽取调用使用的辅助模型（原消费者 ReadSessionContext 已随上游删除，目前无工具读取
 * getAuxiliaryModel，保留供后续抽取类工具复用）：即 Explore 子代理会用的模型。
 * 只有 Explore profile 显式指定了模型时才另建句柄；其余情况返回 undefined，调用方用本轮模型。
 * 规则与验收见 docs/session-context-tool.md「Extraction model」。
 */
export function createRuntimeAuxiliaryModelResolver(
  runtime: AgentRuntimeInternal,
  deps: Pick<AgentRuntimeDeps, "resolveEffectiveModelSelection">,
): ResolveAuxiliaryModel {
  return ({ turnModel, subagentModelOverride }) => {
    // Core Server override 与 off-peak 已决定子任务用哪个模型（均等同本轮执行模型），不另选。
    if (subagentModelOverride) return undefined;
    const offPeak = getOffPeakExecution(runtime);
    if (offPeak && !offPeak.lifecycle.terminal) return undefined;

    const explore = runtime
      .getAgentDefinitions()
      .activeAgents.find((profile) => profile.name === EXPLORE_AGENT_TYPE);
    const requested = explore?.modelSelection;
    if (!requested) return undefined;

    const resolved = deps.resolveEffectiveModelSelection
      ? deps.resolveEffectiveModelSelection({ ...requested })
      : { effectiveSelection: requested };
    const selection = resolved.effectiveSelection;
    if (!selection || resolved.selectionIssue) {
      warnAuxiliaryModelFallback(
        runtime,
        requested,
        resolved.selectionIssue ?? "selection-missing",
      );
      return undefined;
    }
    if (isSameModel(turnModel, selection)) return undefined;

    try {
      return createRuntimeModel(runtime, { selection });
    } catch (error) {
      // 辅助模型构造失败不能让工具失败：退回本轮模型，与未配置 Explore 模型时一致。
      warnAuxiliaryModelFallback(
        runtime,
        selection,
        error instanceof Error ? error.message : String(error),
      );
      return undefined;
    }
  };
}

function isSameModel(
  model: Model | undefined,
  selection: { providerId: string; modelId: string },
): boolean {
  return model?.providerId === selection.providerId && model.modelId === selection.modelId;
}

function warnAuxiliaryModelFallback(
  runtime: AgentRuntimeInternal,
  selection: { providerId: string; modelId: string },
  reason: string,
): void {
  runtime.logger?.warn("Explore model unavailable for auxiliary tool calls; using turn model", {
    ...traceContextToLogContext(runtime.rootTraceContext),
    event: "runtime.auxiliary_model.fallback",
    module: "core.runtime",
    providerId: selection.providerId,
    modelId: selection.modelId,
    reason,
  });
}

function resolveRuntimeBrowserUseEnabled(
  runtime: AgentRuntimeInternal,
  deps: AgentRuntimeDeps,
): boolean {
  return (
    runtime.config.runtimeFeatures?.browserUse === true && deps.browserControlPort !== undefined
  );
}

function shouldEnqueueRuntimeBackgroundTaskNotification(
  runtime: AgentRuntimeInternal,
  input: {
    status: string;
    taskId: string;
    toolName: string;
    traceContext: TraceContext;
  },
): boolean {
  if (runtime.shuttingDown) {
    runtime.logger?.info?.("Suppressed background task notification during runtime shutdown", {
      ...traceContextToLogContext(input.traceContext),
      event: "runtime.background_task_notification.shutdown_suppressed",
      module: "core.runtime",
      taskId: input.taskId,
      taskStatus: input.status,
      toolName: input.toolName,
    });
    return false;
  }
  const registryTask = runtime.runtimeTaskRegistry.get(input.taskId);
  if (
    !shouldSuppressSealedSubagentBashNotification({
      isSubagentChildRuntime: runtime.config.taskType === "subagent_child",
      notificationSealed: runtime.backgroundTaskNotificationsSealed,
      registryTask,
      toolName: input.toolName,
    })
  ) {
    return true;
  }
  runtime.logger?.info?.("Suppressed sealed subagent background Bash notification", {
    ...traceContextToLogContext(input.traceContext),
    event: "runtime.background_task_notification.suppressed",
    module: "core.runtime",
    reason: runtime.backgroundTaskNotificationSealReason,
    taskId: input.taskId,
    taskStatus: input.status,
    toolName: input.toolName,
  });
  return false;
}

function normalizeSubagentBackgroundBashMaxMs(value: number | undefined): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
    return DEFAULT_SUBAGENT_BACKGROUND_BASH_MAX_MS;
  }
  return Math.trunc(value);
}
