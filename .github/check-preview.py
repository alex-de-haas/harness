"""Verify that Core, Cargo and the GHCR publisher agree on one release."""
import json
import os
from pathlib import Path
import re
import subprocess
import tomllib


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def harness_lock(revision):
    """Only the sibling app's own version is independent of the Harness release."""
    data = subprocess.check_output(["git", "show", f"{revision}:Cargo.lock"])
    lock = tomllib.loads(data.decode("utf-8"))
    for package in lock["package"]:
        if package["name"] == "haas-codex-provider" and "source" not in package:
            del package["version"]
    return lock


app = Path("apps/harness")
manifest_path = app / "manifest.json"
manifest = json.loads(manifest_path.read_text())
feed = json.loads((app / "feeds.json").read_text())
version = manifest["version"]
require(re.fullmatch(r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)", version), "Expected X.Y.Z")
require(manifest["id"] == "haas.harness" and feed == {
    "schemaVersion": "app-feeds.0.1",
    "appId": manifest["id"],
    "feeds": [{
        "id": "preview",
        "manifestRef": "https://raw.githubusercontent.com/alex-de-haas/harness/preview/apps/harness/manifest.json",
        "default": True,
    }],
}, "Incorrect preview channel")
image = manifest["services"][0]["runtimes"]["docker"]["image"]
require(image == f"ghcr.io/alex-de-haas/harness:{version}", "Unexpected release image")
require(tomllib.loads((app / "Cargo.toml").read_text())["package"]["version"] == version,
        "Update the Cargo version and lockfile too")

ref = "refs/remotes/origin/preview"
publish = True
if subprocess.run(["git", "show-ref", "--quiet", "--verify", ref]).returncode == 0:
    previous = json.loads(subprocess.check_output(["git", "show", f"{ref}:{manifest_path.as_posix()}"]))["version"]
    if previous == version:
        diff = subprocess.run(["git", "diff", "--quiet", ref, "HEAD", "--",
                               "apps/harness", "Cargo.toml", "Dockerfile", ".dockerignore"])
        require(diff.returncode == 0 and harness_lock(ref) == harness_lock("HEAD"),
                "Bump the Harness version before changing preview runtime files")
        publish = False
    else:
        require(tuple(map(int, version.split("."))) > tuple(map(int, previous.split("."))),
                "Preview version must increase")

if "GITHUB_OUTPUT" in os.environ:
    with open(os.environ["GITHUB_OUTPUT"], "a") as out:
        print(f"publish={str(publish).lower()}", file=out)
print(f"{image} — {'publish' if publish else 'unchanged'}")
