// Standalone desktop index worker. Only the parent supplies the workspace.
import { loadFffCodeSearchEngine } from "@zcode/adapters/code-search";
import { findFilesToolEntry, searchCodeToolEntry } from "@zcode/core/code-search";
import { diagnose } from "./godex-diagnostics.mjs";
import { createInterface } from "node:readline";

const tools = new Map([findFilesToolEntry, searchCodeToolEntry].map((t) => [t.metadata.name, t]));
export async function openSearch(root) {
  const adapter = await loadFffCodeSearchEngine();
  if (!adapter.ok) throw new Error("FFF library unavailable");
  const engine = await adapter.open(root);
  const codeSearchPort = {
    findFiles: async (request) => engine.find(request),
    searchCode: async (request) => engine.search(request),
  };
  return {
    close: () => engine.destroy(),
    async call(name, args) {
      if (name === "Diagnostics" || name === "ProjectDiagnostics")
        return diagnose(root, args, name === "ProjectDiagnostics");
      const tool = tools.get(name);
      if (!tool || !tool.runtimeInputSchema.safeParse(args).success)
        return { ok: false, text: "Invalid FFF tool or input." };
      const result = await tool.handler(args, { codeSearchPort });
      if (typeof result.text !== "string")
        return { ok: false, text: result.message ?? "Search unavailable." };
      const bytes = Buffer.from(result.text);
      const text =
        bytes.length <= 20000
          ? result.text
          : bytes.subarray(0, 19800).toString() +
            "\nTruncated. Narrow the search or reduce maxResults.";
      return { ok: true, text };
    },
  };
}

if (process.argv[2] === "--stdio") {
  const search = await openSearch(process.argv[3]);
  try {
    for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
      let reply;
      try {
        const { name, args } = JSON.parse(line);
        reply = await search.call(name, args);
      } catch {
        reply = { ok: false, text: "FFF request failed." };
      }
      process.stdout.write(JSON.stringify(reply) + "\n");
    }
  } finally {
    search.close();
  }
}
