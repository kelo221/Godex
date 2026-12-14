import type { ViteUserConfigExport } from "vitest/config";

// 该文件同时作为 worker 的 setup，防止仅启动器使用 Bun 而测试进程切换运行时。
if (!process.versions.bun) throw new Error("Run browser tests with bun --bun vitest");

export default {
  test: {
    include: [
      "packages/browser-commands/{src,test}/**/*.test.ts",
      "apps/zcode-browser-extension/test/**/*.test.ts",
    ],
    setupFiles: ["./apps/zcode-gpui/scripts/vitest.browser.config.ts"],
    // Vite 的模块加载器在 Bun 下可能丢失 zod 的具名导出。让 Bun 直接加载测试源码。
    experimental: { viteModuleRunner: false, nodeLoader: false },
  },
} satisfies ViteUserConfigExport;
