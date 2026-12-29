"""Checks that every file that names the version of Myceliums names the same one.

    python3 .github/release/check_version.py           the one in Cargo.toml
    python3 .github/release/check_version.py v0.4.0    and that it is this tag's

Changes nothing. raise_version.py writes a new version into the same places.
"""

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]

VERSION = r"(\d+\.\d+\.\d+)"

# The files that name the version, each with what stands around it.
PLACES = {
    "Cargo.toml": rf'^(?:myceliums-\w+ = \{{ )?version = "{VERSION}"',
    "Cargo.lock": rf'^name = "(?:myc|myceliums-\w+)"\nversion = "{VERSION}"',
    "fuzz/Cargo.lock": rf'^name = "myceliums-(?!fuzz)\w+"\nversion = "{VERSION}"',
    "README.md": rf"--version {VERSION} --locked",
    "docs/getting-started.md": rf"--version {VERSION} --locked",
}


def named_versions(root):
    """Every place that names the version, as (file, line, version)."""
    found = []
    for name, pattern in PLACES.items():
        text = (root / name).read_text()
        matches = list(re.finditer(pattern, text, re.MULTILINE))
        if not matches:
            raise SystemExit(f"{name} does not name a version any more: correct PLACES")
        for match in matches:
            line = text.count("\n", 0, match.start(1)) + 1
            found.append((name, line, match.group(1)))
    return found


def current_version(root):
    """The version of the workspace."""
    return next(version for name, _, version in named_versions(root) if name == "Cargo.toml")


def problems(root, tag=None):
    """What is wrong, one line each."""
    version = current_version(root)
    found = [
        f"{name}:{line} names {other}, Cargo.toml {version}"
        for name, line, other in named_versions(root)
        if other != version
    ]
    if tag is not None:
        if tag != f"v{version}":
            found.append(f"the tag {tag} is not v{version}, the version in Cargo.toml")
        if f"\n## [{version}] - " not in (root / "CHANGELOG.md").read_text():
            found.append(f"CHANGELOG.md has no section for {version}")
    return found


def main(arguments):
    tag = arguments[0] if arguments and arguments[0] else None
    found = problems(ROOT, tag)
    for problem in found:
        print(problem, file=sys.stderr)
    if not found:
        print(f"Version {current_version(ROOT)} everywhere.")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:2]))
