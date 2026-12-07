import { describe, expect, it } from "vitest";
import {
  ANTIGRAVITY_MAX_ACCOUNTS,
  zcodeAntigravityMutateParamsSchema,
  zcodeAntigravitySignInCompleteParamsSchema,
  zcodeAntigravitySignInStartResultSchema,
  zcodeAntigravityViewResultSchema,
  zcodeProtocolMethods,
  zcodeProtocolNotifications,
} from "../src/zcode-protocol/index.js";

const account = {
  accountId: "acc_1",
  label: "Work",
  authMethod: "oauth-personal",
  hasApiKey: false,
  status: "signed-in",
};

describe("antigravity protocol", () => {
  it("names methods and the change notification", () => {
    expect(zcodeProtocolMethods.antigravityRead).toBe("antigravity/read");
    expect(zcodeProtocolMethods.antigravitySignInComplete).toBe("antigravity/signIn/complete");
    expect(zcodeProtocolNotifications.antigravityChanged).toBe("antigravity/changed");
  });

  it("parses a view and never carries an API key", () => {
    const view = {
      revision: 3,
      cli: { status: "ready", version: "1.4.0" },
      activeAccountId: "acc_1",
      accounts: [account],
    };
    expect(zcodeAntigravityViewResultSchema.parse({ view })).toEqual({ view });
    expect(() =>
      zcodeAntigravityViewResultSchema.parse({
        view: { ...view, accounts: [{ ...account, apiKey: "secret" }] },
      }),
    ).toThrow();
    // 合规：协议里没有额度 / 轮换字段（GCode 不用 agy 的 token 查额度）。
    expect(() =>
      zcodeAntigravityViewResultSchema.parse({ view: { ...view, rotationEnabled: true } }),
    ).toThrow();
    expect(() =>
      zcodeAntigravityViewResultSchema.parse({
        view: { ...view, accounts: [{ ...account, usage: { fetchedAt: 1, windows: [] } }] },
      }),
    ).toThrow();
    expect(() =>
      zcodeAntigravityViewResultSchema.parse({
        view: { ...view, accounts: Array(ANTIGRAVITY_MAX_ACCOUNTS + 1).fill(account) },
      }),
    ).toThrow();
  });

  it("validates account operations strictly", () => {
    expect(
      zcodeAntigravityMutateParamsSchema.parse({
        operation: {
          type: "addAccount",
          label: " Personal ",
          authMethod: "gemini-api-key",
          apiKey: "k",
        },
      }),
    ).toEqual({
      operation: {
        type: "addAccount",
        label: "Personal",
        authMethod: "gemini-api-key",
        apiKey: "k",
      },
    });
    expect(() =>
      zcodeAntigravityMutateParamsSchema.parse({
        operation: { type: "reorderAccounts", accountIds: ["a", "a"] },
      }),
    ).toThrow();
    expect(() =>
      zcodeAntigravityMutateParamsSchema.parse({
        operation: { type: "removeAccount", accountId: "../escape" },
      }),
    ).toThrow();
    expect(() =>
      zcodeAntigravityMutateParamsSchema.parse({
        operation: { type: "setActiveAccount", accountId: "acc_1", extra: 1 },
      }),
    ).toThrow();
    expect(() =>
      zcodeAntigravityMutateParamsSchema.parse({
        operation: { type: "setRotation", enabled: true },
      }),
    ).toThrow();
  });

  it("only accepts Google sign-in URLs and loopback callbacks", () => {
    expect(
      zcodeAntigravitySignInStartResultSchema.parse({
        flowId: "f1",
        authorizationUrl: "https://accounts.google.com/o/oauth2/v2/auth?state=x",
      }).flowId,
    ).toBe("f1");
    expect(zcodeAntigravitySignInStartResultSchema.parse({ flowId: "f2" })).toEqual({
      flowId: "f2",
    });
    expect(() =>
      zcodeAntigravitySignInStartResultSchema.parse({
        flowId: "f1",
        authorizationUrl: "https://evil.example/o/oauth2",
      }),
    ).toThrow();
    expect(
      zcodeAntigravitySignInCompleteParamsSchema.parse({
        flowId: "f1",
        callbackUrl: "http://127.0.0.1:51234/?code=abc&state=x",
      }).callbackUrl,
    ).toContain("127.0.0.1");
    expect(() =>
      zcodeAntigravitySignInCompleteParamsSchema.parse({
        flowId: "f1",
        callbackUrl: "https://example.com/?code=abc",
      }),
    ).toThrow();
  });
});
