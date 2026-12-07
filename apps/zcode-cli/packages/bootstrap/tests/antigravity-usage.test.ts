import { describe, expect, it } from "vitest";
import type { AntigravityAccountLaunch } from "@zcode/adapters/acp";
import {
  AntigravityUsageReader,
  decideQuota,
  findGroup,
  parseAgyUsage,
} from "../src/antigravity/antigravity-usage.js";

// agy 1.5.25 `agy usage --json` 的真实输出（2026-12-05，节选）。
function agyUsageJson(geminiWeekly: number): string {
  return JSON.stringify({
    conversation_id: "",
    status: "SUCCESS",
    response: "…",
    command: {
      name: "usage",
      data: {
        groups: [
          {
            name: "Gemini Models",
            description:
              "Models within this group: Gemini 4 Neon, Gemini 4 Carbon, Gemini 4 Hydrogen, Orchestrator (Neon), Orchestrator (Carbon), Orchestrator (Argon)",
            buckets: [
              {
                id: "gemini-weekly",
                name: "Weekly Limit Remaining",
                window: "weekly",
                remaining_fraction: geminiWeekly,
                reset_time: "2026-12-08T07:59:59Z",
              },
              {
                id: "gemini-5h",
                name: "Five Hour Limit Remaining",
                window: "5h",
                remaining_fraction: 0.9739289283752441,
                reset_time: "2026-12-05T20:33:07Z",
              },
            ],
          },
          {
            name: "Claude and GPT models",
            description: "Models within this group: Claude Opus 5.5, Claude Sonnet 5.5",
            buckets: [
              {
                id: "3p-weekly",
                name: "Weekly Limit Remaining",
                window: "weekly",
                remaining_fraction: 1,
                reset_time: "1970-01-01T00:00:00Z",
              },
            ],
          },
        ],
      },
    },
  });
}

const NOW = Date.parse("2026-12-05T17:47:00Z");

function account(overrides: Partial<AntigravityAccountLaunch> = {}): AntigravityAccountLaunch {
  return {
    accountId: "acc_1",
    label: "Google",
    profileDir: "/profiles/acc_1",
    usesGoogleLogin: true,
    launch: async () => ({
      command: "agy",
      args: ["acp"],
      env: { GEMINI_HOME: "/profiles/acc_1" },
    }),
    ...overrides,
  };
}

function reader(options: {
  stdout?: () => string;
  account?: () => Promise<AntigravityAccountLaunch>;
  now?: () => number;
}) {
  const calls: { command: string; args: string[]; env: NodeJS.ProcessEnv }[] = [];
  const instance = new AntigravityUsageReader({
    resolveAccount: options.account ?? (async () => account()),
    resolveModelName: async (id) => ({ "gemini-pro-orchestrator-neon": "Orchestrator (Neon)" })[id],
    run: async (command, args, env) => {
      calls.push({ command, args, env });
      return (options.stdout ?? (() => agyUsageJson(0.16)))();
    },
    now: options.now ?? (() => NOW),
  });
  return { instance, calls };
}

describe("parseAgyUsage", () => {
  it("reads groups, model names and buckets; 1970 means no reset", () => {
    const parsed = parseAgyUsage(agyUsageJson(0.16));
    if ("error" in parsed) throw new Error(parsed.error);
    expect(parsed.groups.map((group) => group.name)).toEqual([
      "Gemini Models",
      "Claude and GPT models",
    ]);
    expect(parsed.groups[0]!.models).toContain("Orchestrator (Argon)");
    expect(parsed.groups[0]!.buckets[0]).toMatchObject({
      window: "weekly",
      remainingFraction: 0.16,
      resetsAt: "2026-12-08T07:59:59.000Z",
    });
    expect(parsed.groups[1]!.buckets[0]!.resetsAt).toBeUndefined();
  });

  it("reports agy errors and non-JSON output", () => {
    expect(parseAgyUsage('{"status":"ERROR","error":"not signed in"}')).toEqual({
      error: "agy usage: not signed in",
    });
    expect(parseAgyUsage("hello")).toEqual({ error: "agy usage printed no JSON." });
    expect("groups" in parseAgyUsage(`Update available\n${agyUsageJson(1)}`)).toBe(true);
  });
});

describe("findGroup / decideQuota", () => {
  const parsed = parseAgyUsage(agyUsageJson(0)) as { groups: Parameters<typeof findGroup>[0] };

  it("matches catalog ids to agy display names", () => {
    expect(findGroup(parsed.groups, "gemini-4-neon", undefined)?.name).toBe("Gemini Models");
    expect(findGroup(parsed.groups, "claude-opus-5-5", undefined)?.name).toBe(
      "Claude and GPT models",
    );
    expect(
      findGroup(parsed.groups, "gemini-pro-orchestrator-neon", "Orchestrator (Neon)")?.name,
    ).toBe("Gemini Models");
    expect(findGroup(parsed.groups, "unknown-model", undefined)).toBeUndefined();
  });

  it("blocks at 0% with the reset time, warns under 10%", () => {
    const exhausted = decideQuota(parsed.groups[0]!, NOW);
    expect(exhausted).toMatchObject({ status: "exhausted", resetsAt: "2026-12-08T07:59:59.000Z" });
    expect(exhausted.status === "exhausted" && exhausted.message).toContain(
      "resets 2026-12-08 07:59 UTC (in 2 d 14 h)",
    );
    const low = parseAgyUsage(agyUsageJson(0.08)) as typeof parsed;
    const lowCheck = decideQuota(low.groups[0]!, NOW);
    expect(lowCheck.status).toBe("low");
    expect(lowCheck.status === "low" && lowCheck.message).toContain("8% left");
    const fine = parseAgyUsage(agyUsageJson(0.5)) as typeof parsed;
    expect(decideQuota(fine.groups[0]!, NOW)).toEqual({ status: "ok" });
  });
});

describe("AntigravityUsageReader", () => {
  it("runs agy usage with the account env and caches for 60 s", async () => {
    let now = NOW;
    const { instance, calls } = reader({ now: () => now });
    expect((await instance.read()).status).toBe("ok");
    await instance.read();
    expect(calls).toHaveLength(1);
    expect(calls[0]).toMatchObject({
      args: ["usage", "--json"],
      env: { GEMINI_HOME: "/profiles/acc_1" },
    });
    await instance.read({ refresh: true });
    expect(calls).toHaveLength(2);
    now += 61_000;
    await instance.read();
    expect(calls).toHaveLength(3);
  });

  it("shares one agy run between parallel callers", async () => {
    const { instance, calls } = reader({});
    await Promise.all([instance.read(), instance.read(), instance.read()]);
    expect(calls).toHaveLength(1);
  });

  it("does not run agy for key accounts or signed-out accounts", async () => {
    const key = reader({ account: async () => account({ usesGoogleLogin: false }) });
    const keyResult = await key.instance.read();
    expect(keyResult.status).toBe("unavailable");
    expect(key.calls).toHaveLength(0);

    const signedOut = reader({
      account: async () => {
        throw new Error('Antigravity account "Google" is not signed in.');
      },
    });
    expect(await signedOut.instance.read()).toEqual({
      status: "unavailable",
      reason: 'Antigravity account "Google" is not signed in.',
    });
    expect(signedOut.calls).toHaveLength(0);
  });

  it("check: exhausted for antigravity models, unknown otherwise and on failure", async () => {
    const empty = reader({ stdout: () => agyUsageJson(0) });
    expect(
      (await empty.instance.check({ providerId: "antigravity", modelId: "gemini-4-neon" })).status,
    ).toBe("exhausted");
    expect(
      (await empty.instance.check({ providerId: "antigravity", modelId: "claude-opus-5-5" }))
        .status,
    ).toBe("ok");
    expect(
      (await empty.instance.check({ providerId: "anthropic", modelId: "gemini-4-neon" })).status,
    ).toBe("unknown");

    const broken = reader({ stdout: () => "garbage" });
    expect(
      (await broken.instance.check({ providerId: "antigravity", modelId: "gemini-4-neon" })).status,
    ).toBe("unknown");
  });
});
