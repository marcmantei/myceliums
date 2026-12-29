"""Writes a new version of Myceliums into every file that names it.

    python3 .github/release/raise_version.py 0.4.0

The entries under "Unreleased" in CHANGELOG.md become those of the new version,
dated today. Commits nothing. The rest of a release is in docs/releasing.md.
"""

import datetime
import pathlib
import re
import sys

from check_version import PLACES, ROOT, VERSION, current_version

REPOSITORY = "https://github.com/marcmantei/myceliums"


def raise_in_text(text, pattern, new):
    """`text` with `new` for the version in every match of `pattern`."""

    def replaced(match):
        start, end = match.start(1) - match.start(), match.end(1) - match.start()
        return match.group()[:start] + new + match.group()[end:]

    return re.sub(pattern, replaced, text, flags=re.MULTILINE)


def close_changelog(text, old, new, today):
    """The changelog `text` with the unreleased entries under `new`."""
    heading, link = "\n## [Unreleased]\n", f"\n[Unreleased]: {REPOSITORY}/compare/v{old}...HEAD\n"
    if text.count(heading) != 1 or text.count(link) != 1:
        raise SystemExit(f"CHANGELOG.md has no unreleased entries since {old}")
    text = text.replace(heading, f"{heading}\n## [{new}] - {today}\n")
    return text.replace(
        link,
        f"\n[Unreleased]: {REPOSITORY}/compare/v{new}...HEAD"
        f"\n[{new}]: {REPOSITORY}/compare/v{old}...v{new}\n",
    )


def raise_version(root, new, today):
    old = current_version(root)
    if [int(part) for part in new.split(".")] <= [int(part) for part in old.split(".")]:
        raise SystemExit(f"{new} is not higher than {old}")
    for name, pattern in PLACES.items():
        path = root / name
        path.write_text(raise_in_text(path.read_text(), pattern, new))
    changelog = root / "CHANGELOG.md"
    changelog.write_text(close_changelog(changelog.read_text(), old, new, today))
    return old


if __name__ == "__main__":
    if len(sys.argv) != 2 or not re.fullmatch(VERSION, sys.argv[1]):
        sys.exit(__doc__)
    before = raise_version(ROOT, sys.argv[1], datetime.date.today().isoformat())
    print(f"Raised the version from {before} to {sys.argv[1]}.")
