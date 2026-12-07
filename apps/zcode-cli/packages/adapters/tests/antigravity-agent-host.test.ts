import { existsSync } from "node:fs";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  runWithModelInvocationContext,
  type ModelAgentSessionContext,
  type ModelEvent,
  type ModelInputMessage,
} from "@zcode/contracts";
import {
  AcpAgentConnection,
  AGENT_READ_ONLY_NOTE,
  AgentTurnMapper,
  AntigravityAgentHost,
  buildAgentPrompt,
  createAntigravityModelExecutor,
  type AntigravityModelCatalog,
} from "../src/acp/index.js";

const FIXTURE = join(__dirname, "fixtures", "fake-acp-agent.mjs");

let root: string;
let hosts: AntigravityAgentHost[];

beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), "gcode-agy-host-"));
  hosts = [];
});

afterEach(async () => {
  await Promise.all(hosts.map((host) => host.dispose()));
  // Windows：被杀的子进程句柄释放有延迟。
  await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
});

function setup(options: { accountId?: () => string } = {}) {
  const promptsFile = join(root, "prompts.jsonl");
  const catalogs: AntigravityModelCatalog[] = [];
  const launches: { accountId: string; sandbox: boolean }[] = [];
  const host = new AntigravityAgentHost({
    bindingsFile: join(root, "bindings.json"),
    clientInfo: { name: "gcode-test", version: "0" },
    onCatalog: (catalog) => catalogs.push(catalog),
    resolveAccount: async () => {
      const accountId = options.accountId?.() ?? "acc_a";
      return {
        accountId,
        label: accountId,
        // 进程 cwd 不放在 root 下，否则 Windows 删不掉目录。
        profileDir: tmpdir(),
        launch: async (sandbox) => {
          launches.push({ accountId, sandbox });
          return {
            command: process.execPath,
            args: [FIXTURE],
            env: { ...process.env, FAKE_ACP_AUTH: "signed", FAKE_ACP_PROMPTS_FILE: promptsFile },
          };
        },
      };
    },
    connect: (launch) => AcpAgentConnection.start(launch),
  });
  hosts.push(host);
  const prompts = async () =>
    existsSync(promptsFile)
      ? (await readFile(promptsFile, "utf8"))
          .trim()
          .split("\n")
          .map((line) => JSON.parse(line) as { sessionId: string; text: string })
      : [];
  return { host, prompts, catalogs, launches };
}

function session(overrides: Partial<ModelAgentSessionContext> = {}): ModelAgentSessionContext {
  return { sessionId: "sess_1", cwd: root, readOnly: false, ...overrides };
}

async function collect(stream: AsyncIterable<ModelEvent>): Promise<ModelEvent[]> {
  const events: ModelEvent[] = [];
  for await (const event of stream) events.push(event);
  return events;
}

function replyText(events: ModelEvent[]): string {
  return events
    .filter((event) => event.type === "text_delta")
    .map((event) => (event.type === "text_delta" ? event.text : ""))
    .join("");
}

const user = (text: string): ModelInputMessage => ({ role: "user", content: text });
const assistant = (text: string): ModelInputMessage => ({ role: "assistant", content: text });

describe("buildAgentPrompt", () => {
  it("sends only the new input, without GCode reminders, when the history continues", () => {
    const prompt = buildAgentPrompt({
      messages: [
        { role: "system", content: "GCode system prompt" },
        user("first"),
        assistant("reply one"),
        user("<system-reminder>todo list</system-reminder>second"),
      ],
      previousReply: "reply  one",
      supportsImages: false,
    });
    expect(prompt).toEqual({ blocks: [{ type: "text", text: "second" }], reuseSession: true });
  });

  it("adds a handoff transcript when the history does not match the agy session", () => {
    const prompt = buildAgentPrompt({
      messages: [user("first"), assistant("from another model"), user("next")],
      previousReply: "something else",
      supportsImages: false,
    });
    expect(prompt.reuseSession).toBe(false);
    expect(prompt.blocks[0]).toMatchObject({ type: "text" });
    const handoff = (prompt.blocks[0] as { text: string }).text;
    expect(handoff).toContain("User: first");
    expect(handoff).toContain("Assistant: from another model");
    expect(prompt.blocks[1]).toEqual({ type: "text", text: "next" });
  });

  it("starts read-only turns with the read-only note", () => {
    const prompt = buildAgentPrompt({
      messages: [user("review")],
      previousReply: undefined,
      supportsImages: false,
      readOnly: true,
    });
    expect(prompt.blocks).toEqual([
      { type: "text", text: AGENT_READ_ONLY_NOTE },
      { type: "text", text: "review" },
    ]);
  });

  it("puts the subagent profile prompt first on a new agy session", () => {
    const prompt = buildAgentPrompt({
      messages: [
        { role: "system", content: "GCode system prompt" },
        user("first"),
        assistant("from another model"),
        user("next"),
      ],
      previousReply: "something else",
      supportsImages: false,
      readOnly: true,
      instructions: "  You are a senior code reviewer.  ",
    });
    expect(prompt.reuseSession).toBe(false);
    const [instructions, handoff, readOnlyNote, next] = prompt.blocks as { text: string }[];
    expect(instructions!.text).toBe(
      "GCode runs you as a subagent with these instructions:\n\n" +
        "<agent_instructions>\nYou are a senior code reviewer.\n</agent_instructions>",
    );
    expect(handoff!.text).toContain("User: first");
    expect(readOnlyNote).toEqual({ type: "text", text: AGENT_READ_ONLY_NOTE });
    expect(next).toEqual({ type: "text", text: "next" });
    expect(prompt.blocks.map((block) => (block as { text: string }).text).join("\n")).not.toContain(
      "GCode system prompt",
    );
  });

  it("puts the profile prompt on a new session with no history", () => {
    const prompt = buildAgentPrompt({
      messages: [user("review")],
      previousReply: undefined,
      supportsImages: false,
      instructions: "Review the diff.",
    });
    expect(prompt.blocks[0]).toMatchObject({ type: "text" });
    expect((prompt.blocks[0] as { text: string }).text).toContain(
      "<agent_instructions>\nReview the diff.\n</agent_instructions>",
    );
    expect(prompt.blocks[1]).toEqual({ type: "text", text: "review" });
  });

  it("does not resend the profile prompt on a reused agy session", () => {
    const prompt = buildAgentPrompt({
      messages: [user("first"), assistant("reply one"), user("second")],
      previousReply: "reply one",
      supportsImages: false,
      instructions: "Review the diff.",
    });
    expect(prompt).toEqual({ blocks: [{ type: "text", text: "second" }], reuseSession: true });
  });

  it("omits the profile prompt when it is undefined or blank", () => {
    const messages = [user("review")];
    const expected = [{ type: "text", text: "review" }];
    expect(
      buildAgentPrompt({ messages, previousReply: undefined, supportsImages: false }).blocks,
    ).toEqual(expected);
    expect(
      buildAgentPrompt({ messages, previousReply: undefined, supportsImages: false, instructions: "" })
        .blocks,
    ).toEqual(expected);
    expect(
      buildAgentPrompt({
        messages,
        previousReply: undefined,
        supportsImages: false,
        instructions: " \n\t ",
      }).blocks,
    ).toEqual(expected);
  });
});

describe("AgentTurnMapper", () => {
  it("maps thoughts, text and agy tool calls to provider-executed events", () => {
    const mapper = new AgentTurnMapper("p");
    const events = [
      ...mapper.map({ sessionUpdate: "agent_thought_chunk", content: { type: "text", text: "t" } }),
      ...mapper.map({
        sessionUpdate: "tool_call",
        toolCallId: "x",
        title: "Run tests",
        kind: "execute",
        status: "pending",
        rawInput: { command: "npm test" },
      }),
      ...mapper.map({
        sessionUpdate: "agent_message_chunk",
        content: { type: "text", text: "hi" },
      }),
      ...mapper.finish(),
    ];
    expect(events.map((event) => event.type)).toEqual([
      "reasoning_start",
      "reasoning_delta",
      "reasoning_end",
      "tool_input_start",
      "tool_input_end",
      "tool_call",
      "text_start",
      "text_delta",
      "text_end",
      "provider_tool_result",
    ]);
    expect(events[5]).toMatchObject({
      toolCall: {
        id: "p_x",
        name: "antigravity_execute",
        input: { title: "Run tests", command: "npm test" },
        providerExecuted: true,
      },
    });
    // 没有结果的动作在回合结束时补一个失败结果。
    expect(events[9]).toMatchObject({ toolCallId: "p_x", isError: true });
    expect(mapper.replyText).toBe("hi");
  });
});

describe("AntigravityAgentHost", () => {
  it("runs turns, reuses the agy session and reports the model catalog", async () => {
    const { host, prompts, catalogs } = setup();
    const first = await collect(
      host.streamTurn({ session: session(), modelId: "gemini-flash", messages: [user("one")] }),
    );
    expect(replyText(first)).toBe("echo(s1): one");
    expect(first.at(-1)).toMatchObject({ type: "finish", finishReason: "stop" });
    expect(catalogs.at(-1)).toMatchObject({
      accountId: "acc_a",
      models: [
        { id: "gemini-pro", name: "Gemini Pro" },
        { id: "gemini-flash", name: "Gemini Flash" },
      ],
      thoughtLevels: ["low", "high"],
      defaultThoughtLevel: "high",
    });

    const second = await collect(
      host.streamTurn({
        session: session(),
        modelId: "gemini-flash",
        thoughtLevel: "low",
        messages: [user("one"), assistant("echo(s1): one"), user("two")],
      }),
    );
    expect(replyText(second)).toBe("echo(s1): two");
    expect(await prompts()).toEqual([
      { sessionId: "s1", text: "one" },
      { sessionId: "s1", text: "two" },
    ]);
  });

  it("starts a new agy session with a handoff after a rewind or an account change", async () => {
    let accountId = "acc_a";
    const { host, prompts } = setup({ accountId: () => accountId });
    await collect(
      host.streamTurn({ session: session(), modelId: "gemini-pro", messages: [user("one")] }),
    );
    accountId = "acc_b";
    const events = await collect(
      host.streamTurn({
        session: session(),
        modelId: "gemini-pro",
        messages: [user("one"), assistant("echo(s1): one"), user("two")],
      }),
    );
    const sent = await prompts();
    expect(sent).toHaveLength(2);
    expect(sent[1]!.text).toContain("User: one");
    expect(sent[1]!.text).toContain("Assistant: echo(s1): one");
    expect(sent[1]!.text.endsWith("two")).toBe(true);
    expect(replyText(events)).toContain("echo(s1)");
  });

  it("streams agy tool calls with their results", async () => {
    const { host } = setup();
    const events = await collect(
      host.streamTurn({ session: session(), modelId: "gemini-pro", messages: [user("tools")] }),
    );
    const result = events.find((event) => event.type === "provider_tool_result");
    expect(result).toMatchObject({
      toolName: "antigravity_read",
      output: "file body",
      isError: false,
    });
    expect(replyText(events)).toBe("done");
  });

  it("asks GCode for permission and rejects writes for read-only agents", async () => {
    const { host } = setup();
    const asked: string[] = [];
    const allow = await collect(
      host.streamTurn({
        session: session({
          requestPermission: async (request) => {
            asked.push(request.title);
            return "allow_once";
          },
        }),
        modelId: "gemini-pro",
        messages: [user("write")],
      }),
    );
    expect(asked).toEqual(["Write file"]);
    expect(replyText(allow)).toBe("chose yes");

    const readOnly = await collect(
      host.streamTurn({
        session: session({
          sessionId: "sess_plan",
          readOnly: true,
          requestPermission: async () => "allow_once",
        }),
        modelId: "gemini-pro",
        messages: [user("write")],
      }),
    );
    expect(replyText(readOnly)).toBe("chose no");
  });

  it("fails a turn that ends without a reply and names the denied action", async () => {
    // 2026-12-06：只读评审子 agent 的 rg 被拒后 agy 空回复结束，子 agent 交回空报告。
    const { host, prompts } = setup();
    await expect(
      collect(
        host.streamTurn({
          session: session({ readOnly: true, requestPermission: async () => "allow_once" }),
          modelId: "gemini-pro",
          messages: [user("denied")],
        }),
      ),
    ).rejects.toThrow(/without a reply \(stopReason: end_turn\) after GCode denied: "rg -n foo"/);
    const sent = await prompts();
    expect(sent).toHaveLength(1);
    expect(sent[0]!.text.startsWith(AGENT_READ_ONLY_NOTE)).toBe(true);
  });

  it("surfaces agy errors without retrying", async () => {
    const { host, prompts } = setup();
    await expect(
      collect(
        host.streamTurn({ session: session(), modelId: "gemini-pro", messages: [user("fail")] }),
      ),
    ).rejects.toThrow(/Quota exceeded/);
    expect(await prompts()).toHaveLength(1);
  });

  it("cancels through ACP session/cancel", async () => {
    const { host } = setup();
    const controller = new AbortController();
    const stream = host.streamTurn({
      session: session(),
      modelId: "gemini-pro",
      messages: [user("wait")],
      abortSignal: controller.signal,
    });
    const iterator = stream[Symbol.asyncIterator]();
    expect((await iterator.next()).value).toMatchObject({ type: "start" });
    controller.abort();
    await expect(iterator.next()).rejects.toThrow(/cancelled/);
  });

  it("launches plan-mode (read-only) agents with the agy sandbox", async () => {
    const { host, launches } = setup();
    await collect(
      host.streamTurn({
        session: session({ readOnly: true }),
        modelId: "gemini-pro",
        messages: [user("one")],
      }),
    );
    expect(launches).toEqual([{ accountId: "acc_a", sandbox: true }]);
  });
});

describe("createAntigravityModelExecutor", () => {
  it("refuses helper calls that are not conversation turns", async () => {
    const { host } = setup();
    const executor = createAntigravityModelExecutor(host, "gemini-pro");
    const request = {
      messages: [user("title please")],
      options: { maxOutputTokens: 100, reasoningLevel: "default" },
    };
    await expect(executor.generateText(request)).rejects.toThrow(/conversation turns/);
    await expect(collect(executor.streamText(request))).rejects.toThrow(/conversation turns/);

    const events = await collect(
      runWithModelInvocationContext({ agentSession: session() }, () =>
        executor.streamText({ ...request, messages: [user("hi there")] }),
      ),
    );
    expect(replyText(events)).toBe("echo(s1): hi there");
  });

  it("runs a read-only subagent turn in a sandboxed agy", async () => {
    // 2026-12 更新的条款允许把 agy 当子 agent 调用；只读评审子 agent 走沙箱进程。
    const { host, launches } = setup();
    const executor = createAntigravityModelExecutor(host, "gemini-pro");
    const events = await collect(
      runWithModelInvocationContext(
        { agentSession: session({ sessionId: "sess_child", readOnly: true }) },
        () =>
          executor.streamText({
            messages: [user("review the diff")],
            options: { maxOutputTokens: 100, reasoningLevel: "default" },
          }),
      ),
    );
    expect(replyText(events)).toContain("review the diff");
    expect(launches).toEqual([{ accountId: "acc_a", sandbox: true }]);
  });
});
