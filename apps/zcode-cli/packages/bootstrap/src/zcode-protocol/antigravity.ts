import { homedir } from "node:os";
import { join } from "node:path";
import { createSharedZCodeCredentialStore } from "@zcode/adapters/auth";
import {
  zcodeAntigravityAccountParamsSchema,
  zcodeAntigravityMutateParamsSchema,
  zcodeAntigravityReadParamsSchema,
  zcodeAntigravitySignInCancelParamsSchema,
  zcodeAntigravitySignInCompleteParamsSchema,
  zcodeProtocolNotifications,
  type ZCodeAntigravityMutateResult,
  type ZCodeAntigravitySignInStartResult,
  type ZCodeAntigravityViewResult,
} from "@zcode/shared";
import {
  AntigravityAccountError,
  AntigravityAccountService,
} from "../antigravity/antigravity-accounts.js";
import {
  parseParams,
  ProtocolRequestError,
  type ZCodeProtocolAgentServerContext,
} from "./server-types.js";

// GPUI 专属 Antigravity 账号协议（docs/plans/2026-11-16-antigravity-acp-accounts-plan.md「Protocol」）。
const ACCOUNT_ERROR = -32030;

/** 进程级单例：首个 antigravity/* 请求时取得，进程退出时回收登录用的 agy。 */
export function antigravityAccounts(
  context: ZCodeProtocolAgentServerContext,
): AntigravityAccountService {
  if (context.antigravity) return context.antigravity;
  const runtime = context.deps.antigravity;
  if (runtime) {
    // 回合与设置页必须是同一个账号服务：账号表与"当前使用的账号"只有一个所有者。
    runtime.onViewChanged((view) =>
      context.notify({ method: zcodeProtocolNotifications.antigravityChanged, params: { view } }),
    );
    context.antigravity = runtime.accounts;
    return context.antigravity;
  }
  const env = context.deps.env ?? process.env;
  context.antigravity ??= new AntigravityAccountService({
    root: join(env.ZCODE_DATA_BASE_DIR?.trim() || homedir(), ".zcode", "v2", "antigravity"),
    env,
    credentials: createSharedZCodeCredentialStore({ env: { ...env } }),
    clientInfo: { name: "GCode", version: context.deps.version ?? "0.0.0" },
    onChanged: (view) =>
      context.notify({ method: zcodeProtocolNotifications.antigravityChanged, params: { view } }),
    logger: context.logger,
  });
  return context.antigravity;
}

async function run<T>(task: () => Promise<T>): Promise<T> {
  try {
    return await task();
  } catch (error) {
    // 账号规则类错误原样给 UI 展示；其余错误保持原状交给通用错误路径。
    if (error instanceof AntigravityAccountError) {
      throw new ProtocolRequestError(ACCOUNT_ERROR, error.message);
    }
    throw error;
  }
}

export function readAntigravity(
  context: ZCodeProtocolAgentServerContext,
  rawParams: unknown,
): Promise<ZCodeAntigravityViewResult> {
  const params = parseParams(zcodeAntigravityReadParamsSchema, rawParams ?? {});
  return run(async () => {
    const view = await antigravityAccounts(context).read(params.refresh);
    // 刷新按钮也重读当前账号的模型列表（后台进行，结果经 Registry 发布）。
    if (params.refresh) void context.deps.antigravity?.ensureCatalog(true);
    return { view };
  });
}

export function mutateAntigravity(
  context: ZCodeProtocolAgentServerContext,
  rawParams: unknown,
): Promise<ZCodeAntigravityMutateResult> {
  const { operation } = parseParams(zcodeAntigravityMutateParamsSchema, rawParams);
  return run(() => antigravityAccounts(context).mutate(operation));
}

export function startAntigravitySignIn(
  context: ZCodeProtocolAgentServerContext,
  rawParams: unknown,
): Promise<ZCodeAntigravitySignInStartResult> {
  const { accountId } = parseParams(zcodeAntigravityAccountParamsSchema, rawParams);
  return run(() => antigravityAccounts(context).signInStart(accountId));
}

export function completeAntigravitySignIn(
  context: ZCodeProtocolAgentServerContext,
  rawParams: unknown,
): Promise<ZCodeAntigravityViewResult> {
  const params = parseParams(zcodeAntigravitySignInCompleteParamsSchema, rawParams);
  return run(async () => ({
    view: await antigravityAccounts(context).signInComplete(params.flowId, params.callbackUrl),
  }));
}

export function cancelAntigravitySignIn(
  context: ZCodeProtocolAgentServerContext,
  rawParams: unknown,
): Promise<ZCodeAntigravityViewResult> {
  const { flowId } = parseParams(zcodeAntigravitySignInCancelParamsSchema, rawParams);
  return run(async () => ({ view: await antigravityAccounts(context).signInCancel(flowId) }));
}

export function signOutAntigravity(
  context: ZCodeProtocolAgentServerContext,
  rawParams: unknown,
): Promise<ZCodeAntigravityViewResult> {
  const { accountId } = parseParams(zcodeAntigravityAccountParamsSchema, rawParams);
  return run(async () => ({ view: await antigravityAccounts(context).signOut(accountId) }));
}
