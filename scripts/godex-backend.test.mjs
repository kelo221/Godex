import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "bun:test";
import { buildArgs, targets, verifySource, v8Artifacts, checkDigest } from "./godex-backend.mjs";

test("V8 artifacts are selected by locked version and checked before use", async () => {
  for (const triple of [
    "x86_64-pc-windows-msvc",
    "aarch64-apple-darwin",
    "x86_64-unknown-linux-gnu",
  ]) {
    const { archive, binding } = await v8Artifacts(triple);
    assert.ok(archive.name.endsWith(triple + (triple.includes("windows") ? ".lib.gz" : ".a.gz")));
    assert.ok(binding.name.endsWith(triple + ".rs"));
    for (const file of [archive, binding]) {
      assert.match(file.sha, /^[a-f0-9]{64}$/);
      assert.throws(() => checkDigest(file, new Uint8Array(2)), /checksum/i);
    }
  }
  await assert.rejects(v8Artifacts("unknown"), /unsupported/i);
});

test("the backend comes from the pinned upstream tree with the required interfaces", async () => {
  const { workspace, revision } = await verifySource();
  assert.match(revision, /^[0-9a-f]{40}$/);
  const protocol = await readFile(
    new URL("app-server-protocol/src/protocol/common.rs", workspace),
    "utf8",
  );
  for (const method of [
    "account/read",
    "account/login/start",
    "account/login/cancel",
    "account/login/completed",
    "account/logout",
    "account/rateLimits/read",
    "model/list",
    "thread/start",
    "thread/resume",
    "thread/prepareApprovedPlan",
    "thread/queue/add",
    "turn/start",
    "turn/steer",
    "turn/interrupt",
    "item/tool/call",
    "review/start",
  ]) {
    assert.ok(
      protocol.includes(`=> "${method}"`) || protocol.includes(`#[serde(rename = "${method}")]`),
      method,
    );
  }
  const host = await readFile(
    new URL("code-mode-protocol/src/grpc/codex.code_mode.v1.proto", workspace),
    "utf8",
  );
  for (const method of [
    "Execute",
    "Wait",
    "Terminate",
    "SubscribeToToolCalls",
    "CompleteToolCall",
  ]) {
    assert.ok(host.includes(`rpc ${method}(`), method);
  }
});

test("bundle includes standalone servers and Windows sandbox helpers without either CLI", async () => {
  const { workspace } = await verifySource();
  const binaries = targets("win32");
  for (const [directory, name] of binaries) {
    const manifest = await readFile(new URL(`${directory}/Cargo.toml`, workspace), "utf8");
    assert.ok(manifest.includes(`name = "${name}"`), name);
  }
  const names = binaries.map(([, name]) => name);
  assert.ok(names.includes("codex-app-server"));
  assert.ok(names.includes("codex-code-mode-host"));
  assert.ok(names.includes("codex-command-runner"));
  assert.ok(!names.includes("codex") && !names.includes("zcode-backend"));
  assert.ok(!targets("linux").some(([dir]) => dir === "windows-sandbox-rs"));
  assert.ok(buildArgs("win32", false).includes("--locked"));
  assert.ok(buildArgs("win32", true).includes("release"));
});
