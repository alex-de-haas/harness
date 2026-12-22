import json
from pathlib import Path
import tomllib
import unittest

from changes import APPS, PROVIDERS, select


def package(name, version="1.0.0", dependencies=(), source=""):
    return (f'[[package]]\nname = "{name}"\nversion = "{version}"\n'
            f'dependencies = {json.dumps(dependencies)}\n'
            + (f'source = "{source}"\n' if source else ""))


def lock(*deps, version="1.0.0", harness=("shared",), codex=("shared",)):
    return (package("haas-harness", dependencies=harness)
            + package("haas-codex-provider", version, codex)
            + package("haas-claude-code-provider", dependencies=["pair"])
            + package("haas-ollama-provider", dependencies=["pair"])
            + package("pair", dependencies=["leaf"])
            + package("leaf") + "".join(deps))


def changes(old, new, name="Cargo.lock"):
    return select([name], {name: old}.__getitem__, {name: new}.__getitem__)


class Selection(unittest.TestCase):
    def test_workspace_matches_the_plan(self):
        root = Path(__file__).resolve().parents[1]
        members = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["members"]
        self.assertEqual(set(members), {"apps/" + app for app in APPS})
        lockfile = (root / "Cargo.lock").read_text()
        for app in APPS:
            manifest = tomllib.loads((root / "apps" / app / "Cargo.toml").read_text())["package"]
            self.assertEqual(manifest["name"], "haas-" + app)
            entry = f'name = "haas-{app}"\nversion = "{manifest["version"]}"'
            bumped = lockfile.replace(entry, f'name = "haas-{app}"\nversion = "1000.0.0"')
            self.assertEqual(changes(lockfile, bumped), {app})

    def test_provider_discovery_without_native_builds(self):
        root = Path(__file__).resolve().parents[1]
        for app in PROVIDERS:
            path = f"feeds/{app}/feeds.json"
            self.assertEqual(select([path], None, None), set())
            self.assertEqual(json.loads((root / path).read_text()), {
                "schemaVersion": "app-feeds.0.1",
                "appId": f"haas.{app}",
                "feeds": [{
                    "id": "preview",
                    "default": True,
                    "manifestRef": f"https://raw.githubusercontent.com/alex-de-haas/harness/{app}-preview/apps/{app}/manifest.json",
                }],
            })

    def test_isolated_app_and_multiple_paths(self):
        for app in APPS:
            self.assertEqual(select([f"apps/{app}/src/main.rs"], None, None), {app})
        self.assertEqual(select(["apps/harness/web/a.ts", "apps/ollama-provider/settings/settings.js"],
                                None, None), {"harness", "ollama-provider"})
        self.assertEqual(select(["README.md", "feeds/codex-provider/feeds.json"], None, None), set())

    def test_shared_runtime_and_packaging(self):
        for path in ["providers/agent/worker.rs", "scripts/install.mjs", ".github/workflows/providers.yml"]:
            self.assertEqual(select([path], None, None), set(PROVIDERS))
        self.assertEqual(select(["providers/runtime/cli.rs"], None, None),
                         {"claude-code-provider", "ollama-provider"})
        self.assertEqual(select(["Dockerfile", ".dockerignore"], None, None), {"harness"})
        self.assertEqual(select(["providers/file_changes.rs"], None, None), {"harness", "codex-provider"})
        self.assertEqual(select([".github/changes.py"], None, None, runtime_only=True), set())

    def test_own_version_and_transitive_lock_changes(self):
        old = lock(package("shared"))
        self.assertEqual(changes(old, lock(package("shared"), version="1.1.0")), {"codex-provider"})
        self.assertEqual(changes(old, lock(package("shared", "2.0.0"))), {"harness", "codex-provider"})
        self.assertEqual(changes(old, old.replace(package("leaf"), package("leaf", "1.1.0"))),
                         {"claude-code-provider", "ollama-provider"})
        self.assertEqual(changes(old, lock(package("shared"), package("solo"), harness=["shared", "solo"])),
                         {"harness"})

    def test_adding_a_second_version_does_not_invalidate_siblings(self):
        first = package("shared", source="registry+https://example.test")
        old = lock(first)
        new = lock(first, package("shared", "2.0.0"), harness=["shared 1.0.0"], codex=["shared 2.0.0"])
        self.assertEqual(changes(old, new), {"codex-provider"})
        self.assertEqual(changes(new, old), {"codex-provider"})

    def test_same_version_different_source(self):
        first = package("shared", source="registry+https://example.test")
        git = "git+https://example.test/lib"
        new = lock(first, package("shared", source=git + "#001"),
                   harness=["shared 1.0.0 (registry+https://example.test)"], codex=[f"shared 1.0.0 ({git})"])
        self.assertEqual(changes(lock(first), new), {"codex-provider"})
        self.assertEqual(changes(new, new.replace("#001", "#002")), {"codex-provider"})

    def test_workspace_profile_and_members(self):
        old = '[workspace]\nmembers = ["apps/harness"]\n'
        new = '[workspace]\nmembers = ["apps/harness", "apps/ollama-provider"]\n'
        self.assertEqual(changes(old, new, "Cargo.toml"), set())
        self.assertEqual(changes(old, new + "[profile.release]\nstrip = true", "Cargo.toml"), set(APPS))
