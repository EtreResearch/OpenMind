#!/usr/bin/env node
// Release helpers for .github/workflows/release.yml.
//
//   node scripts/release.mjs next-version
//       Print "version=<x.y.z>" and "previous=<tag>": the next patch after the newest vX.Y.Z tag,
//       or the version in src-tauri/tauri.conf.json when that is newer (raise it there to start
//       0.2.0 or 1.0.0), and the newest existing tag.
//   node scripts/release.mjs set-version <x.y.z>
//       Stamp a version into tauri.conf.json and package.json (in the CI checkout only).
//   node scripts/release.mjs notes --generated <file> [--previous <tag>] --release-out <file> --update-out <file>
//       Turn GitHub's generated release notes into the release page text and the short list shown
//       in the app's update prompt. Falls back to commit subjects when no pull request was merged.
//   node scripts/release.mjs manifest --dir <files> --version <x.y.z> --repo <owner/name> [--notes-file <file>]
//       Print latest.json, the update manifest OpenMind checks for new versions.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const confPath = path.join(root, "src-tauri", "tauri.conf.json");

/** Most changes listed in the update prompt. */
const MAX_UPDATE_NOTES = 12;

export function parse(v) {
  const m = /^v?(\d+)\.(\d+)\.(\d+)$/.exec(String(v).trim());
  return m ? m.slice(1).map(Number) : null;
}

export function compare(a, b) {
  for (let i = 0; i < 3; i++) if (a[i] !== b[i]) return a[i] - b[i];
  return 0;
}

/** The newest vX.Y.Z tag, by version number. */
export function latestTag(tags) {
  const released = tags.map((t) => t.trim()).filter((t) => t.startsWith("v") && parse(t));
  released.sort((a, b) => compare(parse(a), parse(b)));
  return released[released.length - 1] ?? "";
}

/** Next version from the configured one and the existing tags. */
export function nextVersion(configured, tags) {
  const base = parse(configured);
  if (!base) throw new Error(`tauri.conf.json has an invalid version: ${configured}`);
  const latest = parse(latestTag(tags));
  if (!latest || compare(base, latest) > 0) return base.join(".");
  return [latest[0], latest[1], latest[2] + 1].join(".");
}

/** Pull request titles from GitHub's generated notes ("* Fix X by @someone in https://…/pull/3"). */
export function noteItems(markdown) {
  return markdown
    .split("\n")
    .map((l) => /^\s*[*-]\s+(.*)$/.exec(l)?.[1])
    .filter(Boolean)
    .filter((t) => !/^@\S+ made their first contribution/.test(t))
    .map((t) => t.replace(/\s+by @\S+ in https?:\/\/\S+$/, "").trim())
    .filter(Boolean);
}

/** Commit subjects without squash-merge suffixes such as " (#12)". */
export function cleanSubjects(subjects) {
  return subjects.map((s) => s.trim().replace(/\s+\(#\d+\)$/, "")).filter(Boolean);
}

/**
 * The release page text and the update prompt's list. GitHub's notes list merged pull requests;
 * changes pushed straight to main only show up as commits.
 */
export function releaseNotes(generated, commits) {
  const prs = noteItems(generated);
  const changes = prs.length ? prs : cleanSubjects(commits);
  const shown = changes.slice(0, MAX_UPDATE_NOTES).map((t) => `- ${t}`);
  if (changes.length > MAX_UPDATE_NOTES) shown.push(`- …and ${changes.length - MAX_UPDATE_NOTES} more`);
  const update = shown.join("\n");
  const release =
    prs.length || !changes.length ? generated.trim() : `## What's changed\n\n${update}\n\n${generated.trim()}`.trim();
  return { release, update };
}

/** Release files by update target. Names are set by the workflow's "Collect installers" step. */
const TARGETS = [
  ["darwin-aarch64", "OpenMind_macOS_AppleSilicon.app.tar.gz"],
  ["darwin-x86_64", "OpenMind_macOS_Intel.app.tar.gz"],
  ["windows-x86_64-nsis", "OpenMind_Windows_x64_setup.exe"],
  ["windows-x86_64-msi", "OpenMind_Windows_x64.msi"],
  // For a Windows install that does not know which installer it came from.
  ["windows-x86_64", "OpenMind_Windows_x64_setup.exe"],
];

export function manifest({ dir, version, repo, notes = "", date = new Date() }) {
  if (!parse(version)) throw new Error(`invalid version: ${version}`);
  const platforms = {};
  for (const [target, file] of TARGETS) {
    const sig = path.join(dir, `${file}.sig`);
    if (!fs.existsSync(path.join(dir, file)) || !fs.existsSync(sig)) continue;
    platforms[target] = {
      signature: fs.readFileSync(sig, "utf8").trim(),
      url: `https://github.com/${repo}/releases/download/v${version}/${file}`,
    };
  }
  const missing = TARGETS.map(([t]) => t).filter((t) => !platforms[t]);
  if (missing.length) throw new Error(`no signed update package for ${missing.join(", ")} in ${dir}`);
  return { version, notes, pub_date: date.toISOString().replace(/\.\d{3}Z$/, "Z"), platforms };
}

function git(...args) {
  return execFileSync("git", args, { cwd: root, encoding: "utf8" });
}

function arg(args, name, required = true) {
  const i = args.indexOf(`--${name}`);
  const value = i >= 0 ? args[i + 1] : undefined;
  if (required && !value) throw new Error(`missing --${name}`);
  return value;
}

function main(argv) {
  const [cmd, ...args] = argv;
  if (cmd === "next-version") {
    const configured = JSON.parse(fs.readFileSync(confPath, "utf8")).version;
    const tags = git("tag", "--list", "v[0-9]*").split("\n");
    console.log(`version=${nextVersion(configured, tags)}`);
    console.log(`previous=${latestTag(tags)}`);
  } else if (cmd === "set-version") {
    const version = args[0];
    if (!parse(version)) throw new Error(`invalid version: ${version}`);
    for (const file of [confPath, path.join(root, "package.json")]) {
      const json = JSON.parse(fs.readFileSync(file, "utf8"));
      json.version = version;
      fs.writeFileSync(file, JSON.stringify(json, null, 2) + "\n");
    }
    console.log(`version ${version}`);
  } else if (cmd === "notes") {
    const generated = fs.readFileSync(arg(args, "generated"), "utf8");
    const previous = arg(args, "previous", false);
    const range = previous ? [`${previous}..HEAD`] : ["-n", "30", "HEAD"];
    const commits = git("log", "--no-merges", "--format=%s", ...range).split("\n");
    const { release, update } = releaseNotes(generated, commits);
    fs.writeFileSync(arg(args, "release-out"), release + "\n");
    fs.writeFileSync(arg(args, "update-out"), update);
    console.log(update || "(no changes listed)");
  } else if (cmd === "manifest") {
    const notesFile = arg(args, "notes-file", false);
    const notes = notesFile ? fs.readFileSync(notesFile, "utf8").trim() : "";
    const m = manifest({ dir: arg(args, "dir"), version: arg(args, "version"), repo: arg(args, "repo"), notes });
    console.log(JSON.stringify(m, null, 2));
  } else {
    console.error("usage: release.mjs next-version | set-version <x.y.z> | notes … | manifest …  (see the top of this file)");
    process.exit(2);
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    main(process.argv.slice(2));
  } catch (e) {
    console.error(e.message);
    process.exit(1);
  }
}
