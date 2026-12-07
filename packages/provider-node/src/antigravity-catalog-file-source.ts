// services 宿主的 Antigravity Provider 来源：只读 CLI 进程写下的 accounts.json + catalog.json。
//
// 为什么需要：设置页和子 agent 选择器走 services 宿主的 Registry（model-selection.getView），
// 它和 CLI 进程的 Registry 是两个实例。之前只有 CLI 那边发布 antigravity，选择器里就看不到。
// 写入者仍只有 CLI 进程（AntigravityRuntime / AntigravityAccountService），这里从不写文件。
//
// 事件顺序：CLI 写 catalog.json / accounts.json → watchFile 发现 stat 变化 → onDidChange
//   → Registry 重读 → revision（文件内容哈希）不同才重新发布。

import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import { unwatchFile, watchFile, type Stats } from "node:fs";
import { join } from "node:path";
import {
  createAntigravityProviders,
  parseAntigravityModelCatalog,
  type ExternalProviderSnapshot,
  type ProviderSource,
} from "@zcode/provider";

export interface AntigravityCatalogFileSourceOptions {
  /** `<dataBaseDir>/.zcode/v2/antigravity`，与 CLI 的 AntigravityRuntime.root 相同。 */
  readonly root: string;
  /** 文件变化轮询间隔；目录可能还不存在，所以用 stat 轮询而不是目录 watch。 */
  readonly pollIntervalMs?: number;
}

export interface AntigravityCatalogFileSource extends ProviderSource<ExternalProviderSnapshot> {
  dispose(): void;
}

export function createAntigravityCatalogFileSource(
  options: AntigravityCatalogFileSourceOptions,
): AntigravityCatalogFileSource {
  const files = [join(options.root, "accounts.json"), join(options.root, "catalog.json")];
  const interval = options.pollIntervalMs ?? 1000;
  const listeners = new Set<(reason: string) => void>();
  const onStat = (current: Stats, previous: Stats) => {
    if (current.mtimeMs === previous.mtimeMs && current.size === previous.size) return;
    for (const listener of listeners) listener("antigravity-files");
  };
  const stopWatching = () => {
    for (const file of files) unwatchFile(file, onStat);
  };

  return {
    async read() {
      const [accountsText, catalogText] = await Promise.all(files.map(readOptional));
      const revision = createHash("sha256")
        .update(accountsText ?? "")
        .update("\0")
        .update(catalogText ?? "")
        .digest("hex")
        .slice(0, 16);
      // 与 CLI 一致：没有账号时撤下模型（账号表是唯一事实）。
      if (!hasAccounts(accountsText)) return { revision, providers: [] };
      return {
        revision,
        providers: createAntigravityProviders(parseAntigravityModelCatalog(parseJson(catalogText))),
      };
    },
    onDidChange(listener) {
      if (listeners.size === 0) {
        // persistent: false —— 不因为轮询让进程无法退出。
        for (const file of files) watchFile(file, { interval, persistent: false }, onStat);
      }
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
        if (listeners.size === 0) stopWatching();
      };
    },
    dispose() {
      listeners.clear();
      stopWatching();
    },
  };
}

async function readOptional(file: string): Promise<string | undefined> {
  try {
    return await readFile(file, "utf8");
  } catch {
    return undefined;
  }
}

function parseJson(text: string | undefined): unknown {
  if (!text) return undefined;
  try {
    return JSON.parse(text);
  } catch {
    // CLI 用临时文件 + rename 原子写入，正常不会读到半截；坏文件当作没有目录。
    return undefined;
  }
}

function hasAccounts(text: string | undefined): boolean {
  const parsed = parseJson(text) as { accounts?: unknown } | undefined;
  return Array.isArray(parsed?.accounts) && parsed.accounts.length > 0;
}
