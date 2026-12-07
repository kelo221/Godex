import { describe, expect, it } from "vitest";
import { SessionEventType, type PermissionBrokerRequest } from "@zcode/contracts";
import {
  createAgentSessionContext,
  isReadOnlyAgentRuntime,
} from "../src/runtime/helpers/agent-session-context.js";
import type { AgentRuntimeInternal } from "../src/runtime/internal.js";

function runtime(config: Record<string, unknown>, decision: "allow" | "deny" = "allow") {
  const requests: PermissionBrokerRequest[] = [];
  const events: { type: string; payload: Record<string, unknown> }[] = [];
  const fake = {
    sessionId: "sess_1",
    workingDirectory: "/work",
    config,
    permissionBroker: {
      requestPermission: (request: PermissionBrokerRequest) => {
        requests.push(request);
        return Promise.resolve({ decision });
      },
    },
    appendEvent: async (event: { type: string; payload: Record<string, unknown> }) => {
      events.push(event);
    },
  } as unknown as AgentRuntimeInternal;
  return { fake, requests, events };
}

const trace = { traceId: "trace_1", spanId: "span_1", turnId: "turn_1" } as never;
const write = {
  toolCallId: "agy_1",
  toolName: "antigravity_edit",
  title: "Edit a.ts",
  kind: "edit",
  input: {},
};

describe("agent session context", () => {
  it("treats plan mode as read-only", () => {
    expect(isReadOnlyAgentRuntime(runtime({ mode: "build" }).fake)).toBe(false);
    expect(isReadOnlyAgentRuntime(runtime({ mode: "build", planEnabled: true }).fake)).toBe(true);
  });

  it("treats a tool allowlist without file-writing tools as read-only", () => {
    const reviewer = { mode: "build", taskType: "subagent_child" };
    expect(
      isReadOnlyAgentRuntime(
        runtime({ ...reviewer, toolAllowlist: ["Read", "Grep", "Bash"] }).fake,
      ),
    ).toBe(true);
    expect(
      isReadOnlyAgentRuntime(runtime({ ...reviewer, toolAllowlist: ["Read", "Edit"] }).fake),
    ).toBe(false);
    // 写工具在白名单里但被禁用，仍按只读处理。
    expect(
      isReadOnlyAgentRuntime(
        runtime({ ...reviewer, toolAllowlist: ["Read", "Write"], toolDisallowlist: ["Write"] })
          .fake,
      ),
    ).toBe(true);
    // 没有白名单 = 全部工具。
    expect(isReadOnlyAgentRuntime(runtime(reviewer).fake)).toBe(false);
    const child = createAgentSessionContext(
      runtime({ ...reviewer, toolAllowlist: ["Read"] }).fake,
      trace,
    );
    expect(child.readOnly).toBe(true);
  });

  it("asks through the permission broker in build mode and emits the prompt events", async () => {
    const { fake, requests, events } = runtime({ mode: "build" }, "deny");
    const context = createAgentSessionContext(fake, trace);
    expect(context).toMatchObject({
      sessionId: "sess_1",
      cwd: "/work",
      readOnly: false,
    });
    await expect(context.requestPermission!(write)).resolves.toBe("reject");
    expect(requests[0]).toMatchObject({
      toolCallId: "agy_1",
      toolName: "antigravity_edit",
      mode: "build",
      optionsPolicy: "no-always-allow",
      reason: "Antigravity wants to: Edit a.ts",
    });
    expect(events.map((event) => event.type)).toEqual([
      SessionEventType.PermissionRequested,
      SessionEventType.PermissionResolved,
    ]);
    // 读操作不打扰用户。
    await expect(
      context.requestPermission!({ ...write, kind: "read", title: "Read a.ts" }),
    ).resolves.toBe("allow_once");
    expect(requests).toHaveLength(1);
  });

  it("follows the collaboration mode without asking", async () => {
    const yolo = runtime({ mode: "yolo" });
    await expect(
      createAgentSessionContext(yolo.fake, trace).requestPermission!(write),
    ).resolves.toBe("allow_once");
    const edit = runtime({ mode: "edit" });
    await expect(
      createAgentSessionContext(edit.fake, trace).requestPermission!(write),
    ).resolves.toBe("allow_once");
    const plan = runtime({ mode: "yolo", planEnabled: true });
    await expect(
      createAgentSessionContext(plan.fake, trace).requestPermission!(write),
    ).resolves.toBe("reject");
    expect([...yolo.requests, ...edit.requests, ...plan.requests]).toEqual([]);
  });

  it("passes only the subagent profile prompt as instructions", () => {
    const child = runtime({
      mode: "build",
      taskType: "subagent_child",
      subagentContext: {
        agentPrompt: "profile plus persistent memory",
        profilePrompt: "  You are a senior code reviewer.  ",
        taskBrief: "review",
      },
    });
    expect(createAgentSessionContext(child.fake, trace).instructions).toBe(
      "You are a senior code reviewer.",
    );
    // 主会话没有 subagentContext：GCode 自己的 system prompt 不进入 agy。
    expect(createAgentSessionContext(runtime({ mode: "build" }).fake, trace)).not.toHaveProperty(
      "instructions",
    );
    // 空白 profile 提示词视为没有。
    const blank = runtime({
      mode: "build",
      taskType: "subagent_child",
      subagentContext: { agentPrompt: "", profilePrompt: " \n " },
    });
    expect(createAgentSessionContext(blank.fake, trace)).not.toHaveProperty("instructions");
  });
});
