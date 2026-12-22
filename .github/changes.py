"""Select CI builds from the merged tree, including transitive Cargo.lock changes."""
from collections import defaultdict
import json
import os
import subprocess
import tomllib


PROVIDERS = ("codex-provider", "claude-code-provider", "ollama-provider")
APPS = ("harness", *PROVIDERS)


def git(*args):
    return subprocess.check_output(["git", *args]).decode("utf-8")


def lock_graph(text):
    """Resolve lockfile links before comparing them.

    Cargo adds a version or source to an existing edge when another member
    brings in a second copy of the same dependency. This isn't an upgrade.
    """
    packages, names = {}, defaultdict(list)
    for package in tomllib.loads(text)["package"]:
        name, version = package["name"], package["version"]
        source = package.get("source", "")
        key = (name, version, source)
        packages[key] = package
        names[name].append(key)
        names[f"{name} {version}"].append(key)
        if source:
            for ref in {source, source.split("#", 1)[0]}:
                names[f"{name} {version} ({ref})"].append(key)

    def resolve(link):
        if len(names[link]) != 1:
            raise ValueError(f"Unresolved Cargo.lock dependency {link!r}")
        return names[link][0]

    graph = {}
    for key, package in packages.items():
        links = package.pop("dependencies", [])
        if "replace" in package:
            links.append(package.pop("replace"))
        graph[key] = (package, sorted(resolve(link) for link in links))
    return graph


def reachable(graph, app):
    todo = [key for key in graph if key[0] == "haas-" + app and not key[2]]
    result = {}
    while todo:
        key = todo.pop()
        if key not in result:
            result[key] = graph[key]
            todo.extend(graph[key][1])
    return result


def workspace_config(text):
    config = tomllib.loads(text)
    # Adding a sibling doesn't affect the existing packages. Keep unknown
    # entries (e.g. globs) so changes to them still invalidate every build.
    workspace = config.get("workspace", {})
    members = workspace.get("members", [])
    workspace["members"] = [p for p in members if p not in {"apps/" + app for app in APPS}]
    return config


def select(paths, before, after, *, runtime_only=False):
    selected = set()
    for path in paths:
        for app in APPS:
            if path.startswith(f"apps/{app}/"):
                selected.add(app)
        if path in {"Dockerfile", ".dockerignore"}:
            selected.add("harness")
        if path == "providers/file_changes.rs":
            selected.update(("harness", "codex-provider"))
        if path.startswith(("providers/agent/", "scripts/")):
            selected.update(PROVIDERS)
        if path.startswith("providers/runtime/"):
            selected.update(("claude-code-provider", "ollama-provider"))
        if path.startswith(".cargo/") or path in {"rust-toolchain.toml", "rust-toolchain"}:
            selected.update(APPS)
        if not runtime_only:
            if path == ".github/workflows/providers.yml":
                selected.update(PROVIDERS)
            if path in {".github/workflows/ci.yml", ".github/check-preview.py", ".github/publish-preview.sh"}:
                selected.add("harness")
            if path == ".github/changes.py":
                selected.update(APPS)
    if "Cargo.toml" in paths and workspace_config(before("Cargo.toml")) != workspace_config(after("Cargo.toml")):
        selected.update(APPS)
    if "Cargo.lock" in paths:
        old, new = lock_graph(before("Cargo.lock")), lock_graph(after("Cargo.lock"))
        selected.update(app for app in APPS if reachable(old, app) != reachable(new, app))
    return selected


def changed(base, head="HEAD", *, runtime_only=False):
    if not base or base == "0" * 40:
        return set(APPS)
    paths = git("diff", "--no-renames", "--name-only", "-z", base, head, "--").split("\0")
    return select(paths, lambda p: git("show", f"{base}:{p}"), lambda p: git("show", f"{head}:{p}"),
                  runtime_only=runtime_only)


if __name__ == "__main__":
    selected = changed(os.environ["BASE_SHA"])
    providers = [app for app in PROVIDERS if app in selected]
    print("Selected builds:", ", ".join(sorted(selected)) or "none")
    with open(os.environ["GITHUB_OUTPUT"], "a") as out:
        print(f"harness={str('harness' in selected).lower()}", file=out)
        print(f"providers={json.dumps(providers)}", file=out)
