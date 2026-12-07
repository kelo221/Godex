import { homedir } from "node:os";
import { basename, join } from "node:path";

export function getDefaultSessionDbPath(): string {
  return join(homedir(), ".zcode", "cli", "db", "db.sqlite");
}

/**
 * `storage.dir` → CLI 存储根（`<dir>/cli`，或 dir 本身已是 `cli`）。
 * 唯一定义：bootstrap 的 `getCliStorageRoot` 重导出这里，一次性存储维护命令也用它定位会话文件。
 */
export function getCliStorageRoot(storageRoot: string): string {
  return basename(storageRoot) === "cli" ? storageRoot : join(storageRoot, "cli");
}
