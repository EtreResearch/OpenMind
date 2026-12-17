#!/usr/bin/env node
// Copies the sherpa-onnx / ONNX Runtime shared libraries next to the app bundle.
//
// sherpa-onnx is linked dynamically (linking ONNX Runtime statically next to whisper.cpp breaks
// at runtime), so the installers must ship its libraries. The sherpa-onnx-sys build script puts
// them in target/<triple>/release. This script copies the ones the app links against into
// src-tauri/native/ and writes src-tauri/tauri.native.conf.json, which `tauri build --config`
// merges into the main config:
//   macOS   → bundle.macOS.frameworks  (Contents/Frameworks, found via @executable_path/../Frameworks)
//   Windows → bundle.resources         (installed next to OpenMind.exe)
//   Linux   → bundle.linux.*.files     (/usr/lib/openmind, plus rpath $ORIGIN for AppImage)
//
// Usage: node scripts/stage-native-libs.mjs [--target <rust-triple>] [--profile release]

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const args = process.argv.slice(2);
const opt = (name, fallback) => {
  const i = args.indexOf(`--${name}`);
  return i >= 0 ? args[i + 1] : fallback;
};
const target = opt("target", process.env.TAURI_TARGET ?? "");
const profile = opt("profile", "release");

const targetDir = process.env.CARGO_TARGET_DIR ?? path.join(root, "target");
const libDir = target ? path.join(targetDir, target, profile) : path.join(targetDir, profile);
const os = target
  ? target.includes("apple")
    ? "macos"
    : target.includes("windows")
      ? "windows"
      : "linux"
  : { darwin: "macos", win32: "windows" }[process.platform] ?? "linux";

if (!fs.existsSync(libDir)) {
  console.error(`${libDir} does not exist. Build first, e.g. cargo build --release -p sherpa-onnx-sys${target ? ` --target ${target}` : ""}`);
  process.exit(1);
}

const outDir = path.join(root, "src-tauri", "native");
fs.rmSync(outDir, { recursive: true, force: true });
fs.mkdirSync(outDir, { recursive: true });

const isNative = (name) => /sherpa-onnx|onnxruntime/i.test(name);
const all = fs.readdirSync(libDir).filter(isNative);

function otool(flag, file) {
  return execFileSync("otool", [flag, file], { encoding: "utf8" }).split("\n").slice(1);
}

let files = [];
if (os === "macos") {
  // Ship only what the binary references: the install names of the two libraries Rust links
  // (sherpa-onnx-c-api, onnxruntime) and their @rpath dependencies.
  const wanted = new Set();
  const queue = ["libsherpa-onnx-c-api.dylib", "libonnxruntime.dylib"].filter((f) => all.includes(f));
  if (queue.length < 2) throw new Error(`expected sherpa-onnx and onnxruntime dylibs in ${libDir}, found: ${all.join(", ")}`);
  while (queue.length) {
    const file = path.join(libDir, queue.shift());
    const id = otool("-D", file).map((l) => l.trim()).find(Boolean) ?? path.basename(file);
    const name = path.basename(id);
    if (wanted.has(name)) continue;
    wanted.add(name);
    const src = fs.existsSync(path.join(libDir, name)) ? path.join(libDir, name) : file;
    fs.copyFileSync(src, path.join(outDir, name));
    for (const line of otool("-L", file)) {
      const dep = line.trim().split(" ")[0];
      if (dep.startsWith("@rpath/")) {
        const depName = path.basename(dep);
        if (!wanted.has(depName) && fs.existsSync(path.join(libDir, depName))) queue.push(depName);
      }
    }
  }
  files = [...wanted];
} else if (os === "windows") {
  files = all.filter((f) => f.toLowerCase().endsWith(".dll"));
  for (const f of files) fs.copyFileSync(path.join(libDir, f), path.join(outDir, f));
} else {
  // Real files only (skip unversioned symlink copies that point at the same library).
  files = all.filter((f) => f.includes(".so"));
  for (const f of files) fs.copyFileSync(path.join(libDir, f), path.join(outDir, f));
}

if (files.length === 0) throw new Error(`no sherpa-onnx libraries found in ${libDir}`);

const rel = (f) => `native/${f}`;
let config;
if (os === "macos") {
  config = { bundle: { macOS: { frameworks: files.map(rel) } } };
} else if (os === "windows") {
  config = { bundle: { resources: Object.fromEntries(files.map((f) => [rel(f), f])) } };
} else {
  const map = Object.fromEntries(files.map((f) => [`/usr/lib/openmind/${f}`, rel(f)]));
  config = { bundle: { linux: { deb: { files: map }, rpm: { files: map }, appimage: { files: map } } } };
}

fs.writeFileSync(path.join(root, "src-tauri", "tauri.native.conf.json"), JSON.stringify(config, null, 2) + "\n");
console.log(`Staged ${files.length} native libraries for ${os}: ${files.join(", ")}`);
