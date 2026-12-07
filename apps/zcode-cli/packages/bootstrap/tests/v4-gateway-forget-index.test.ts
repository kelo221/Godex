// forgetIndexedSession 对之后才建、或正在建的 sessions-index 投影也生效（存储清理规格 §2.6，审查二 P2-1）。
import { describe, expect, it } from "vitest";
import type { SessionSummary } from "@zcode/shared/zcode-protocol-v4";
import { ConversationV4Gateway } from "../src/zcode-protocol-v4/index.js";

function stored(sessionId: string): SessionSummary {
  return {
    sessionId,
    workspaceId: "ws-1",
    title: `stored-${sessionId}`,
    phase: "completedSuccess",
    sessionEnded: true,
    hasBackgroundWork: false,
    lastActivityAt: 50,
    createdAt: 10,
  };
}

function gateway(loadStored: () => Promise<SessionSummary[]>) {
  return new ConversationV4Gateway(
    {
      sessionExists: () => false,
      emitWireFrame: () => {},
      executeCommand: () => Promise.resolve(undefined),
      loadPersistedEvents: async () => ({ events: [], synthesized: false }),
      getSessionWorkspaceId: () => null,
      getSessionIndexMeta: () => ({ createdAt: 10, lastActivityAt: 99 }),
      listWorkspaceSessionIds: () => [],
      getStoredSessionSummaries: () => loadStored(),
    },
    { now: () => 1_700_000_999_000, createLogEpoch: () => "epoch-1" },
  );
}

async function snapshotIds(target: ConversationV4Gateway): Promise<string[]> {
  const res = await target.subscribeSessionsIndex({
    topic: "sessions-index/ws-1",
    connectionId: "conn-1",
    clientMode: "desktop-continuous",
  });
  const payload = res.initialFrame?.payload;
  if (payload?.kind !== "snapshot") throw new Error("expected a snapshot");
  return payload.snapshot.sessions.map((s) => s.sessionId).sort();
}

describe("forgetIndexedSession and later sessions-index publishers", () => {
  it("keeps a forgotten id out of a publisher created afterwards", async () => {
    const target = gateway(async () => [stored("old"), stored("kept")]);
    target.forgetIndexedSession("old");
    expect(await snapshotIds(target)).toEqual(["kept"]);
    target.dispose();
  });

  it("keeps a forgotten id out of a publisher whose seed was read before the forget", async () => {
    let release!: () => void;
    const seeded = new Promise<void>((resolve) => (release = resolve));
    const target = gateway(async () => {
      const rows = [stored("old"), stored("kept")];
      await seeded;
      return rows;
    });
    const ids = snapshotIds(target);
    // 投影还在读种子，尚未进注册表：forget 遍历不到它。
    target.forgetIndexedSession("old");
    release();
    expect(await ids).toEqual(["kept"]);
    target.dispose();
  });
});
