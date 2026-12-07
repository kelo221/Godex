import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  AcpAgentConnection,
  AcpAgentExitedError,
  rejectPermission,
  type AcpSessionUpdate,
} from "../src/acp/index.js";

const FIXTURE = join(__dirname, "fixtures", "fake-acp-agent.mjs");
const open: AcpAgentConnection[] = [];

async function startAgent(lines: Array<[string, string]> = []) {
  const agent = await AcpAgentConnection.start({
    command: process.execPath,
    args: [FIXTURE],
    cwd: __dirname,
    env: { ...process.env },
    clientInfo: { name: "gcode-test", version: "0.0.0" },
    onOutputLine: (line, stream) => lines.push([stream, line]),
  });
  open.push(agent);
  return agent;
}

function collect(agent: AcpAgentConnection, sessionId: string) {
  const updates: AcpSessionUpdate[] = [];
  agent.attachSession(sessionId, { onUpdate: (update) => updates.push(update) });
  return updates;
}

function text(updates: AcpSessionUpdate[]): string {
  return updates
    .map((update) =>
      update.sessionUpdate === "agent_message_chunk" && update.content.type === "text"
        ? update.content.text
        : "",
    )
    .join("");
}

afterEach(async () => {
  await Promise.all(open.splice(0).map((agent) => agent.close()));
});

describe("AcpAgentConnection", () => {
  it("initializes, streams a prompt and keeps non-JSON stdout lines out of the protocol", async () => {
    const lines: Array<[string, string]> = [];
    const agent = await startAgent(lines);
    expect(agent.initialize.agentCapabilities?.loadSession).toBe(true);
    expect(agent.initialize.authMethods?.map((method) => method.id)).toEqual(["oauth-personal"]);

    const session = await agent.newSession({ cwd: __dirname, mcpServers: [] });
    const updates = collect(agent, session.sessionId);
    const result = await agent.prompt(session.sessionId, [{ type: "text", text: "hello" }]);

    expect(result.stopReason).toBe("end_turn");
    expect(text(updates)).toBe("echo: hello");
    expect(lines).toContainEqual([
      "stdout",
      "Open the following link to authenticate the ACP server: https://accounts.google.com/o/oauth2/v2/auth?state=x",
    ]);
    expect(lines).toContainEqual(["stderr", "fake agent booting"]);
  });

  it("switches a config option", async () => {
    const agent = await startAgent();
    const session = await agent.newSession({ cwd: __dirname, mcpServers: [] });
    const changed = await agent.setConfigOption(session.sessionId, "model", "gemini-flash");
    const model = changed.configOptions.find((option) => option.id === "model");
    expect(model && "currentValue" in model ? model.currentValue : undefined).toBe("gemini-flash");
  });

  it("routes permission requests to the session handler", async () => {
    const agent = await startAgent();
    const session = await agent.newSession({ cwd: __dirname, mcpServers: [] });
    const updates: AcpSessionUpdate[] = [];
    const asked: string[] = [];
    agent.attachSession(session.sessionId, {
      onUpdate: (update) => updates.push(update),
      onPermission: async (request) => {
        asked.push(request.toolCall.title ?? "");
        return { outcome: { outcome: "selected", optionId: "yes" } };
      },
    });
    await agent.prompt(session.sessionId, [{ type: "text", text: "write" }]);
    expect(asked).toEqual(["Write file"]);
    expect(updates[0]?.sessionUpdate).toBe("tool_call");
    expect(text(updates)).toBe("chose yes");
  });

  it("rejects permission when no handler is attached", async () => {
    const agent = await startAgent();
    const session = await agent.newSession({ cwd: __dirname, mcpServers: [] });
    const updates = collect(agent, session.sessionId);
    await agent.prompt(session.sessionId, [{ type: "text", text: "write" }]);
    expect(text(updates)).toBe("chose no");
    expect(
      rejectPermission({
        sessionId: "s",
        toolCall: { toolCallId: "t" },
        options: [{ optionId: "ok", name: "Allow", kind: "allow_once" }],
      }),
    ).toEqual({ outcome: { outcome: "cancelled" } });
  });

  it("cancels a running prompt and waits for the agent's cancelled stop", async () => {
    const agent = await startAgent();
    const session = await agent.newSession({ cwd: __dirname, mcpServers: [] });
    const controller = new AbortController();
    const running = agent.prompt(
      session.sessionId,
      [{ type: "text", text: "wait" }],
      controller.signal,
    );
    setTimeout(() => controller.abort(), 50);
    expect((await running).stopReason).toBe("cancelled");
  });

  it("fails in-flight requests when the agent exits", async () => {
    const agent = await startAgent();
    const session = await agent.newSession({ cwd: __dirname, mcpServers: [] });
    await expect(
      agent.prompt(session.sessionId, [{ type: "text", text: "crash" }]),
    ).rejects.toBeInstanceOf(AcpAgentExitedError);
    expect(agent.alive).toBe(false);
    await expect(agent.newSession({ cwd: __dirname, mcpServers: [] })).rejects.toBeInstanceOf(
      AcpAgentExitedError,
    );
  });
});
