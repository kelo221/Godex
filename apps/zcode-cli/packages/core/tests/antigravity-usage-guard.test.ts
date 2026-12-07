import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  AgentErrorCode,
  createSessionId,
  createToolCallId,
  createTraceId,
  createTurnId,
  type AntigravityQuotaCheck,
} from "@zcode/contracts";
import { createExploreSubagentPort } from "../src/subagent/runner.js";
import { agentToolEntry } from "../src/tool/handlers/agent.js";
import {
  antigravityUsageToolEntry,
  formatAntigravityUsageModelContent,
} from "../src/tool/handlers/antigravity-usage.js";
import { createToolRegistry, registerBuiltInTools } from "../src/tool/index.js";

// docs/design/v2/tool/22-antigravity-usage.md：耗尽时启动前失败、偏低时照常运行并附提示。
describe("Agent launch Antigravity quota guard", () => {
  let outputRootDir: string;
  beforeEach(async () => {
    outputRootDir = await mkdtemp(join(tmpdir(), "zcode-quota-guard-"));
  });
  afterEach(async () => {
    await rm(outputRootDir, { recursive: true, force: true });
  });

  function setup(quota: AntigravityQuotaCheck) {
    const events: unknown[] = [];
    let started = 0;
    const port = createExploreSubagentPort({
      outputRootDir,
      createAgentId: () => "quota-agent",
      emitParentEvent: async (event) => {
        events.push(event);
      },
      checkModelQuota: async () => quota,
      runExploreAgent: async () => {
        started += 1;
        return { response: "review done", traceId: createTraceId(), events: [] };
      },
    });
    const sessionId = createSessionId("quota-parent");
    const turnId = createTurnId("quota-turn");
    const request = {
      agentType: "general-purpose",
      description: "review",
      prompt: "review it",
      parentToolCallId: createToolCallId("quota-call"),
      sessionId,
      turnId,
      trace: { traceId: createTraceId(), sessionId, turnId },
      workingDirectory: outputRootDir,
      workspaceRoot: outputRootDir,
    };
    return { port, request, events, started: () => started };
  }

  it("fails before spawn when the group is exhausted", async () => {
    const { port, request, events, started } = setup({
      status: "exhausted",
      group: "Gemini Models",
      bucket: "Weekly Limit Remaining",
      remainingFraction: 0,
      resetsAt: "2026-12-08T07:59:59.000Z",
      message: "Antigravity quota used up: Gemini Models weekly limit remaining is at 0%, resets …",
    });
    const error = await port.launch(request).catch((caught: unknown) => caught);
    expect(error).toBeInstanceOf(Error);
    expect((error as Error).message).toContain("quota used up");
    expect(JSON.stringify(error)).toContain(AgentErrorCode.MODEL_QUOTA_EXHAUSTED);
    expect(started()).toBe(0);
    expect(JSON.stringify(events)).not.toContain('"subagent_spawned"');
  });

  it("runs and attaches the notice when quota is low", async () => {
    const { port, request, started } = setup({
      status: "low",
      group: "Gemini Models",
      bucket: "Weekly Limit Remaining",
      remainingFraction: 0.08,
      message: "Antigravity quota low: Gemini Models weekly limit remaining has 8% left.",
    });
    const output = await port.launch(request);
    expect(started()).toBe(1);
    expect(output.quotaNotice).toContain("8% left");
    const text = String(agentToolEntry.formatModelContent?.(output));
    expect(text).toContain("review done");
    expect(text).toContain("Antigravity quota low");
  });

  it("adds nothing when quota is fine or unknown", async () => {
    for (const status of ["ok", "unknown"] as const) {
      const { port, request } = setup({ status });
      const output = await port.launch(request);
      expect(output.quotaNotice).toBeUndefined();
    }
  });
});

describe("AntigravityUsage tool", () => {
  it("is deferred, read-only and registered only with the port", () => {
    expect(antigravityUsageToolEntry.metadata.shouldDefer).toBe(true);
    expect(antigravityUsageToolEntry.metadata.readOnly).toBe(true);
    expect(antigravityUsageToolEntry.permission.needsApproval).toBe(false);
    const without = createToolRegistry();
    registerBuiltInTools(without, {});
    expect(without.has("AntigravityUsage")).toBe(false);
    const withFlag = createToolRegistry();
    registerBuiltInTools(withFlag, { includeAntigravityUsage: true });
    expect(withFlag.has("AntigravityUsage")).toBe(true);
  });

  it("formats groups, reset times, unused and exhausted buckets", () => {
    const now = Date.parse("2026-12-05T17:47:00Z");
    const text = formatAntigravityUsageModelContent(
      {
        status: "ok",
        report: {
          accountLabel: "Google",
          checkedAt: "2026-12-05T17:47:00.000Z",
          groups: [
            {
              name: "Gemini Models",
              models: ["Gemini 4 Neon"],
              buckets: [
                {
                  id: "gemini-weekly",
                  name: "Weekly Limit Remaining",
                  window: "weekly",
                  remainingFraction: 0,
                  resetsAt: "2026-12-08T07:59:59.000Z",
                },
              ],
            },
            {
              name: "Claude and GPT models",
              models: ["Claude Opus 5.5"],
              buckets: [
                {
                  id: "3p-5h",
                  name: "Five Hour Limit Remaining",
                  window: "5h",
                  remainingFraction: 1,
                },
              ],
            },
          ],
        },
      },
      now,
    );
    expect(text).toContain("Gemini Models (Gemini 4 Neon):");
    expect(text).toContain("0% left, resets 2026-12-08 07:59 UTC (in 2 d 14 h) — EXHAUSTED");
    expect(text).toContain("Five Hour Limit Remaining: 100% left (unused)");
  });

  it("reports why quota is unavailable", () => {
    expect(
      formatAntigravityUsageModelContent({ status: "unavailable", reason: "not signed in" }),
    ).toBe("Antigravity quota is not available: not signed in");
  });
});
