"""Tests of the release scripts: python3 -m unittest discover -s .github/release"""

import io
import pathlib
import tarfile
import tempfile
import unittest

import check_package
import check_version
import publish_crates
import raise_version
import release_notes

CHANGELOG = """# Changelog

## [Unreleased]

### Fixed
- **Something** (#2).

## [0.3.2] - 2026-07-29

Two things that matter.

### Fixed
- **Something else** (#1).

## [0.3.1] - 2026-07-29

### Added
- More.

[Unreleased]: https://github.com/marcmantei/myceliums/compare/v0.3.2...HEAD
[0.3.2]: https://github.com/marcmantei/myceliums/compare/v0.3.1...v0.3.2
"""


def copy_of_the_places(directory):
    """The files of this repository that name the version."""
    for name in check_version.PLACES:
        path = pathlib.Path(directory) / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text((check_version.ROOT / name).read_text())
    (pathlib.Path(directory) / "CHANGELOG.md").write_text(CHANGELOG)
    return pathlib.Path(directory)


class Version(unittest.TestCase):
    def test_this_repository_names_one_version(self):
        self.assertEqual(check_version.problems(check_version.ROOT), [])

    def test_all_crates_and_both_locks_are_places(self):
        names = [name for name, _, _ in check_version.named_versions(check_version.ROOT)]
        # The workspace and its five internal dependencies.
        self.assertEqual(names.count("Cargo.toml"), 6)
        self.assertEqual(names.count("Cargo.lock"), 7)
        self.assertEqual(names.count("fuzz/Cargo.lock"), 3)

    def test_a_raised_version_is_everywhere_and_in_the_changelog(self):
        with tempfile.TemporaryDirectory() as directory:
            root = copy_of_the_places(directory)
            old = check_version.current_version(root)
            (root / "CHANGELOG.md").write_text(CHANGELOG.replace("0.3.2", old))
            raise_version.raise_version(root, "9.0.0", "2030-01-02")
            versions = {version for _, _, version in check_version.named_versions(root)}
            self.assertEqual(versions, {"9.0.0"})
            self.assertEqual(check_version.problems(root, "v9.0.0"), [])
            changelog = (root / "CHANGELOG.md").read_text()
            self.assertIn(
                "## [Unreleased]\n\n## [9.0.0] - 2030-01-02\n\n### Fixed\n- **Something** (#2).",
                changelog,
            )
            self.assertIn("compare/v9.0.0...HEAD\n[9.0.0]: ", changelog)

    def test_a_wrong_tag_and_a_forgotten_place_are_named(self):
        with tempfile.TemporaryDirectory() as directory:
            root = copy_of_the_places(directory)
            old = check_version.current_version(root)
            readme = root / "README.md"
            readme.write_text(readme.read_text().replace(f"--version {old}", "--version 0.0.1"))
            found = check_version.problems(root, "v0.0.2")
            self.assertEqual(len([p for p in found if "README.md" in p]), 1, found)
            self.assertTrue(any("the tag v0.0.2" in p for p in found), found)

    def test_a_version_is_not_lowered(self):
        with tempfile.TemporaryDirectory() as directory:
            root = copy_of_the_places(directory)
            old = check_version.current_version(root)
            for version in (old, "0.1.0"):
                with self.assertRaises(SystemExit):
                    raise_version.raise_version(root, version, "2030-01-02")


class Notes(unittest.TestCase):
    def test_the_notes_are_the_summary_and_a_link(self):
        notes = release_notes.notes(CHANGELOG, "0.3.2")
        self.assertTrue(notes.startswith("Two things that matter.\n\nEvery change"), notes)
        self.assertIn("/blob/v0.3.2/CHANGELOG.md", notes)
        self.assertNotIn("Something", notes)

    def test_a_version_without_a_section_is_an_error(self):
        with self.assertRaises(SystemExit):
            release_notes.notes(CHANGELOG, "0.4.0")


class Crates(unittest.TestCase):
    CRATES = {"myc": "0.4.0", "myceliums-core": "0.4.0"}

    def test_the_index_is_read_where_cargo_reads_it(self):
        self.assertEqual(publish_crates.index_path("myc"), "3/m/myc")
        self.assertEqual(publish_crates.index_path("myceliums-core"), "my/ce/myceliums-core")

    def test_what_is_published_is_left_out(self):
        published = {"myc": {"0.3.2"}, "myceliums-core": {"0.3.2", "0.4.0"}}
        command = publish_crates.publish_command(self.CRATES, published)
        self.assertEqual(command[-1], "--exclude=myceliums-core")
        self.assertNotIn("--exclude=myc", command)

    def test_nothing_is_published_twice(self):
        published = {name: {"0.4.0"} for name in self.CRATES}
        self.assertIsNone(publish_crates.publish_command(self.CRATES, published))


class Package(unittest.TestCase):
    def test_an_archive_with_anything_else_is_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            archive = pathlib.Path(directory) / "myc.tar.gz"
            with tarfile.open(archive, "w:gz") as files:
                for name in ("._myc", "myc"):
                    files.addfile(tarfile.TarInfo(name), io.BytesIO())
            with self.assertRaises(check_package.Failed):
                check_package.unpack(archive, pathlib.Path(directory))


if __name__ == "__main__":
    unittest.main()
