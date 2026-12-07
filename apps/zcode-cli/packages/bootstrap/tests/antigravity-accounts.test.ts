import { existsSync } from "node:fs";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { AcpAgentConnection, antigravityProfileDir } from "@zcode/adapters/acp";
import type { ZCodeAntigravityView } from "@zcode/shared";
import {
  AntigravityAccountError,
  AntigravityAccountService,
} from "../src/antigravity/antigravity-accounts.js";

const FIXTURE = join(__dirname, "..", "..", "adapters", "tests", "fixtures", "fake-acp-agent.mjs");

let root: string;
let services: AntigravityAccountService[];

beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), "gcode-antigravity-"));
  services = [];
});

afterEach(async () => {
  await Promise.all(services.map((service) => service.dispose()));
  await rm(root, { recursive: true, force: true });
});

function setup(options: { cliMissing?: boolean; fakeEnv?: Record<string, string> } = {}) {
  const secrets = new Map<string, string>();
  const views: ZCodeAntigravityView[] = [];
  const service = new AntigravityAccountService({
    root,
    // 用户 shell 里的 Key 不能漏进任何账号。
    env: { ...process.env, GEMINI_API_KEY: "inherited-key" },
    credentials: {
      load: async (key) => secrets.get(key) ?? null,
      save: async (key, value) => void secrets.set(key, value),
      delete: async (key) => void secrets.delete(key),
    },
    clientInfo: { name: "gcode-test", version: "0" },
    onChanged: (view) => views.push(view),
    resolveExecutable: async () => (options.cliMissing ? undefined : "agy-fake"),
    probeCli: async () => ({ status: "ready", version: "1.5.9" }),
    connect: (launch) =>
      AcpAgentConnection.start({
        ...launch,
        command: process.execPath,
        args: [FIXTURE, ...launch.args],
        env: { ...launch.env, ...options.fakeEnv },
      }),
  });
  services.push(service);
  return { service, secrets, views };
}

function waitForView(
  views: ZCodeAntigravityView[],
  predicate: (view: ZCodeAntigravityView) => boolean,
): Promise<ZCodeAntigravityView> {
  return new Promise((resolve) => {
    const check = () => {
      const match = views.find(predicate);
      if (match) resolve(match);
      else setTimeout(check, 10);
    };
    check();
  });
}

describe("AntigravityAccountService", () => {
  it("allows one Google-login account and keeps API keys out of the view and file", async () => {
    const { service, secrets } = setup();
    const google = await service.mutate({
      type: "addAccount",
      label: "Me",
      authMethod: "oauth-personal",
    });
    await expect(
      service.mutate({ type: "addAccount", label: "Work", authMethod: "oauth-business" }),
    ).rejects.toBeInstanceOf(AntigravityAccountError);

    const keyed = await service.mutate({
      type: "addAccount",
      label: "Key",
      authMethod: "gemini-api-key",
      apiKey: "AIza-test",
    });
    const account = keyed.view.accounts.find((item) => item.accountId === keyed.accountId)!;
    expect(account).toMatchObject({ status: "signed-in", hasApiKey: true });
    expect(JSON.stringify(keyed.view)).not.toContain("AIza-test");
    expect(await readFile(join(root, "accounts.json"), "utf8")).not.toContain("AIza-test");
    expect(secrets.get(`antigravity:${keyed.accountId}:api_key`)).toBe("AIza-test");
    expect(keyed.view.accounts.find((item) => item.accountId === google.accountId)?.status).toBe(
      "signed-out",
    );
  });

  it("signs a Google account in through the forwarded loopback callback", async () => {
    const argsFile = join(root, "args.json");
    const { service, views } = setup({
      fakeEnv: { FAKE_ACP_AUTH: "url", FAKE_ACP_ARGS_FILE: argsFile },
    });
    const { accountId } = await service.mutate({
      type: "addAccount",
      label: "Me",
      authMethod: "oauth-personal",
    });
    const started = await service.signInStart(accountId!);
    expect(started.authorizationUrl).toMatch(/^https:\/\/accounts\.google\.com\//);
    const callback = new URL(started.authorizationUrl!).searchParams.get("redirect_uri")!;

    await service.signInComplete(started.flowId, `${callback}?code=abc&state=x`);
    const done = await waitForView(views, (view) =>
      view.accounts.some((item) => item.accountId === accountId && item.status === "signed-in"),
    );
    expect(done.accounts[0]?.status).toBe("signed-in");

    const launched = JSON.parse(await readFile(argsFile, "utf8"));
    const profile = antigravityProfileDir(root, accountId!);
    expect(launched.argv).toEqual([
      "acp",
      "--gemini-dir",
      profile,
      "--app-data-dir",
      "antigravity-acp",
      "--disable-telemetry",
    ]);
    expect(launched.GEMINI_HOME).toBe(profile);
    expect(launched.GEMINI_API_KEY).toBeNull();
    const settings = JSON.parse(
      await readFile(join(profile, "antigravity-acp", "settings.json"), "utf8"),
    );
    expect(settings).toEqual({ auth: { type: "oauth-personal" } });
  });

  it("finishes at once when agy already has the Google login", async () => {
    const { service } = setup({ fakeEnv: { FAKE_ACP_AUTH: "signed" } });
    const { accountId } = await service.mutate({
      type: "addAccount",
      label: "Me",
      authMethod: "oauth-personal",
    });
    const started = await service.signInStart(accountId!);
    expect(started.authorizationUrl).toBeUndefined();
    const view = await service.read();
    expect(view.accounts[0]?.status).toBe("signed-in");
  });

  it("gives a key account its own key and signs Google out through ACP logout", async () => {
    const argsFile = join(root, "args.json");
    const logoutFile = join(root, "logout");
    const { service } = setup({
      fakeEnv: {
        FAKE_ACP_AUTH: "signed",
        FAKE_ACP_ARGS_FILE: argsFile,
        FAKE_ACP_LOGOUT_FILE: logoutFile,
      },
    });
    const keyed = await service.mutate({
      type: "addAccount",
      label: "Key",
      authMethod: "agent-platform",
      apiKey: "platform-key",
    });
    await service.signOut(keyed.accountId!);
    expect((await service.read()).accounts[0]).toMatchObject({
      hasApiKey: false,
      status: "signed-out",
    });
    expect(existsSync(logoutFile)).toBe(false);

    const google = await service.mutate({
      type: "addAccount",
      label: "Me",
      authMethod: "oauth-personal",
    });
    await service.signInStart(google.accountId!);
    await service.signOut(google.accountId!);
    expect(existsSync(logoutFile)).toBe(true);
    const view = await service.read();
    expect(view.accounts.find((item) => item.accountId === google.accountId)?.status).toBe(
      "signed-out",
    );
  });

  it("removes an account with its key and profile", async () => {
    const { service, secrets } = setup({ fakeEnv: { FAKE_ACP_AUTH: "signed" } });
    const { accountId } = await service.mutate({
      type: "addAccount",
      label: "Me",
      authMethod: "oauth-personal",
    });
    await service.signInStart(accountId!);
    const profile = antigravityProfileDir(root, accountId!);
    expect(existsSync(profile)).toBe(true);
    await service.mutate({ type: "removeAccount", accountId: accountId! });
    expect(existsSync(profile)).toBe(false);
    expect(secrets.size).toBe(0);
    expect((await service.read()).accounts).toEqual([]);
  });

  it("uses the account the user picked and never switches on its own", async () => {
    const { service } = setup();
    const first = await service.mutate({
      type: "addAccount",
      label: "A",
      authMethod: "gemini-api-key",
      apiKey: "k1",
    });
    expect(first.view.activeAccountId).toBe(first.accountId);
    const second = await service.mutate({
      type: "addAccount",
      label: "B",
      authMethod: "gemini-api-key",
      apiKey: "k2",
    });
    expect(second.view.activeAccountId).toBe(first.accountId);

    const picked = await service.mutate({
      type: "setActiveAccount",
      accountId: second.accountId!,
    });
    expect(picked.view.activeAccountId).toBe(second.accountId);
    expect(JSON.parse(await readFile(join(root, "accounts.json"), "utf8")).activeAccountId).toBe(
      second.accountId,
    );
    await expect(
      service.mutate({ type: "setActiveAccount", accountId: "acc_missing" }),
    ).rejects.toBeInstanceOf(AntigravityAccountError);

    const removed = await service.mutate({ type: "removeAccount", accountId: second.accountId! });
    expect(removed.view.activeAccountId).toBe(first.accountId);
  });

  it("reports a missing CLI and refuses Google sign-in", async () => {
    const { service } = setup({ cliMissing: true });
    const { accountId, view } = await service.mutate({
      type: "addAccount",
      label: "Me",
      authMethod: "oauth-personal",
    });
    expect(view.cli.status).toBe("missing");
    await expect(service.signInStart(accountId!)).rejects.toThrow(/not installed/);
  });
});
