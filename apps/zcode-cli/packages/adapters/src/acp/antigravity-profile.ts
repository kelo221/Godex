// Antigravity（agy acp）账号 profile 与启动参数。
// 约束与实测依据见 docs/plans/2026-11-16-antigravity-acp-accounts-plan.md §0：
// --gemini-dir 隔离文件，但 Google 登录存在系统凭据库的共享条目里，所以同机只允许一个
// Google 登录账号；Key 类账号靠 settings.json 的 auth.type + 环境变量隔离。

import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { access, mkdir, writeFile } from "node:fs/promises";
import { delimiter, join } from "node:path";

export type AntigravityAuthMethod =
  | "oauth-personal"
  | "oauth-business"
  | "gemini-api-key"
  | "agent-platform";

export interface AntigravityAccountAuth {
  readonly authMethod: AntigravityAuthMethod;
  readonly gcpProject?: string;
  readonly gcpLocation?: string;
}

export const ANTIGRAVITY_APP_DATA_DIR = "antigravity-acp";
export const ANTIGRAVITY_SIGN_IN_PREFIX =
  "Open the following link to authenticate the ACP server: ";

/** 共享 Google 登录的方法；同机最多一个账号使用。 */
export function antigravityUsesGoogleLogin(method: AntigravityAuthMethod): boolean {
  return method === "oauth-personal" || method === "oauth-business";
}

/** 账号的鉴权配置缺什么；null = 可以启动。 */
export function antigravityAuthIssue(
  auth: AntigravityAccountAuth,
  hasApiKey: boolean,
): string | null {
  switch (auth.authMethod) {
    case "oauth-personal":
      return null;
    case "oauth-business":
      return auth.gcpProject && auth.gcpLocation
        ? null
        : "Gemini Enterprise needs a GCP project and location.";
    case "gemini-api-key":
      return hasApiKey ? null : "Enter a Gemini API key.";
    case "agent-platform":
      return hasApiKey || (auth.gcpProject && auth.gcpLocation)
        ? null
        : "Agent Platform needs an API key, or a GCP project and location.";
  }
}

/** 哈希账号 id：大小写不敏感的文件系统上也不会撞目录，且 id 不进路径。 */
export function antigravityProfileDir(root: string, accountId: string): string {
  const key = createHash("sha256").update(accountId).digest("hex").slice(0, 32);
  return join(root, "profiles", key);
}

/**
 * 继承环境里会改变 agy 鉴权方式或项目归属的变量一律剔除，再只放回本账号的凭据；
 * 否则用户 shell 里的 GEMINI_API_KEY 会让所有账号悄悄变成同一个 Key。
 */
const REMOVED_ENV_KEYS = new Set([
  "GEMINI_API_KEY",
  "GOOGLE_API_KEY",
  "GOOGLE_APPLICATION_CREDENTIALS",
  "GOOGLE_CLOUD_PROJECT",
  "GOOGLE_CLOUD_LOCATION",
  "GOOGLE_CLOUD_QUOTA_PROJECT",
  "GOOGLE_GENAI_USE_VERTEXAI",
  "GCLOUD_PROJECT",
  "CLOUDSDK_CORE_PROJECT",
  "GEMINI_HOME",
  "AGY_ACCOUNT",
  "ELECTRON_RUN_AS_NODE",
  "BUN_BE_BUN",
]);

export interface AntigravityLaunchInput {
  readonly executable: string;
  readonly profileDir: string;
  readonly auth: AntigravityAccountAuth;
  readonly apiKey?: string;
  readonly baseEnv: NodeJS.ProcessEnv;
  /** 计划模式等只读用途：agy 的终端沙箱。 */
  readonly sandbox?: boolean;
}

export interface AntigravityLaunch {
  readonly command: string;
  readonly args: string[];
  readonly env: NodeJS.ProcessEnv;
}

export function buildAntigravityLaunch(input: AntigravityLaunchInput): AntigravityLaunch {
  const env: NodeJS.ProcessEnv = {};
  for (const [key, value] of Object.entries(input.baseEnv)) {
    // Windows 环境变量名大小写不敏感，别名也要剔除。
    if (!REMOVED_ENV_KEYS.has(key.toUpperCase())) env[key] = value;
  }
  if (input.apiKey && input.auth.authMethod === "gemini-api-key") env.GEMINI_API_KEY = input.apiKey;
  if (input.apiKey && input.auth.authMethod === "agent-platform") env.GOOGLE_API_KEY = input.apiKey;
  env.GEMINI_HOME = input.profileDir;
  return {
    command: input.executable,
    args: [
      "acp",
      "--gemini-dir",
      input.profileDir,
      // agy 把它拼在 gemini-dir 下面，即使传绝对路径。
      "--app-data-dir",
      ANTIGRAVITY_APP_DATA_DIR,
      "--disable-telemetry",
      ...(input.sandbox ? ["--sandbox"] : []),
    ],
    env,
  };
}

/** 写 profile 的 settings.json；auth.type 让 agy 用指定方式登录而不是回落到共享 Google 登录。 */
export async function prepareAntigravityProfile(
  profileDir: string,
  auth: AntigravityAccountAuth,
): Promise<void> {
  const appDir = join(profileDir, ANTIGRAVITY_APP_DATA_DIR);
  await mkdir(appDir, { recursive: true, mode: 0o700 });
  const gcp = {
    ...(auth.gcpProject ? { project: auth.gcpProject } : {}),
    ...(auth.gcpLocation ? { location: auth.gcpLocation } : {}),
  };
  const settings = {
    auth: { type: auth.authMethod },
    ...(Object.keys(gcp).length > 0 ? { gcp } : {}),
  };
  await writeFile(join(appDir, "settings.json"), `${JSON.stringify(settings, null, 2)}\n`, {
    mode: 0o600,
  });
}

/** 从 agy 的 stdout 行里取 Google 登录链接；只接受 accounts.google.com。 */
export function parseAntigravitySignInUrl(line: string): string | undefined {
  if (!line.startsWith(ANTIGRAVITY_SIGN_IN_PREFIX)) return undefined;
  const raw = line.slice(ANTIGRAVITY_SIGN_IN_PREFIX.length).trim();
  try {
    const url = new URL(raw);
    return url.protocol === "https:" && url.hostname === "accounts.google.com" ? raw : undefined;
  } catch {
    return undefined;
  }
}

/** PATH 里的 agy，或官方安装位置（Windows %LOCALAPPDATA%\agy\bin，其他 ~/.local/bin）。 */
export async function resolveAntigravityExecutable(
  env: NodeJS.ProcessEnv,
  platform: NodeJS.Platform = process.platform,
): Promise<string | undefined> {
  // 只认原生可执行文件：probe 用 execFile 直接启动，不经 shell。
  const names = platform === "win32" ? ["agy.exe"] : ["agy"];
  const pathValue = env.PATH ?? env.Path ?? "";
  const candidates = pathValue
    .split(platform === "win32" ? ";" : delimiter)
    .filter(Boolean)
    .flatMap((dir) => names.map((name) => join(dir, name)));
  if (platform === "win32" && env.LOCALAPPDATA) {
    candidates.push(join(env.LOCALAPPDATA, "agy", "bin", "agy.exe"));
  } else if (env.HOME) {
    candidates.push(join(env.HOME, ".local", "bin", "agy"));
  }
  for (const candidate of candidates) {
    if (
      await access(candidate).then(
        () => true,
        () => false,
      )
    ) {
      return candidate;
    }
  }
  return undefined;
}

export interface AntigravityCliProbe {
  readonly status: "ready" | "unsupported";
  readonly version?: string;
  readonly message?: string;
}

/** 版本号 + 是否支持多账号所需的 --gemini-dir / --app-data-dir。 */
export async function probeAntigravityCli(executable: string): Promise<AntigravityCliProbe> {
  const run = (args: string[]) =>
    new Promise<string>((resolve) => {
      execFile(executable, args, { timeout: 30_000, windowsHide: true }, (_error, stdout, stderr) =>
        resolve(`${stdout}\n${stderr}`),
      );
    });
  const [versionText, helpText] = await Promise.all([run(["--version"]), run(["acp", "--help"])]);
  const version = /\d+\.\d+\.\d+/.exec(versionText)?.[0];
  if (!helpText.includes("--gemini-dir") || !helpText.includes("--app-data-dir")) {
    return {
      status: "unsupported",
      ...(version ? { version } : {}),
      message: "This agy version has no --gemini-dir / --app-data-dir; update Antigravity CLI.",
    };
  }
  return { status: "ready", ...(version ? { version } : {}) };
}
