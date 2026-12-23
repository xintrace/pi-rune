#!/usr/bin/env node
// Downloads the pinned Pi runtime release and stages its complete distribution directory.
//
// Usage: node scripts/fetch-pi.mjs --dest <directory> [--target darwin-arm64] [--archive <file>]

import { createHash } from "node:crypto";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const root = join(fileURLToPath(new URL("..", import.meta.url)));
const version = readFileSync(join(root, "PI_VERSION"), "utf8").trim();

const RELEASES = {
  "1.11.0": {
    "darwin-arm64": "44628583b354ea6ed3652befc8fbedffdea637086cd845d2e10e8347f2436621",
    "darwin-x64": "7a3dd4a2cc6ff92cca33553004b7137ed085c014eb6df0e902f9d0fe046f72ef",
    "linux-arm64": "d13dfb0ea87bbac2b740b7a290e44aeded314aef8376a709cb01254528186ca9",
    "linux-x64": "347e2f9f2a33eca08b60587e227ea9262772bf1f344708a9b7fc31f7d2bcb6ba",
    "windows-arm64": "83f550a7f79a390394ece85068c71aae527a70c9282040db0af3253eac846464",
    "windows-x64": "551ef784e8cb1e9ad72fe0ba266302072517794e695db2463c1b6f5a39115811",
  },
};

function hostTarget() {
  const os = { darwin: "darwin", linux: "linux", win32: "windows" }[process.platform];
  const arch = { arm64: "arm64", x64: "x64" }[process.arch];
  if (!os || !arch) throw new Error(`unsupported Pi host: ${process.platform}-${process.arch}`);
  return `${os}-${arch}`;
}

function parseArgs(argv) {
  const out = { dest: null, target: hostTarget(), archive: null };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--dest" || arg === "--target" || arg === "--archive") {
      const value = argv[i + 1];
      if (!value) throw new Error(`${arg} requires a value`);
      out[arg.slice(2)] = value;
      i += 1;
    } else if (arg === "--help" || arg === "-h") {
      console.log("Usage: node scripts/fetch-pi.mjs --dest <directory> [--target <target>] [--archive <file>]");
      process.exit(0);
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }
  if (!out.dest) throw new Error("--dest is required");
  return out;
}

function sha256(path) {
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

async function download(url, destination) {
  console.log(`fetch-pi: downloading ${url}`);
  const response = await fetch(url, { redirect: "follow" });
  if (!response.ok) throw new Error(`download failed (${response.status} ${response.statusText}): ${url}`);
  const bytes = new Uint8Array(await response.arrayBuffer());
  mkdirSync(dirname(destination), { recursive: true });
  const partial = `${destination}.partial`;
  writeFileSync(partial, bytes);
  renameSync(partial, destination);
}

function extract(archive, destination) {
  const result = spawnSync("tar", ["-xf", archive, "-C", destination], { stdio: "inherit" });
  if (!result.error && result.status === 0) return;
  if (process.platform === "win32" && archive.endsWith(".zip")) {
    const quote = (value) => value.replaceAll("'", "''");
    const command = `Expand-Archive -LiteralPath '${quote(archive)}' -DestinationPath '${quote(destination)}' -Force`;
    const fallback = spawnSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", command], { stdio: "inherit" });
    if (fallback.error) throw fallback.error;
    if (fallback.status === 0) return;
    throw new Error(`PowerShell Expand-Archive failed with exit code ${fallback.status}`);
  }
  if (result.error) throw result.error;
  throw new Error(`tar failed with exit code ${result.status}`);
}

function findPi(directory) {
  const executable = process.platform === "win32" ? "pi.exe" : "pi";
  const entries = readdirSync(directory, { withFileTypes: true });
  for (const entry of entries) {
    const path = join(directory, entry.name);
    if (entry.isFile() && entry.name === executable) return { executable: path, root: directory };
  }
  for (const entry of entries) {
    if (!entry.isDirectory()) continue;
    const found = findPi(join(directory, entry.name));
    if (found) return found;
  }
  return null;
}

const args = parseArgs(process.argv.slice(2));
const sums = RELEASES[version];
if (!sums) throw new Error(`Pi ${version} has no pinned checksums in scripts/fetch-pi.mjs`);
const expected = sums[args.target];
if (!expected) throw new Error(`unsupported Pi target: ${args.target}`);

const extension = args.target.startsWith("windows-") ? "zip" : "tar.gz";
const asset = `pi-${args.target}.${extension}`;
const cached = join(root, "target", "pi-cache", version, asset);
let archive = args.archive ? resolve(args.archive) : cached;

if (!existsSync(archive)) {
  if (args.archive) throw new Error(`Pi archive not found: ${archive}`);
  const url = `https://github.com/earendil-works/pi/releases/download/v${version}/${asset}`;
  await download(url, cached);
  archive = cached;
}

let actual = sha256(archive);
if (actual !== expected && !args.archive) {
  const url = `https://github.com/earendil-works/pi/releases/download/v${version}/${asset}`;
  await download(url, cached);
  archive = cached;
  actual = sha256(archive);
}
if (actual !== expected) {
  throw new Error(`Pi archive checksum mismatch for ${basename(archive)}: expected ${expected}, got ${actual}`);
}

const staging = mkdtempSync(join(tmpdir(), "pi-rune-pi-"));
try {
  extract(archive, staging);
  const found = findPi(staging);
  if (!found) throw new Error(`no Pi executable found in ${archive}`);
  const versionCheck = spawnSync(found.executable, ["--version"], { encoding: "utf8" });
  if (versionCheck.status !== 0) {
    throw new Error(`Pi ${version} failed its version check: ${versionCheck.stderr || versionCheck.error}`);
  }
  if (!versionCheck.stdout.includes(version)) {
    throw new Error(`Pi reported ${JSON.stringify(versionCheck.stdout.trim())}, expected ${version}`);
  }

  const destination = join(resolve(args.dest), "pi");
  rmSync(destination, { recursive: true, force: true });
  cpSync(found.root, destination, { recursive: true });
  if (process.platform !== "win32") {
    const installed = join(destination, basename(found.executable));
    if (!statSync(installed).isFile()) throw new Error(`Pi executable missing after staging: ${installed}`);
  }
  console.log(`fetch-pi: staged Pi ${version} (${args.target}) in ${destination}`);
} finally {
  rmSync(staging, { recursive: true, force: true });
}
