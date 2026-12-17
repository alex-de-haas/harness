import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { Readable } from "node:stream";
import { test } from "node:test";
import { assetName, install, targets } from "./install.mjs";
import { releaseManifest } from "./release.mjs";

const source = JSON.parse(await readFile(new URL("../manifest.json", import.meta.url), "utf8"));
const commit = "a".repeat(40);
const hashes = Object.fromEntries(Object.values(targets).map(target => [target, createHash("sha256").update(target).digest("hex")]));
const manifest = releaseManifest(source, commit, hashes);

test("the release pins exactly the native targets built by CI", async () => {
  const workflow = await readFile(new URL("../../../.github/workflows/codex-provider.yml", import.meta.url), "utf8");
  const built = Array.from(workflow.matchAll(/^\s*target: ([\w-]+)\s*$/gm), match => match[1]);
  assert.deepEqual(built.sort(), Object.values(targets).sort());
  for (const target of built) {
    assert.throws(() => releaseManifest(source, commit, { ...hashes, [target]: undefined }), /Missing checksum/);
  }
});

test("only the reviewed release profiles use the binary bootstrap", () => {
  assert.equal(manifest.schemaVersion, "app.0.2");
  assert.equal(manifest.source.commit, commit);
  assert.deepEqual(manifest.services[0].runtimes.dev, source.services[0].runtimes.dev);
  assert.throws(() => releaseManifest(source, "main", hashes));
  assert.throws(() => releaseManifest(source, commit, {}));
});

for (const [platform, target] of Object.entries(targets)) {
  test("verified, cached and recoverable setup for " + platform, async t => {
    const root = await mkdtemp(join(tmpdir(), "provider-bootstrap-"));
    t.after(() => rm(root, { recursive: true, force: true }));
    const directory = join(root, "dist");
    const runtime = manifest.services[0].runtimes[platform.startsWith("win32-") ? "release" : "release-unix"];
    const args = runtime.setup.split(" ").slice(2);
    const fetch = async url => {
      assert.equal(url, "https://github.com/alex-de-haas/harness/releases/download/codex-provider-" + commit + "/" + assetName(target));
      return Readable.from([Buffer.from(target)]);
    };
    const path = await install(directory, args, platform, fetch);
    assert.equal(basename(path), runtime.command.split(/[/\\]/).pop());
    assert.equal(await readFile(path, "utf8"), target);
    await install(directory, args, platform, async () => assert.fail("Fetched an already verified executable"));
    await writeFile(path, "damaged");
    await assert.rejects(install(directory, args, platform, async () => Readable.from(["bad"])), /checksum mismatch/);
    assert.equal(await readFile(path, "utf8"), "damaged");
    assert.deepEqual(await readdir(directory), [basename(path)]);
    await install(directory, args, platform, fetch);
    assert.equal(await readFile(path, "utf8"), target);
    await assert.rejects(install(directory, args, "unsupported", fetch));
    await assert.rejects(install(directory, args.slice(0, 2), platform, fetch));
  });
}
