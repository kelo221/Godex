import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "bun:test";

const source = "https://github.com/zed-industries/gpui";
const root = new URL("../apps/", import.meta.url);
const read = (path) => readFile(new URL(path, root), "utf8");

test("the desktop toolchain runs with Bun alone", async () => {
  const { scripts, engines } = JSON.parse(await read("../package.json"));
  assert.ok(engines.bun && !engines.node);
  for (const command of Object.values(scripts)) {
    assert.doesNotMatch(command, /(?:^|\s)(?:node|npx|npm|pnpm)(?:\s|$)/);
  }
  const release = await read("../.github/workflows/gpui-release.yml");
  assert.match(scripts.typecheck, /^bun --bun tsc -b /);
  assert.match(await read("../mise.toml"), /^bun = "/m);
  assert.doesNotMatch(await read("../mise.toml"), /^node = "/m);
  assert.doesNotMatch(await read("zcode-gpui/src/shared/isolation.rs"), /ELECTRON_RUN_AS_NODE/);
  assert.doesNotMatch(release, /run:\s*(?:node|npx|npm|pnpm)\s/);
  assert.ok(
    release.includes("setup-bun@") && release.indexOf("setup-bun@") < release.indexOf("bun test "),
  );
  for (const file of [
    "package-gpui",
    "check-workspace-freshness",
    "architecture/architecture-check",
    "dep-refs",
  ]) {
    assert.match(await read(`../scripts/${file}.mjs`), /^#!\/usr\/bin\/env bun\r?\n/);
  }
});

test("desktop, Ely and Android resolve the same standalone GPUI revision", async () => {
  const revisions = new Set();
  for (const app of ["zcode-gpui", "zcode-gpui-android"]) {
    const lock = await read(app + "/Cargo.lock");
    const packages = lock.split("[[package]]").filter((p) => /^name = "gpui"\r?$/m.test(p));
    assert.equal(packages.length, 1, app);
    const rev = packages[0].match(/#([a-f0-9]{40})"/)?.[1];
    assert.ok(rev && packages[0].includes(`"git+${source}?rev=${rev}#${rev}"`), app);
    for (const pkg of lock
      .split("[[package]]")
      .filter((p) => /^name = "gpui_platform"\r?$/m.test(p))) {
      assert.ok(pkg.includes(`"git+${source}?rev=${rev}#${rev}"`), app);
    }
    assert.doesNotMatch(lock, /github\.com\/zed-industries\/zed(?:\.git)?[?#]/);
    revisions.add(rev);
  }
  assert.equal(revisions.size, 1);
  const [revision] = revisions;
  for (const dir of ["zcode-gpui", "zcode-gpui/vendor/ely-gpui-component", "zcode-gpui-android"]) {
    const manifest = await read(dir + "/Cargo.toml");
    const deps = manifest
      .split("\n")
      .filter((line) => line.includes("git =") && line.includes(source));
    assert.ok(deps.length && deps.every((line) => line.includes(revision)), dir);
    assert.doesNotMatch(manifest, /github\.com\/zed-industries\/zed"/);
  }
});
