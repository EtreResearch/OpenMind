#!/usr/bin/env node
// Fetches the engine of the built-in AI: `llama-server` from llama.cpp's official builds.
//
// The installers ship it in an `llm` folder, and OpenMind runs it as a helper process (see
// crates/openmind-core/src/llm_server.rs). This script downloads the pinned build for the target,
// checks it, copies the files the server needs into src-tauri/llm/ and writes
// src-tauri/tauri.llm.conf.json, which `tauri build --config` merges into the main config.
// Development builds find src-tauri/llm/ on their own: run this once.
//
// Usage: node scripts/stage-llama-server.mjs [--target <rust-triple>]

import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

// llama.cpp v1.1.1. Before moving to a newer build: v1.2.0 and later have none for Intel Macs.
const BUILD = "b12977";
const TARGETS = {
  "aarch64-apple-darwin": {
    archive: "macos-arm64.tar.gz",
    sha256: "3eca6041c3a4e1a42c56136c34b88c55f5dc52028b8947f3e688548de1d7b1c9",
  },
  "x86_64-apple-darwin": {
    archive: "macos-x64.tar.gz",
    sha256: "3c8fd1a9910907f13bb47481499222bad2ad47d23772347cb1c16663ace83a0f",
  },
  // Vulkan drives graphics cards of every brand. Without one, it runs on the processor.
  "x86_64-pc-windows-msvc": {
    archive: "win-vulkan-x64.zip",
    sha256: "7eb25d19b6279242eadcd6bca45a1ffb2660b7de7fe074014ae6e2dc739c511f",
  },
  // For development and tests; there are no Linux releases.
  "x86_64-unknown-linux-gnu": {
    archive: "ubuntu-x64.tar.gz",
    sha256: "59087e9af2e630a53bc41949c297b69a34d8c2b5aa6b60e1aa1fe11804d0a76b",
  },
};

// The archives hold two dozen programs. These are the server, the libraries it needs (by the names
// they are linked with) and the licences.
const NEEDED = {
  darwin: /^(LICENSE|llama-server|libllama-server-impl\.dylib|lib(llama|llama-common|mtmd|ggml[a-z-]*)\.1\.dylib)$/,
  linux:
    /^(LICENSE|llama-server|libllama-server-impl\.so|lib(llama|llama-common|mtmd|ggml|ggml-base)\.so\.1|libggml-cpu-\w+\.so)$/,
  windows:
    /^(LICENSE.*|llama-server\.exe|(llama-server-impl|llama|llama-common|mtmd|ggml|ggml-base|ggml-vulkan|ggml-cpu-\w+|libomp)\.dll)$/,
};

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const args = process.argv.slice(2);
const target = args.includes("--target") ? args[args.indexOf("--target") + 1] : hostTarget();
const build = TARGETS[target];
if (!build) throw new Error(`no llama.cpp build for ${target}`);
const os = ["darwin", "linux", "windows"].find((os) => target.includes(os));

function hostTarget() {
  const cpu = { arm64: "aarch64", x64: "x86_64" }[process.arch];
  return `${cpu}-${{ darwin: "apple-darwin", win32: "pc-windows-msvc" }[process.platform] ?? "unknown-linux-gnu"}`;
}

const sha256 = (file) => crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");

const cache = path.join(process.env.CARGO_TARGET_DIR ?? path.join(root, "target"), "llama-server");
const archive = path.join(cache, `llama-${BUILD}-bin-${build.archive}`);
fs.mkdirSync(cache, { recursive: true });
if (!fs.existsSync(archive) || sha256(archive) !== build.sha256) {
  const url = `https://github.com/ggml-org/llama.cpp/releases/download/${BUILD}/${path.basename(archive)}`;
  console.log(`Downloading ${url}`);
  execFileSync("curl", ["-fsSL", "--retry", "5", "-o", archive, url], { stdio: "inherit" });
  const actual = sha256(archive);
  if (actual !== build.sha256) throw new Error(`${archive} has SHA-256 ${actual}, expected ${build.sha256}`);
}

const unpacked = path.join(cache, "unpacked");
fs.rmSync(unpacked, { recursive: true, force: true });
fs.mkdirSync(unpacked);
// Windows: its own tar reads zip files, the one that comes with Git doesn't.
const tar = process.platform === "win32" ? path.join(process.env.SystemRoot, "System32", "tar.exe") : "tar";
execFileSync(tar, ["-xf", archive, "-C", unpacked], { stdio: "inherit" });
const [top] = fs.readdirSync(unpacked);
const from = archive.endsWith(".zip") ? unpacked : path.join(unpacked, top);

const outDir = path.join(root, "src-tauri", "llm");
fs.rmSync(outDir, { recursive: true, force: true });
fs.mkdirSync(outDir);
const sources = fs
  .readdirSync(from)
  .filter((name) => NEEDED[os].test(name))
  .map((name) => path.join(from, name));
// The Windows archive lacks llama.cpp's own licence, which every copy has to include.
if (os === "windows") sources.push(path.join(root, "scripts", "llama.cpp", "LICENSE"), ...microsoftRuntime());
// Copies what a link points to, under the name of the link.
for (const file of sources) fs.copyFileSync(file, path.join(outDir, path.basename(file)));
fs.rmSync(unpacked, { recursive: true, force: true });

// The engine needs Microsoft's C++ runtime, which not every computer has. Visual Studio comes with
// the files to ship.
function microsoftRuntime() {
  const vswhere = path.join(process.env["ProgramFiles(x86)"], "Microsoft Visual Studio", "Installer", "vswhere.exe");
  return ["msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"].map((dll) => {
    const pattern = `VC\\Redist\\MSVC\\*\\x64\\Microsoft.VC*.CRT\\${dll}`;
    const found = execFileSync(vswhere, ["-latest", "-products", "*", "-find", pattern], { encoding: "utf8" })
      .split(/\r?\n/)
      .filter(Boolean)
      .sort((a, b) => a.localeCompare(b, "en", { numeric: true }));
    if (found.length === 0) throw new Error(`Visual Studio has no ${dll}`);
    return found.at(-1);
  });
}

const files = fs.readdirSync(outDir).sort();
if (!files.includes("LICENSE")) throw new Error(`the llama.cpp build for ${target} comes without its licence`);
if (os === "darwin" && process.platform === "darwin") {
  // The Intel build comes without any signature.
  const code = files.filter((f) => f !== "LICENSE").map((f) => path.join(outDir, f));
  execFileSync("codesign", ["--force", "--sign", "-", ...code], { stdio: "inherit" });
}

const config = { bundle: { resources: Object.fromEntries(files.map((f) => [`llm/${f}`, `llm/${f}`])) } };
fs.writeFileSync(path.join(root, "src-tauri", "tauri.llm.conf.json"), JSON.stringify(config, null, 2) + "\n");
const size = files.reduce((n, f) => n + fs.statSync(path.join(outDir, f)).size, 0);
console.log(`Staged llama.cpp ${BUILD} for ${target} (${(size / 1e6).toFixed(0)} MB): ${files.join(", ")}`);
