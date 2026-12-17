import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFile, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { Readable } from "node:stream";
import { test } from "node:test";
import { assetName, install, providers, targets } from "./install.mjs";
import { releaseManifest, shouldPublish } from "./release.mjs";

const commit = "a".repeat(40);
const hashes = Object.fromEntries(Object.values(targets).map(target => [target, createHash("sha256").update(target).digest("hex")]));

test("the release pins exactly the native targets built by CI", async () => {
  const workflow = await readFile(new URL("../.github/workflows/providers.yml", import.meta.url), "utf8");
  const built = Array.from(workflow.matchAll(/^\s*target: ([\w-]+)\s*$/gm), match => match[1]);
  assert.deepEqual(built.sort(), Object.values(targets).sort());
});

for (const provider of process.env.PROVIDER ? [process.env.PROVIDER] : providers) {
  assert.ok(providers.includes(provider));
  const app = "apps/" + provider;
  const source = JSON.parse(await readFile(new URL("../" + app + "/manifest.json", import.meta.url), "utf8"));
  const manifest = releaseManifest(source, commit, hashes);

  test(provider + " publishes once per version even after shared changes or retries", () => {
    assert.ok(shouldPublish(source));
    assert.equal(shouldPublish(source, manifest), false);
    assert.ok(shouldPublish({ ...source, version: "0.10.0" }, { ...manifest, version: "0.9.9" }));
    assert.throws(() => shouldPublish({ ...source, version: "0.0.0" }, manifest), /must increase/);
    assert.throws(() => shouldPublish({ ...source, version: "1.0" }, manifest));
  });

  test(provider + " uses its own pinned preview and leaves the source profile alone", () => {
    assert.equal(manifest.id, "haas." + provider);
    assert.equal(manifest.schemaVersion, "app.0.2");
    assert.equal(manifest.source.commit, commit);
    assert.ok(manifest.source.paths.includes("scripts"));
    assert.deepEqual(manifest.services[0].runtimes.dev, source.services[0].runtimes.dev);
    assert.throws(() => releaseManifest(source, "main", hashes));
    assert.throws(() => releaseManifest({ ...source, id: "haas.unknown" }, commit, hashes));
    for (const target of Object.values(targets)) {
      assert.throws(() => releaseManifest(source, commit, { ...hashes, [target]: undefined }), /Missing checksum/);
    }
  });

  test(provider + " setup runs from the manifest working directory in a sparse checkout", async t => {
    const root = await mkdtemp(join(tmpdir(), "provider-source-"));
    t.after(() => rm(root, { recursive: true, force: true }));
    const target = targets[process.platform + "-" + process.arch];
    if (!target) return t.skip("No binary for this host");
    const runtime = manifest.services[0].runtimes[process.platform === "win32" ? "release" : "release-unix"];
    const cwd = join(root, runtime.workingDirectory);
    for (const path of [app, "scripts"]) {
      assert.ok(manifest.source.paths.includes(path));
      await mkdir(join(root, path), { recursive: true });
    }
    await copyFile(new URL("./install.mjs", import.meta.url), join(root, "scripts/install.mjs"));
    // Inject only an in-memory release body. Run the actual setup entrypoint,
    // including argv parsing and placement relative to the installed script.
    const mock = "globalThis.fetch=async()=>new Response(" + JSON.stringify(target) + ");";
    execFileSync(process.execPath, ["--import=data:text/javascript," + encodeURIComponent(mock),
      ...runtime.setup.split(" ").slice(1)], { cwd, timeout: 10000 });
    assert.equal(await readFile(join(cwd, runtime.command), "utf8"), target);
  });

  for (const [platform, target] of Object.entries(targets)) {
    test(provider + " verified, cached and recoverable setup for " + platform, async t => {
      const root = await mkdtemp(join(tmpdir(), "provider-bootstrap-"));
      t.after(() => rm(root, { recursive: true, force: true }));
      const directory = join(root, "dist");
      const runtime = manifest.services[0].runtimes[platform.startsWith("win32-") ? "release" : "release-unix"];
      assert.equal(runtime.workingDirectory, app);
      assert.match(runtime.setup, /^node \.\.\/\.\.\/scripts\/install\.mjs /);
      const args = runtime.setup.split(" ").slice(2);
      const fetch = async url => {
        assert.equal(url, "https://github.com/alex-de-haas/harness/releases/download/" + provider + "-" + commit + "/" + assetName(provider, target));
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
      await assert.rejects(install(directory, args.slice(0, 3), platform, fetch));
      await assert.rejects(install(directory, ["..", ...args.slice(1)], platform, fetch), /Unknown provider/);
    });
  }
}
