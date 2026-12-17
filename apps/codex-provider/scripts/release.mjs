// The publishing job runs on a reviewed main commit after all target builds.
import { createHash } from "node:crypto";
import { readFile, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { assetName, targets } from "./install.mjs";

export function releaseManifest(manifest, commit, digests) {
  if (!/^[0-9a-f]{40}$/.test(commit)) throw new Error("Expected an immutable source commit.");
  const result = structuredClone(manifest);
  result.schemaVersion = "app.0.2";
  result.source.commit = commit;
  const runtimes = result.services[0].runtimes;
  const template = runtimes.release;
  for (const [family, key] of [["windows", "release"], ["unix", "release-unix"]]) {
    const pins = Object.entries(targets)
      .filter(([platform]) => platform.startsWith("win32-") === (family === "windows"))
      .map(([, target]) => {
        if (!/^[0-9a-f]{64}$/.test(digests[target])) throw new Error("Missing checksum for " + target);
        return target + ":" + digests[target];
      });
    const binary = "haas-codex-provider-" + commit;
    runtimes[key] = {
      ...template,
      workingDirectory: "apps/codex-provider",
      setup: ["node", "scripts/install.mjs", family, commit, ...pins].join(" "),
      command: family === "windows" ? ".\\dist\\" + binary + ".exe" : "./dist/" + binary,
    };
  }
  result.runtimeProfiles.push({ key: "release-unix", type: "localCommand" });
  result.data.targets.push({ service: "api", runtime: "release-unix", environment: "HOSTY_APP_DATA_DIR" });
  return result;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [source, directory, commit, output] = process.argv.slice(2);
  const manifest = JSON.parse(await readFile(source, "utf8"));
  const hashes = {};
  for (const target of Object.values(targets)) {
    const bytes = await readFile(join(directory, assetName(target)));
    if (!bytes.length) throw new Error("Empty provider executable for " + target);
    hashes[target] = createHash("sha256").update(bytes).digest("hex");
  }
  await writeFile(output, JSON.stringify(releaseManifest(manifest, commit, hashes), null, 2) + "\n");
}
