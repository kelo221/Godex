import { DiagnosticsManager } from "@zcode/bootstrap/diagnostics";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { LanguageServer, findDiagnosticsRoot } from "@zcode/adapters/lsp";
import { realpath, readFile, stat } from "node:fs/promises";
import { extname, relative, resolve, isAbsolute, sep } from "node:path";

// rustup 的代理文件可能存在但当前工具链没有组件。只借用已安装的分析器，不切换项目工具链。
export async function rustAnalyzer(run = promisify(execFile)) {
  const opts = { windowsHide: true, timeout: 3000 };
  try {
    await run("rust-analyzer", ["--version"], opts);
    return;
  } catch {
    try {
      const file = (
        await run("rustup", ["which", "--toolchain", "stable", "rust-analyzer"], opts)
      ).stdout.trim();
      if (isAbsolute(file)) return file;
    } catch {
      return;
    }
  }
}

function inside(root, file) {
  const part = relative(root, file);
  return part && part !== ".." && !part.startsWith(".." + sep) && !isAbsolute(part);
}

async function syntax(filePath) {
  const ext = extname(filePath).slice(1).toLowerCase();
  const loader = { mts: "ts", cts: "ts", mjs: "js", cjs: "js" }[ext] ?? ext;
  if (!["ts", "tsx", "js", "jsx", "json"].includes(loader)) {
    return {
      filePath,
      availability: "unavailable",
      note: "Project diagnostics require Full access and a supported language server.",
    };
  }
  const text = await readFile(filePath, "utf8");
  try {
    if (loader === "json") JSON.parse(text);
    else new Bun.Transpiler({ loader, macros: false }).scan(text);
    return { filePath, check: "syntax", errorCount: 0 };
  } catch (error) {
    return {
      filePath,
      check: "syntax",
      errorCount: 1,
      message: String(error.errors?.[0] ?? error).slice(0, 600),
    };
  }
}

export async function diagnose(workspace, args, project) {
  const invalid = { ok: false, text: "Expected 1–20 existing workspace files up to 2 MiB each." };
  if (
    !Array.isArray(args?.paths) ||
    Object.keys(args).length !== 1 ||
    args.paths.length < 1 ||
    args.paths.length > 20
  )
    return invalid;
  let manager;
  try {
    const root = await realpath(workspace);
    const files = [];
    for (const path of args.paths) {
      if (typeof path !== "string" || !path.trim() || path.length > 4096) return invalid;
      const target = resolve(root, path);
      if (!inside(root, target)) return invalid;
      const file = await realpath(target);
      if (!inside(root, file)) return invalid;
      const info = await stat(file);
      if (!info.isFile() || info.size > 2097152) return invalid;
      files.push(file);
    }
    const results = [];
    const lsp = [];
    for (const file of files) {
      if (!project || extname(file) === ".json") results.push(await syntax(file));
      else lsp.push(file);
    }
    if (lsp.length) {
      const rust = lsp.some((f) => extname(f) === ".rs") ? await rustAnalyzer() : undefined;
      manager = new DiagnosticsManager({
        createServer: (spec, root) =>
          new LanguageServer({
            root,
            spec: rust && spec.id === "rust-analyzer" ? { ...spec, command: rust } : spec,
          }),
        isWorkspaceBusy: () => false,
        findRoot: async (spec, file) => {
          const found = await findDiagnosticsRoot(spec, file, {
            cargoWorkspaceRoot: async () => undefined,
          });
          if (!found) return;
          const actual = await realpath(found);
          if (actual === root || inside(root, actual)) return actual;
        },
      });
      const port = manager.portFor({ workspaceKey: root });
      const deadline = Date.now() + 25000;
      const rs = lsp.filter((file) => extname(file) === ".rs");
      // 冷启动期间 rust-analyzer 可能忽略检查请求，先等待当前文档的诊断就绪。
      while (rs.length && Date.now() < deadline - 12000) {
        const quick = await port.collect({
          files: rs,
          mode: "quick",
          deadline: Math.min(deadline, Date.now() + 3000),
        });
        if (
          quick.every(
            (r) =>
              r.freshness === "confirmed" ||
              ["unavailable", "unsupported"].includes(r.availability),
          )
        )
          break;
        await Bun.sleep(300);
      }
      const reports = await port.collect({ files: lsp, mode: "full", deadline });
      for (const report of reports) {
        if (report.availability === "unavailable" || report.availability === "unsupported") {
          const fallback = await syntax(report.filePath);
          if (fallback.check === "syntax") {
            results.push({ ...fallback, note: report.note });
            continue;
          }
        }
        results.push({ ...report, diagnostics: report.diagnostics.slice(0, 10) });
      }
    }
    let text = JSON.stringify({ files: results });
    if (Buffer.byteLength(text) > 19000)
      text = JSON.stringify({
        truncated: true,
        files: results.map((r) => ({
          filePath: relative(root, r.filePath).slice(0, 180),
          availability: r.availability,
          errorCount: r.errorCount,
          warningCount: r.warningCount,
        })),
      });
    return {
      ok: results.some(
        (r) =>
          r.check === "syntax" ||
          (r.availability === "ok" && (r.check !== "incomplete" || r.errorCount > 0)),
      ),
      text,
    };
  } catch {
    return invalid;
  } finally {
    await manager?.close();
  }
}
