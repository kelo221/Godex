import { copyFile, mkdir, writeFile, rename, unlink } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
const root = new URL("../", import.meta.url);
const source = new URL("upstream/codex/", root);
const workspace = new URL("codex-rs/", source);

async function output(cwd, ...cmd) {
  const child = Bun.spawn(cmd, { cwd: fileURLToPath(cwd), stdout: "pipe", stderr: "inherit" });
  const [text, code] = await Promise.all([new Response(child.stdout).text(), child.exited]);
  if (code !== 0) throw new Error(`${cmd[0]} ${cmd[1]} exited with ${code}`);
  return text.trim();
}

export async function v8Artifacts(target) {
  const lock = await Bun.file(new URL("Cargo.lock", workspace)).text();
  const version = lock.match(/^name = "v8"\r?\nversion = "(\d+\.\d+\.\d+)"\r?$/m)?.[1];
  if (!version) throw new Error("Missing locked V8 version");
  const checksums = await Bun.file(
    new URL(`third_party/v8/rusty_v8_${version.replaceAll(".", "_")}.sha256`, source),
  ).text();
  const profile = "ptrcomp_sandbox_release_" + target;
  const artifact = (name) => {
    const sha = checksums
      .split(/\r?\n/)
      .find((line) => line.endsWith("  " + name))
      ?.split(" ")[0];
    if (!/^[0-9a-f]{64}$/.test(sha ?? ""))
      throw new Error("Unsupported Codex V8 target: " + target);
    return { name, sha };
  };
  return {
    version,
    archive: artifact(
      target.endsWith("-pc-windows-msvc")
        ? `rusty_v8_${profile}.lib.gz`
        : `librusty_v8_${profile}.a.gz`,
    ),
    binding: artifact(`src_binding_${profile}.rs`),
  };
}

export function checkDigest(file, bytes) {
  if (new Bun.CryptoHasher("sha256").update(bytes).digest("hex") !== file.sha) {
    throw new Error("Codex V8 checksum mismatch: " + file.name);
  }
}

async function v8Environment() {
  const target = (await output(workspace, "rustc", "-vV")).match(/^host: (\S+)/m)?.[1];
  if (!target || (process.env.CARGO_BUILD_TARGET && process.env.CARGO_BUILD_TARGET !== target)) {
    throw new Error("Build the Godex backend on the target host");
  }
  // 上游默认下载地址没有 Codex 的沙箱构建。使用锁定版本的 OpenAI 发行文件并校验缓存。
  const { version, archive, binding } = await v8Artifacts(target);
  const dir = fileURLToPath(new URL(`apps/zcode-gpui/target/godex-v8/${version}/`, root));
  await mkdir(dir, { recursive: true });
  async function verified(file) {
    const path = join(dir, file.name);
    const cached = Bun.file(path);
    if (await cached.exists()) {
      checkDigest(file, await cached.bytes());
      return path;
    }
    const response = await fetch(
      `https://github.com/openai/codex/releases/download/rusty-v8-v${version}/${file.name}?cache_bust=${Date.now()}`,
    );
    if (!response.ok) throw new Error(`Download ${file.name} failed: ${response.status}`);
    const bytes = await response.bytes();
    checkDigest(file, bytes);
    const temp = path + "." + process.pid;
    await Bun.write(temp, bytes);
    await rename(temp, path);
    return path;
  }
  return {
    RUSTY_V8_ARCHIVE: await verified(archive),
    RUSTY_V8_SRC_BINDING_PATH: await verified(binding),
  };
}

export async function verifySource() {
  const git = (cwd, ...args) => output(cwd, "git", ...args);
  const entry = await git(root, "ls-files", "--stage", "--", "upstream/codex");
  const revision = entry.match(/^160000 ([0-9a-f]{40}) 0\tupstream\/codex$/)?.[1];
  if (!revision || (await git(source, "rev-parse", "HEAD")) !== revision) {
    throw new Error(
      "Run git submodule update --init -- upstream/codex to restore the pinned source.",
    );
  }
  if (await git(source, "status", "--porcelain", "--untracked-files=no")) {
    throw new Error("The Codex checkout has tracked modifications. Build from the unmodified pin.");
  }
  return { workspace, revision };
}

export function targets(platform) {
  const bins = [
    ["app-server", "codex-app-server"],
    ["code-mode-host", "codex-code-mode-host"],
    ["exec-server-cli", "codex-exec-server"],
  ];
  if (platform === "win32") {
    for (const bin of [
      "codex-command-runner",
      "codex-windows-sandbox-setup",
      "codex-windows-managed-deny-probe",
    ]) {
      bins.push(["windows-sandbox-rs", bin]);
    }
  }
  return bins;
}

export function buildArgs(platform, release) {
  const bins = targets(platform);
  const crates = new Set(
    bins.map(([dir]) => (dir === "windows-sandbox-rs" ? "codex-windows-sandbox" : "codex-" + dir)),
  );
  return [
    "build",
    "--locked",
    "--profile",
    release ? "release" : "dev-small",
    ...Array.from(crates).flatMap((name) => ["-p", name]),
    ...bins.flatMap(([, name]) => ["--bin", name]),
  ];
}

// 上游主分支的占位版本会让模型服务返回旧目录。升级源码时一起核对发行线。
export function stampVersion(text, revision) {
  if (
    revision !== "8b7448bd1489ccff187abb4d59a35809f9fd020d" ||
    !/^version = "0\.0\.0"\r?$/m.test(text)
  ) {
    throw new Error("Review the Codex release version for this pin");
  }
  return text.replace(/^version = "0\.0\.0"(?=\r?$)/gm, 'version = "0.177.4-godex.8b7448b"');
}

async function versionedSource(revision) {
  const stage = new URL(`apps/zcode-gpui/target/src-${revision.slice(0, 8)}/`, root);
  await mkdir(stage, { recursive: true });
  const archive = fileURLToPath(new URL("source.tar", stage));
  await output(source, "git", "archive", "-o", archive, revision);
  try {
    await output(stage, "tar", "-xf", archive);
  } finally {
    await unlink(archive);
  }
  const dir = new URL("codex-rs/", stage);
  for (const file of ["Cargo.toml", "Cargo.lock"]) {
    const url = new URL(file, dir);
    await writeFile(url, stampVersion(await Bun.file(url).text(), revision));
  }
  return dir;
}

export async function buildSearch(out) {
  const result = await Bun.build({
    entrypoints: [fileURLToPath(new URL("scripts/godex-fff.mjs", root))],
    compile: { outfile: join(out, process.platform === "win32" ? "godex-fff.exe" : "godex-fff") },
    target: "bun",
    define: process.platform === "linux" ? { FFF_LIBC: JSON.stringify("gnu") } : {},
  });
  if (!result.success) throw new AggregateError(result.logs, "FFF build failed");
}

async function build() {
  const { revision } = await verifySource();
  const buildDir = await versionedSource(revision);
  const release = process.argv.includes("--release");
  const args = buildArgs(process.platform, release);
  if (process.argv.includes("--gc")) args.unshift("gc");
  const child = Bun.spawn(["cargo", ...args], {
    cwd: fileURLToPath(buildDir),
    env: {
      ...process.env,
      CARGO_TARGET_DIR:
        process.env.CARGO_TARGET_DIR ?? fileURLToPath(new URL("target/", workspace)),
      ...(await v8Environment()),
    },
    stdio: ["inherit", "inherit", "inherit"],
  });
  const code = await child.exited;
  if (code !== 0) throw new Error("Codex build exited with " + code);
  const metadata = await output(
    workspace,
    "cargo",
    "metadata",
    "--locked",
    "--no-deps",
    "--format-version",
    "1",
  );
  const profile = release ? "release" : "dev-small";
  const dir = join(JSON.parse(metadata).target_directory, profile);
  const out = fileURLToPath(
    new URL(`apps/zcode-gpui/target/${release ? "release" : "debug"}/codex/`, root),
  );
  await mkdir(out, { recursive: true });
  await buildSearch(out);
  for (const [, name] of targets(process.platform)) {
    const file = name + (process.platform === "win32" ? ".exe" : "");
    await copyFile(join(dir, file), join(out, file));
  }
  for (const file of ["NOTICE", "LICENSE"]) {
    await copyFile(new URL(file, source), join(out, file));
  }
  await writeFile(join(out, "revision.txt"), revision + "\n");
  process.stdout.write(`Staged Codex ${revision} in ${out}\n`);
}

if (import.meta.main) await build();
