// Called once by Core's localCommand setup, never as the running service.
// The reviewed manifest pins this source checkout and the per-platform SHA-256.
import { createHash, randomUUID } from "node:crypto";
import { createReadStream, createWriteStream } from "node:fs";
import { chmod, lstat, mkdir, rename, unlink } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { Transform } from "node:stream";
import { pipeline } from "node:stream/promises";
import { fileURLToPath } from "node:url";

export const providers = ["codex-provider", "claude-code-provider", "ollama-provider"];
export const targets = {
  "win32-x64": "x86_64-pc-windows-msvc",
  "linux-x64": "x86_64-unknown-linux-gnu",
  "linux-arm64": "aarch64-unknown-linux-gnu",
  // macOS arm64 release builds are paused in providers.yml.
};

export const assetName = (provider, target) => "haas-" + provider + "-" + target + (target.endsWith("-msvc") ? ".exe" : "");
const maximum = 128 * 1024 * 1024;
const hosts = new Set(["github.com", "release-assets.githubusercontent.com", "objects.githubusercontent.com"]);

async function download(url) {
  const signal = AbortSignal.timeout(120000);
  for (let count = 0; count <= 3; count++) {
    const next = new URL(url);
    if (next.protocol !== "https:" || !hosts.has(next.host) || next.username || next.password) {
      throw new Error("Untrusted release asset location.");
    }
    const response = await fetch(next, { redirect: "manual", signal });
    if (response.status === 200 && response.body) return response.body;
    await response.body?.cancel();
    if (![301, 302, 303, 307, 308].includes(response.status) || !response.headers.get("location")) {
      throw new Error("Provider download failed (HTTP " + response.status + ").");
    }
    url = new URL(response.headers.get("location"), next);
  }
  throw new Error("Too many redirects for provider download.");
}

async function cached(file, digest) {
  const stat = await lstat(file).catch(error => {
    if (error.code !== "ENOENT") throw error;
  });
  if (!stat) return false;
  if (!stat.isFile() || stat.nlink !== 1) throw new Error("Unsafe provider executable.");
  if (stat.size > maximum) return false;
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(file)) hash.update(chunk);
  return hash.digest("hex") === digest;
}

export async function install(directory, args, platform, fetchAsset = download) {
  const [provider, family, commit, ...hashes] = args;
  if (!providers.includes(provider)) throw new Error("Unknown provider.");
  const target = targets[platform];
  if (!target || family !== (platform.startsWith("win32-") ? "windows" : "unix")) {
    throw new Error("Choose release for Windows x64 or release-unix for Linux x64/arm64.");
  }
  const digest = hashes.find(entry => entry.startsWith(target + ":"))?.split(":")[1];
  if (!/^[a-f0-9]{40}$/.test(commit) || !/^[a-f0-9]{64}$/.test(digest)) throw new Error("Missing release pin.");
  await mkdir(directory, { mode: 0o700 }).catch(error => {
    if (error.code !== "EEXIST") throw error;
  });
  if (!(await lstat(directory)).isDirectory()) throw new Error("Unsafe provider directory.");
  const output = join(directory, "haas-" + provider + "-" + commit + (family === "windows" ? ".exe" : ""));
  if (await cached(output, digest)) {
    if (platform !== "win32-x64") await chmod(output, 0o700);
    return output;
  }
  const url = "https://github.com/alex-de-haas/harness/releases/download/" + provider + "-" + commit + "/" + assetName(provider, target);
  const bytes = await fetchAsset(url);
  const temp = join(directory, "." + randomUUID());
  try {
    let count = 0;
    const hash = createHash("sha256");
    const verify = new Transform({
      transform(chunk, _encoding, done) {
        count += chunk.length;
        if (count > maximum) return done(new Error("Oversized provider executable."));
        hash.update(chunk);
        done(null, chunk);
      },
    });
    await pipeline(bytes, verify, createWriteStream(temp, { flags: "wx", mode: 0o600 }));
    if (!count || hash.digest("hex") !== digest) throw new Error("Provider executable checksum mismatch.");
    if (platform !== "win32-x64") await chmod(temp, 0o700);
    await rename(temp, output);
    return output;
  } finally {
    await unlink(temp).catch(error => { if (error.code !== "ENOENT") throw error; });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const directory = join(dirname(fileURLToPath(import.meta.url)), "..", "apps", process.argv[2] ?? "", "dist");
  await install(directory, process.argv.slice(2), process.platform + "-" + process.arch);
}
