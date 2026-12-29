"""Prints the beginning of the notes of a release: what stands in CHANGELOG.md
between the heading of the version and its first section, and where the rest is.

    python3 .github/release/release_notes.py 0.4.0
"""

import re
import sys

from check_version import ROOT

REPOSITORY = "https://github.com/marcmantei/myceliums"


def notes(changelog, version):
    section = re.search(
        rf"^## \[{re.escape(version)}\] - \S+\n(.*?)(?=^## )", changelog, re.MULTILINE | re.DOTALL
    )
    if not section:
        raise SystemExit(f"CHANGELOG.md has no section for {version}")
    summary = section.group(1).split("\n### ", 1)[0].strip()
    link = f"[CHANGELOG.md]({REPOSITORY}/blob/v{version}/CHANGELOG.md)"
    everything = f"Every change, with how it was measured: {link}."
    return f"{summary}\n\n{everything}\n" if summary else f"{everything}\n"


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    print(notes((ROOT / "CHANGELOG.md").read_text(), sys.argv[1]), end="")
