// 假 ACP agent（acp-agent-connection.test.ts 用）。
// prompt 文本决定行为：
//   "hello"  → 一段 agent_message_chunk，end_turn
//   "write"  → 先发 tool_call，再请求权限；结果写进回复文本
//   "wait"   → 挂起直到收到 session/cancel，返回 cancelled
//   "crash"  → 进程直接退出
//   "tools"  → 思考块、一个 read 工具调用（随后完成）、回复文本
//   "fail"   → prompt 返回 JSON-RPC 错误（模拟额度用完）
//   "denied" → 请求运行 shell 命令；被拒后不写回复就 end_turn（模拟 2026-12-06 的 agy 行为）
//   其他     → "echo(<sessionId>): <text>"
// 指令只看最后一个文本块（前面可能有交接记录或只读说明）；echo 回显全部文本。
// FAKE_ACP_PROMPTS_FILE：每次 prompt 追加一行 {sessionId, text}，供测试断言会话复用与交接。
// 环境变量 FAKE_ACP_AUTH：
//   "url"      → authenticate 时起本机回调服务并打印 Google 登录链接，收到回调才完成
//   "signed"   → authenticate 立即成功（已有登录）
//   未设置     → 启动时打印一行登录链接（测试非 JSON stdout 行）
// FAKE_ACP_ARGS_FILE：把 argv 与关键环境变量写进该文件，供测试断言启动参数。
import { appendFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { Readable, Writable } from "node:stream";
import { AgentSideConnection, ndJsonStream, PROTOCOL_VERSION } from "@agentclientprotocol/sdk";

const authMode = process.env.FAKE_ACP_AUTH;
if (process.env.FAKE_ACP_ARGS_FILE) {
  writeFileSync(
    process.env.FAKE_ACP_ARGS_FILE,
    JSON.stringify({
      argv: process.argv.slice(2),
      GEMINI_HOME: process.env.GEMINI_HOME ?? null,
      GEMINI_API_KEY: process.env.GEMINI_API_KEY ?? null,
      GOOGLE_API_KEY: process.env.GOOGLE_API_KEY ?? null,
    }),
  );
}
if (!authMode) {
  // agy 会在 stdout 打印非 JSON 的登录链接；客户端必须把它当普通输出行而不是协议错误。
  process.stdout.write(
    "Open the following link to authenticate the ACP server: https://accounts.google.com/o/oauth2/v2/auth?state=x\n",
  );
}
process.stderr.write("fake agent booting\n");

const cancelled = new Map();
let sessionCounter = 0;

new AgentSideConnection(
  (client) => ({
    async initialize() {
      return {
        protocolVersion: PROTOCOL_VERSION,
        agentCapabilities: { loadSession: true, auth: { logout: {} } },
        authMethods: [{ id: "oauth-personal", name: "Google" }],
      };
    },
    async newSession() {
      sessionCounter += 1;
      return {
        sessionId: `s${sessionCounter}`,
        configOptions: [
          {
            id: "model",
            name: "Model",
            category: "model",
            type: "select",
            currentValue: "gemini-pro",
            options: [
              { value: "gemini-pro", name: "Gemini Pro" },
              { value: "gemini-flash", name: "Gemini Flash" },
            ],
          },
          {
            id: "thought_level",
            name: "Thinking",
            category: "thought_level",
            type: "select",
            currentValue: "high",
            options: [
              { value: "low", name: "Low" },
              { value: "high", name: "High" },
            ],
          },
        ],
      };
    },
    async loadSession() {
      return {};
    },
    async setSessionConfigOption(params) {
      return {
        configOptions: [
          {
            id: "model",
            name: "Model",
            category: "model",
            type: "select",
            currentValue: params.value,
            options: [
              { value: "gemini-pro", name: "Gemini Pro" },
              { value: "gemini-flash", name: "Gemini Flash" },
            ],
          },
        ],
      };
    },
    async authenticate() {
      if (authMode !== "url") return {};
      await new Promise((resolve) => {
        const server = createServer((request, response) => {
          response.end("ok");
          server.close();
          resolve();
        });
        server.listen(0, "127.0.0.1", () => {
          const redirect = encodeURIComponent(`http://127.0.0.1:${server.address().port}/`);
          process.stdout.write(
            `Open the following link to authenticate the ACP server: https://accounts.google.com/o/oauth2/v2/auth?redirect_uri=${redirect}&state=x\n`,
          );
        });
      });
      return {};
    },
    async unstable_logout() {
      if (process.env.FAKE_ACP_LOGOUT_FILE) writeFileSync(process.env.FAKE_ACP_LOGOUT_FILE, "1");
      return {};
    },
    async prompt(params) {
      const text = params.prompt.map((block) => (block.type === "text" ? block.text : "")).join("");
      const command = params.prompt.findLast((block) => block.type === "text")?.text ?? "";
      const say = (chunk) =>
        client.sessionUpdate({
          sessionId: params.sessionId,
          update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: chunk } },
        });
      if (process.env.FAKE_ACP_PROMPTS_FILE) {
        appendFileSync(
          process.env.FAKE_ACP_PROMPTS_FILE,
          `${JSON.stringify({ sessionId: params.sessionId, text })}\n`,
        );
      }
      if (command === "crash") process.exit(3);
      if (command === "fail") throw new Error("Quota exceeded for this account");
      if (command === "tools") {
        const update = (value) =>
          client.sessionUpdate({ sessionId: params.sessionId, update: value });
        await update({
          sessionUpdate: "agent_thought_chunk",
          content: { type: "text", text: "thinking" },
        });
        await update({
          sessionUpdate: "tool_call",
          toolCallId: "r1",
          title: "Read a.txt",
          kind: "read",
          status: "in_progress",
          rawInput: { path: "a.txt" },
        });
        await update({
          sessionUpdate: "tool_call_update",
          toolCallId: "r1",
          status: "completed",
          content: [{ type: "content", content: { type: "text", text: "file body" } }],
        });
        await say("done");
        return { stopReason: "end_turn" };
      }
      if (command === "wait") {
        await new Promise((resolve) => cancelled.set(params.sessionId, resolve));
        return { stopReason: "cancelled" };
      }
      if (command === "write") {
        await client.sessionUpdate({
          sessionId: params.sessionId,
          update: {
            sessionUpdate: "tool_call",
            toolCallId: "t1",
            title: "Write file",
            kind: "edit",
            status: "pending",
          },
        });
        const answer = await client.requestPermission({
          sessionId: params.sessionId,
          toolCall: { toolCallId: "t1", title: "Write file", kind: "edit" },
          options: [
            { optionId: "yes", name: "Allow", kind: "allow_once" },
            { optionId: "no", name: "Deny", kind: "reject_once" },
          ],
        });
        await say(
          answer.outcome.outcome === "selected" ? `chose ${answer.outcome.optionId}` : "cancelled",
        );
        return { stopReason: "end_turn" };
      }
      if (command === "denied") {
        await client.sessionUpdate({
          sessionId: params.sessionId,
          update: {
            sessionUpdate: "tool_call",
            toolCallId: "x1",
            title: "rg -n foo",
            kind: "execute",
            status: "pending",
          },
        });
        const answer = await client.requestPermission({
          sessionId: params.sessionId,
          toolCall: { toolCallId: "x1", title: "rg -n foo", kind: "execute" },
          options: [
            { optionId: "yes", name: "Allow", kind: "allow_once" },
            { optionId: "no", name: "Deny", kind: "reject_once" },
          ],
        });
        if (answer.outcome.outcome === "selected" && answer.outcome.optionId === "yes") {
          await say("ran it");
        }
        return { stopReason: "end_turn" };
      }
      await say(text.startsWith("hello") ? `echo: ${text}` : `echo(${params.sessionId}): ${text}`);
      return { stopReason: "end_turn" };
    },
    async cancel(params) {
      cancelled.get(params.sessionId)?.();
    },
  }),
  ndJsonStream(Writable.toWeb(process.stdout), Readable.toWeb(process.stdin)),
);
