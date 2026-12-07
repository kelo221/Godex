// 借用 store 的 App 也登记会话驻留，关闭时释放（审查 P2-12；规格 2026-12-07-storage-retention-and-compaction.md §3）。
// 原先只有自带 store 的 App 登记，借用协议服务 store 的 App 对保留期清理与压缩不可见。
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { createSqliteSessionStore } from "@zcode/adapters/storage";
import { createSessionId } from "@zcode/contracts";
import { createRegistryBackedTestApp } from "./helpers/registry-backed-test-app.js";

describe("App 会话驻留", () => {
  it("借用的 store 也登记驻留；与另一持有者叠加时关闭 App 只释放自己那一份", async () => {
    const root = await mkdtemp(join(tmpdir(), "app-runtime-presence-"));
    const store = await createSqliteSessionStore({ dbPath: join(root, "sessions.sqlite") });
    try {
      const sessionId = createSessionId("app-presence");
      // 模拟协议服务 materializeSessionRecord 先登记的那一份。
      await store.registerSessionRuntime(sessionId);
      const app = await createRegistryBackedTestApp({
        env: {},
        skipUserConfig: true,
        sessionId,
        sessionStore: store,
        runtimeConfig: { workingDirectory: process.cwd() },
      });
      expect(await store.listLiveRuntimeSessionIds()).toEqual([sessionId]);
      await app.close?.();
      // 协议服务那一份仍在：store 未关闭，驻留行保留。
      expect(await store.listLiveRuntimeSessionIds()).toEqual([sessionId]);
      await store.unregisterSessionRuntime(sessionId);
      expect(await store.listLiveRuntimeSessionIds()).toEqual([]);

      const own = await createRegistryBackedTestApp({
        env: {},
        skipUserConfig: true,
        sessionId: createSessionId("app-presence-2"),
        sessionStore: store,
        runtimeConfig: { workingDirectory: process.cwd() },
      });
      expect(await store.listLiveRuntimeSessionIds()).toHaveLength(1);
      await own.close?.();
      expect(await store.listLiveRuntimeSessionIds()).toEqual([]);
    } finally {
      store.close();
      await rm(root, { recursive: true, force: true });
    }
    // 两次完整创建 App 在冷启动（与其它测试文件并行）时可超过默认 5 s，实测单跑 1.4–2.4 s；
    // 放宽超时只为避免误报，不掩盖同步问题（断言都在 await 之后）。
  }, 30_000);
});
