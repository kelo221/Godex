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

test("release stamping is scoped to the pinned source and local packages", async () => {
  const { stampVersion } = await import("./godex-backend.mjs");
  const { revision } = await verifySource();
  assert.match(stampVersion('version = "0.0.0"', revision), /^version = "0\.177\.4.*"$/);
  assert.throws(() => stampVersion('version = "0.0.0"', "unknown"));
  assert.throws(() => stampVersion('version = "1.0.0"', revision));
});

test("native FFF indexes only the selected directory and validates tool inputs", async () => {
  const { mkdtemp, writeFile, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const root = await mkdtemp(join(tmpdir(), "godex-fff-"));
  try {
    await writeFile(join(root, "alpha.rs"), "fn needle_one() {}\n");
    await writeFile(join(root, "beta.rs"), "fn needle_two() {}\n");
    const { openSearch } = await import("./godex-fff.mjs");
    const engine = await openSearch(root);
    try {
      await writeFile(join(root, "bad.json"), "{");
      const diag = await engine.call("Diagnostics", { paths: ["bad.json"] });
      assert.ok(diag.ok && diag.text.includes('"errorCount":1'));
      assert.equal((await engine.call("Diagnostics", { paths: ["../bad.json"] })).ok, false);
      assert.equal(
        (await engine.call("Diagnostics", { paths: ["alpha.rs"], full: true })).ok,
        false,
      );
      const first = await engine.call("FindFiles", { query: ".rs", maxResults: 1 });
      assert.ok(first.ok);
      const cursor = first.text.match(/cursor: (\S+)/)?.[1];
      assert.ok(cursor);
      const second = await engine.call("FindFiles", { query: ".rs", maxResults: 1, cursor });
      assert.ok(second.ok && first.text !== second.text);
      assert.match(first.text + second.text, /alpha.rs/);
      assert.match(first.text + second.text, /beta.rs/);
      const constrained = await engine.call("SearchCode", {
        patterns: ["needle_one", "needle_two"],
        constraints: "*.rs",
        output_mode: "files_with_matches",
      });
      assert.match(constrained.text, /alpha.rs/);
      assert.match(constrained.text, /beta.rs/);
      const hit = await engine.call("SearchCode", { query: "needle_one" });
      assert.match(hit.text, /alpha.rs/);
      assert.match(hit.text, /needle_one/);
      assert.doesNotMatch(hit.text, /needle_two/);
      assert.equal((await engine.call("SearchCode", { query: "x", patterns: ["y"] })).ok, false);
      assert.equal((await engine.call("FindFiles", { query: "x", root: ".." })).ok, false);
      assert.equal((await engine.call("Bash", {})).ok, false);
    } finally {
      engine.close();
    }
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("Rust analyzer selection preserves working servers and accepts only absolute fallback paths", async () => {
  const { rustAnalyzer } = await import("./godex-diagnostics.mjs");
  assert.equal(await rustAnalyzer(async () => ({ stdout: "ready" })), undefined);
  assert.equal(
    await rustAnalyzer(async (command) => {
      if (command === "rust-analyzer") throw Error();
      return { stdout: "relative" };
    }),
    undefined,
  );
  const exe = (await import("node:path")).join(process.cwd(), "rust-analyzer");
  assert.equal(
    await rustAnalyzer(async (command) => {
      if (command === "rust-analyzer") throw Error();
      return { stdout: exe };
    }),
    exe,
  );
});
