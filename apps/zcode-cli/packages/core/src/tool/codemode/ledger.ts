// ============================================================
// codemode call ledger + tool-name alias prelude
// ============================================================
// 修复原因：脚本中途抛错时输出只有最后的错误，之前已成功的嵌套调用（例如已写盘的 Edit）没有任何记录，
// 模型分不清哪些已生效，会重跑并重复修改。pi 的 `CodemodeCall` 只有名字/状态/耗时，所以 handler
// 自己记录每次调用的关键参数与结果摘要。见 docs/design/v2/tool/21-codemode.md「调用清单」。

import { redactSecretText } from "../../secrets/secret-vault.js";

/**
 * 修复原因：外层 Host 可能把工具改名后交给模型（如 `mcp__select_sight__gossip_Edit`，前缀里夹着每个工具
 * 不同的随机词），模型照说明写 `tools.<暴露名>`，而沙箱里只有注册名，于是报 "does not exist"。
 * GCode 不知道外层名字，只能按后缀解析：不存在的 `tools.<x>` 取 `x` 以 `_<name>` 结尾的最长注册名。
 * 脚本被包成 `(async (tools, console) => {…})`，这里给参数重新赋值；不含换行，脚本行号不变。
 */
export const CODEMODE_TOOL_ALIAS_PRELUDE =
  'tools = new Proxy(tools, { get(target, key, receiver) { if (typeof key === "string" && !(key in target)) { let hit; for (const { name } of ALL_TOOLS) if (key.endsWith("_" + name) && (!hit || name.length > hit.length)) hit = name; if (hit !== undefined) return target[hit]; } return Reflect.get(target, key, receiver); } });';

const KEY_ARG_NAMES = [
  "file_path",
  "path",
  "notebook_path",
  "command",
  "pattern",
  "query",
  "url",
  "name",
] as const;
const MAX_ARG_CHARS = 80;
const MAX_SUMMARY_CHARS = 120;
const MAX_LEDGER_LINES = 100;

type LedgerStatus = "running" | "ok" | "error";

interface LedgerEntry {
  name: string;
  args: string;
  status: LedgerStatus;
  /** 错误的完整 message，用于和脚本错误比对。 */
  errorMessage?: string;
  summary: string;
}

function clip(text: string, max: number): string {
  const line = text.replace(/\s+/gu, " ").trim();
  return line.length > max ? `${line.slice(0, max - 1)}…` : line;
}

function describeArgs(args: unknown): string {
  if (!args || typeof args !== "object" || Array.isArray(args)) return "";
  const record = args as Record<string, unknown>;
  const key =
    KEY_ARG_NAMES.find((candidate) => typeof record[candidate] === "string") ??
    Object.keys(record).find((candidate) => typeof record[candidate] === "string");
  if (!key) return "";
  return `${key}=${JSON.stringify(clip(String(record[key]), MAX_ARG_CHARS))}`;
}

function summarizeValue(value: unknown): string {
  if (typeof value === "string") return clip(value, MAX_SUMMARY_CHARS);
  if (Array.isArray(value)) {
    const first = value.find(
      (item): item is { type: "text"; text: string } =>
        typeof item === "object" && item !== null && (item as { type?: unknown }).type === "text",
    );
    return first ? clip(first.text, MAX_SUMMARY_CHARS) : `${value.length} content blocks`;
  }
  try {
    return clip(JSON.stringify(value) ?? String(value), MAX_SUMMARY_CHARS);
  } catch {
    return clip(String(value), MAX_SUMMARY_CHARS);
  }
}

export class CodemodeCallLedger {
  private readonly entries: LedgerEntry[] = [];

  get size(): number {
    return this.entries.length;
  }

  /** 包住一次嵌套调用：开始时登记，结束时记下 ok/error 与摘要；原样返回或重新抛出。 */
  async track<T>(name: string, args: unknown, run: () => Promise<T>): Promise<T> {
    const entry: LedgerEntry = { name, args: describeArgs(args), status: "running", summary: "" };
    this.entries.push(entry);
    try {
      const value = await run();
      entry.status = "ok";
      entry.summary = summarizeValue(value);
      return value;
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      entry.status = "error";
      entry.errorMessage = message;
      entry.summary = clip(message, MAX_SUMMARY_CHARS);
      throw error;
    }
  }

  /**
   * `scriptErrorMessage`：脚本失败时的错误信息；与之相同的最后一次失败调用标为让脚本停下的调用。
   */
  format(scriptErrorMessage?: string): string {
    const stoppedAt =
      scriptErrorMessage === undefined
        ? -1
        : this.entries.findLastIndex(
            (entry) => entry.status === "error" && entry.errorMessage === scriptErrorMessage,
          );
    const counts = { ok: 0, error: 0, unfinished: 0 };
    for (const entry of this.entries) {
      if (entry.status === "running") counts.unfinished += 1;
      else counts[entry.status] += 1;
    }
    const tally = [
      `${counts.ok} ok`,
      ...(counts.error > 0 ? [`${counts.error} failed`] : []),
      ...(counts.unfinished > 0 ? [`${counts.unfinished} unfinished`] : []),
    ].join(", ");
    const header =
      scriptErrorMessage === undefined
        ? `Tool calls (${tally}):`
        : `Tool calls before the script stopped (${tally}; calls that succeeded were applied and not rolled back):`;
    const lines = this.entries.slice(0, MAX_LEDGER_LINES).map((entry, index) => {
      const status = entry.status === "running" ? "unfinished" : entry.status;
      const target = entry.args ? ` ${entry.args}` : "";
      const summary =
        entry.status === "running"
          ? "cancelled when the script ended; may have been applied"
          : entry.summary;
      const marker = index === stoppedAt ? "  <- this error stopped the script" : "";
      return redactSecretText(
        `${index + 1}. [${status}] ${entry.name}${target}${summary ? ` -> ${summary}` : ""}${marker}`,
      );
    });
    if (this.entries.length > MAX_LEDGER_LINES) {
      lines.push(`... ${this.entries.length - MAX_LEDGER_LINES} more calls not listed`);
    }
    return [header, ...lines].join("\n");
  }
}
