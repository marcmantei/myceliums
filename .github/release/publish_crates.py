"""Publishes the crates of the workspace whose version crates.io does not have.

    python3 .github/release/publish_crates.py

Those it has are left out, so a run that failed half-way can be repeated. The
token is in CARGO_REGISTRY_TOKEN. A published version cannot be taken back.
"""

import json
import subprocess
import sys
import urllib.error
import urllib.request

INDEX = "https://index.crates.io"


def index_path(name):
    """Where the index keeps the crate `name`."""
    if len(name) <= 2:
        return f"{len(name)}/{name}"
    if len(name) == 3:
        return f"3/{name[0]}/{name}"
    return f"{name[:2]}/{name[2:4]}/{name}"


def published_versions(name):
    try:
        with urllib.request.urlopen(f"{INDEX}/{index_path(name)}", timeout=60) as answer:
            return {json.loads(line)["vers"] for line in answer.read().splitlines()}
    except urllib.error.HTTPError as error:
        if error.code == 404:
            return set()
        raise


def publishable_crates():
    """Name and version of every crate that may be published."""
    metadata = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version=1", "--locked"],
        check=True,
        stdout=subprocess.PIPE,
    )
    packages = json.loads(metadata.stdout)["packages"]
    # `publish = false` is an empty list of registries.
    return {p["name"]: p["version"] for p in packages if p["publish"] != []}


def publish_command(crates, published):
    """The command that publishes what is not in `published`; None if that is
    nothing."""
    there = sorted(name for name, version in crates.items() if version in published[name])
    if len(there) == len(crates):
        return None
    # Built and tested from the same commit before (`--no-verify`).
    command = ["cargo", "publish", "--workspace", "--locked", "--no-verify"]
    return command + [f"--exclude={name}" for name in there]


def main():
    crates = publishable_crates()
    published = {name: published_versions(name) for name in crates}
    command = publish_command(crates, published)
    if command is None:
        print("crates.io has every crate in this version.")
        return 0
    print(" ".join(command), flush=True)
    return subprocess.run(command).returncode


if __name__ == "__main__":
    sys.exit(main())
