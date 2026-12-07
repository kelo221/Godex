// model-io 启动裁剪的守卫（规格 2026-12-07-storage-retention-and-compaction.md §6，审查 P1-8）。
// 只用临时目录，不碰真实 ~/.zcode。
import { mkdir, mkdtemp, readdir, rm, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { getModelIoDir } from "../src/app/paths.js";
import { runStartupModelIoPrune } from "../src/log-retention.js";

const roots: string[] = [];
afterEach(async () => {
  await Promise.all(roots.splice(0).map((root) => rm(root, { recursive: true, force: true })));
});

const OLD = new Date(Date.UTC(2026, 0, 1));

async function debugDirWithFiles(count: number) {
  const cli = await mkdtemp(join(tmpdir(), "model-io-startup-"));
  roots.push(cli);
  const dir = getModelIoDir(cli, true);
  await mkdir(dir, { recursive: true });
  for (let n = 1; n <= count; n += 1) {
    const path = join(dir, `model-io-sess_${n}.jsonl`);
    await writeFile(path, "{}\n");
    const at = new Date(OLD.getTime() + n * 60_000);
    await utimes(path, at, at);
  }
  return { cli, dir };
}

describe("model-io 启动裁剪", () => {
  it("全量保留开启时什么都不删", async () => {
    const { cli, dir } = await debugDirWithFiles(5);
    expect(
      await runStartupModelIoPrune({ cliStorageRoot: cli, isFullRetentionEnabled: () => true }),
    ).toEqual({ deletedFiles: 0, bytes: 0 });
    expect(await readdir(dir)).toHaveLength(5);
  });

  it("存活驻留会话的文件不删；驻留查询失败时这次不删", async () => {
    const { cli, dir } = await debugDirWithFiles(5);
    expect(
      await runStartupModelIoPrune({
        cliStorageRoot: cli,
        liveSessionIds: async () => {
          throw new Error("database is locked");
        },
      }),
    ).toEqual({ deletedFiles: 0, bytes: 0 });
    const result = await runStartupModelIoPrune({
      cliStorageRoot: cli,
      isFullRetentionEnabled: () => false,
      liveSessionIds: async () => ["sess_1"],
    });
    expect(result.deletedFiles).toBe(1);
    expect((await readdir(dir)).sort()).toEqual([
      "model-io-sess_1.jsonl",
      "model-io-sess_3.jsonl",
      "model-io-sess_4.jsonl",
      "model-io-sess_5.jsonl",
    ]);
  });
});
