//! What an analysis of a directory would index, before it is analyzed (#221).
//!
//! Test data, copies of other people's code and build output make an index
//! larger and its answers worse: a name defined ten times over resolves to
//! nothing, and a search finds the copy. [`ScopePreview::of`] applies the
//! rules of the analysis ([`IndexScope`], [`read_text`]) without parsing
//! anything, sorts the files by language and [`FileRole`], and names the
//! directories that are better left out. It only reads;
//! [`crate::config::add_excludes`] writes the patterns.
//!
//! The one thing it cannot foresee is a file that the analysis gives up on
//! while parsing it: a broken notebook or PDF, or one beyond the time budget.

use crate::analyzer::discover_files;
use crate::config::ProjectConfig;
use crate::error::Result;
use crate::file_guard::{read_text, FileSkipReason, FileText, LeftOut};
use crate::git_read::git_read;
use crate::index_scope::{reads_as_text, IndexScope};
use crate::parser::classify::is_test_path;
use crate::parser::SourceLanguage;
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

/// What an analysis of a directory would index, and what of it is better left
/// out.
#[derive(Debug, Clone, Default)]
pub struct ScopePreview {
    /// The files an analysis would index, in the order it reads them.
    pub files: Vec<PreviewedFile>,
    /// Files in a known language that it would leave out.
    pub left_out: LeftOut,
    /// Directories worth excluding, the one with the most files first.
    pub exclusions: Vec<Exclusion>,
}

/// A file an analysis would index.
#[derive(Debug, Clone, Serialize)]
pub struct PreviewedFile {
    /// Relative to the analyzed directory, `/`-separated.
    pub path: String,
    /// The language it would be parsed as.
    #[serde(serialize_with = "by_name")]
    pub language: SourceLanguage,
    /// What the file is in the project.
    pub role: FileRole,
}

/// What a file is in the project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileRole {
    /// Code and documents of the project itself.
    Code,
    /// Test code: it calls the project's code and answers "who tests this?".
    Test,
    /// What tests read: often a copy of real code, or broken on purpose.
    Fixture,
    /// Written by a tool.
    Generated,
    /// A copy of somebody else's code.
    ThirdParty,
}

/// A directory that is better left out of the index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Exclusion {
    /// Relative to the analyzed directory, `/`-separated.
    pub directory: String,
    /// Why.
    pub reason: ExclusionReason,
    /// The files in it that an analysis would index now.
    pub files: usize,
}

/// Why a directory is better left out of the index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExclusionReason {
    /// Git ignores it: build output, reports, downloads.
    GitIgnored,
    /// Copies of other people's code.
    ThirdParty,
    /// Files that tests read, not code of the project.
    Fixtures,
}

/// The files of one language, by role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LanguageFiles {
    /// Name of the language.
    pub language: String,
    /// All its files.
    pub files: usize,
    /// How many of them have which role.
    pub roles: BTreeMap<FileRole, usize>,
}

impl ScopePreview {
    /// Previews an analysis of `root` with its `.myceliums.toml`. Fails when
    /// the analysis would: on a configuration it cannot read.
    pub fn of(root: &Path) -> Result<Self> {
        let config = ProjectConfig::of_project(root)?;
        let scope = IndexScope::new(config.as_ref())?;
        let analysis = config.map(|config| config.analysis).unwrap_or_default();
        let discovered = discover_files(root, &scope);

        let paths: Vec<(String, &Path, SourceLanguage)> = discovered
            .files
            .iter()
            .map(|(path, language)| (relative(root, path), path.as_path(), *language))
            .collect();
        let vendored = vendored_directories(root, paths.iter().map(|(path, _, _)| path.as_str()));

        let read: Vec<Option<std::result::Result<PreviewedFile, (FileSkipReason, String)>>> = paths
            .par_iter()
            .map(|(path, on_disk, language)| {
                let text = if reads_as_text(*language) {
                    match read_text(on_disk, &analysis) {
                        Ok(FileText::Text(text)) => text,
                        Ok(FileText::LeftOut(reason)) => return Some(Err((reason, path.clone()))),
                        Ok(FileText::Empty) | Err(_) => return None,
                    }
                } else {
                    String::new()
                };
                Some(Ok(PreviewedFile {
                    path: path.clone(),
                    language: *language,
                    role: role_of(path, &text, &vendored),
                }))
            })
            .collect();

        let mut preview = Self::default();
        if !discovered.too_large.is_empty() {
            preview
                .left_out
                .insert(FileSkipReason::OversizedFile, discovered.too_large);
        }
        for file in read.into_iter().flatten() {
            match file {
                Ok(file) => preview.files.push(file),
                Err((reason, path)) => preview.left_out.entry(reason).or_default().push(path),
            }
        }
        preview.exclusions = exclusions(&preview.files, &ignored_directories(root), &vendored);
        Ok(preview)
    }

    /// The files by language, the language with the most files first.
    pub fn languages(&self) -> Vec<LanguageFiles> {
        let mut by_language: BTreeMap<&str, BTreeMap<FileRole, usize>> = BTreeMap::new();
        for file in &self.files {
            *by_language
                .entry(file.language.name())
                .or_default()
                .entry(file.role)
                .or_insert(0) += 1;
        }
        let mut languages: Vec<LanguageFiles> = by_language
            .into_iter()
            .map(|(language, roles)| LanguageFiles {
                language: language.to_string(),
                files: roles.values().sum(),
                roles,
            })
            .collect();
        languages.sort_by_key(|found| std::cmp::Reverse(found.files));
        languages
    }
}

impl Exclusion {
    /// The glob that leaves the directory out, for `[analysis] exclude`.
    pub fn pattern(&self) -> String {
        format!("{}/**", globset::escape(&self.directory))
    }
}

fn by_name<S: serde::Serializer>(
    language: &SourceLanguage,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.serialize_str(language.name())
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Directories that hold what tests read, wherever they are.
const FIXTURE_DIRECTORIES: [&str; 6] = [
    "__fixtures__",
    "testdata",
    "test-data",
    "test_data",
    "__snapshots__",
    "cassettes",
];

/// The parts of a directory name that say that tests are in it.
const TEST_WORDS: [&str; 5] = ["test", "tests", "spec", "specs", "e2e"];

/// Directories that hold other people's code wherever they are.
const THIRD_PARTY_DIRECTORIES: [&str; 6] = [
    "third_party",
    "third-party",
    "thirdparty",
    "bower_components",
    "Pods",
    "Carthage",
];

/// The package managers that copy dependencies into a `vendor` directory next
/// to their manifest. Deeper in a project a vendor can be a business partner.
const VENDORING_MANIFESTS: [&str; 4] = ["go.mod", "composer.json", "Gemfile", "Cargo.toml"];

/// `path` up to and including its first directory that `is_it` accepts.
fn directory_of(path: &str, mut is_it: impl FnMut(&str, &str) -> bool) -> Option<&str> {
    path.match_indices('/').find_map(|(end, _)| {
        let directory = &path[..end];
        let name = directory.rsplit('/').next().unwrap_or(directory);
        is_it(directory, name).then_some(directory)
    })
}

/// The `vendor` directories above `paths` that hold dependencies: the one at
/// the top, and those that a package manager fills.
fn vendored_directories<'a>(root: &Path, paths: impl Iterator<Item = &'a str>) -> BTreeSet<String> {
    let candidates: BTreeSet<&str> = paths
        .filter_map(|path| directory_of(path, |_, name| name == "vendor"))
        .collect();
    candidates
        .into_iter()
        .filter(|directory| {
            let vendor = root.join(directory);
            let package = vendor.parent().unwrap_or(root);
            package == root
                || VENDORING_MANIFESTS
                    .iter()
                    .any(|manifest| package.join(manifest).is_file())
        })
        .map(str::to_string)
        .collect()
}

fn third_party_directory<'a>(path: &'a str, vendored: &BTreeSet<String>) -> Option<&'a str> {
    directory_of(path, |directory, name| {
        THIRD_PARTY_DIRECTORIES.contains(&name) || vendored.contains(directory)
    })
}

/// The directory above `path` that holds what tests read. `fixtures` is one
/// at the top of the project or below the tests; elsewhere it holds what the
/// product fills its database with (`db/fixtures`).
fn fixture_directory(path: &str) -> Option<&str> {
    directory_of(path, |directory, name| {
        let name = name.to_ascii_lowercase();
        FIXTURE_DIRECTORIES.contains(&name.as_str())
            || matches!(name.as_str(), "fixture" | "fixtures")
                && (directory.len() == name.len() || is_below_tests(directory))
    })
}

fn is_below_tests(directory: &str) -> bool {
    directory
        .to_ascii_lowercase()
        .split(['/', '-', '_', '.'])
        .any(|word| TEST_WORDS.contains(&word))
}

fn role_of(path: &str, text: &str, vendored: &BTreeSet<String>) -> FileRole {
    if third_party_directory(path, vendored).is_some() {
        FileRole::ThirdParty
    } else if fixture_directory(path).is_some() {
        if defines_fixtures(text) {
            FileRole::Test
        } else {
            FileRole::Fixture
        }
    } else if is_generated(path, text) {
        FileRole::Generated
    } else if is_test_path(path) {
        FileRole::Test
    } else {
        FileRole::Code
    }
}

/// Whether the file is a module that sets up fixtures for a test runner
/// (pytest, Playwright): code that tests call, not data they read.
fn defines_fixtures(text: &str) -> bool {
    ["pytest.fixture", "import fixture", "test.extend"]
        .iter()
        .any(|setup| text.contains(setup))
}

/// Whether a tool wrote the file: by the names common generators give, or by
/// the notice in its first lines.
fn is_generated(path: &str, text: &str) -> bool {
    const NAMES: [&str; 12] = [
        ".pb.go",
        ".pb.cc",
        ".pb.h",
        "_pb2.py",
        "_pb2_grpc.py",
        "_pb.js",
        "_pb.ts",
        "_pb.d.ts",
        ".g.dart",
        ".freezed.dart",
        ".g.cs",
        ".designer.cs",
    ];
    const NOTICES: [&str; 6] = [
        "@generated",
        "<auto-generated",
        "do not edit",
        "automatically generated",
        "auto-generated by",
        "autogenerated by",
    ];
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    if NAMES.iter().any(|end| name.ends_with(end)) || name.contains(".generated.") {
        return true;
    }
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .take(5)
        .filter(|line| is_comment(line))
        .any(|line| {
            let line = line.to_ascii_lowercase();
            NOTICES.iter().any(|notice| line.contains(notice))
        })
}

/// Whether `line` reads as a comment in one of the usual languages.
fn is_comment(line: &str) -> bool {
    let line = line.trim_start();
    ["//", "/*", "*", "#", "--", "<!--", ";", "\"\"\"", "%"]
        .iter()
        .any(|mark| line.starts_with(mark))
}

/// The directories below `root` that git ignores as a whole; none without git.
fn ignored_directories(root: &Path) -> BTreeSet<String> {
    let listed = git_read(
        root,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
        Duration::from_secs(20),
    );
    match listed {
        Ok(listed) => listed
            .split('\0')
            .filter_map(|entry| entry.strip_suffix('/'))
            .filter(|directory| !matches!(*directory, "" | "."))
            .map(str::to_string)
            .collect(),
        Err(error) => {
            tracing::debug!("No directories ignored by git: {error}");
            BTreeSet::new()
        }
    }
}

/// The directories worth excluding, each counted with the files an analysis
/// would index in it. A directory inside another one is part of that one. One
/// that holds modules which set up fixtures stays in, and so does one with so
/// few files that a line in the configuration costs more than they do.
fn exclusions(
    files: &[PreviewedFile],
    ignored: &BTreeSet<String>,
    vendored: &BTreeSet<String>,
) -> Vec<Exclusion> {
    let mut found: BTreeMap<&str, (ExclusionReason, usize)> = BTreeMap::new();
    for file in files {
        let path = file.path.as_str();
        let candidates = [
            (
                directory_of(path, |directory, _| ignored.contains(directory)),
                ExclusionReason::GitIgnored,
            ),
            (
                third_party_directory(path, vendored),
                ExclusionReason::ThirdParty,
            ),
            (fixture_directory(path), ExclusionReason::Fixtures),
        ];
        let outermost = candidates
            .into_iter()
            .filter_map(|(directory, reason)| Some((directory?, reason)))
            .min_by_key(|(directory, reason)| (directory.len(), *reason));
        if let Some((directory, reason)) = outermost {
            found.entry(directory).or_insert((reason, 0)).1 += 1;
        }
    }
    for file in files.iter().filter(|file| file.role == FileRole::Test) {
        // Modules that set up fixtures are code that tests call.
        if let Some(directory) = fixture_directory(&file.path) {
            if found
                .get(directory)
                .is_some_and(|(reason, _)| *reason == ExclusionReason::Fixtures)
            {
                found.remove(directory);
            }
        }
    }
    let worth_a_line = (files.len() / 100).min(50);
    let mut exclusions: Vec<Exclusion> = found
        .into_iter()
        .filter(|(_, (_, files))| *files > worth_a_line)
        .map(|(directory, (reason, files))| Exclusion {
            directory: directory.to_string(),
            reason,
            files,
        })
        .collect();
    exclusions.sort_by_key(|found| std::cmp::Reverse(found.files));
    exclusions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roles(files: &[(&str, &str)]) -> Vec<FileRole> {
        let vendored = BTreeSet::from(["vendor".to_string()]);
        files
            .iter()
            .map(|(path, text)| role_of(path, text, &vendored))
            .collect()
    }

    #[test]
    fn a_file_has_one_role() {
        use FileRole::*;
        assert_eq!(
            roles(&[
                ("src/user.ts", "export class User {}"),
                ("src/user.test.ts", "test('a user', () => {})"),
                ("tests/fixtures/user.test.ts", "broken("),
                ("internal/testdata/src/a.go", "package a"),
                ("vendor/github.com/x/y.go", "package y"),
                ("app/vendor/vendor.service.ts", "class VendorService {}"),
                ("ios/Pods/Lib/a.swift", "class A {}"),
                ("fixtures/app/a.js", "a()"),
                ("db/fixtures/001_categories.rb", "Category.seed"),
                ("packages/app-e2e/fixtures/b.js", "b()"),
            ]),
            [Code, Test, Fixture, Fixture, ThirdParty, Code, ThirdParty, Fixture, Code, Fixture]
        );
    }

    #[test]
    fn generated_code_is_known_by_its_name_or_its_notice() {
        use FileRole::*;
        assert_eq!(
            roles(&[
                ("api/user.pb.go", "package api"),
                (
                    "api/mock.go",
                    "// Code generated by MockGen. DO NOT EDIT.\n\npackage api"
                ),
                ("lib/user.g.dart", "part of 'user.dart';"),
                (
                    "src/schema.ts",
                    "/**\n * This file was automatically generated.\n */"
                ),
                ("Form.cs", "// <auto-generated />\nclass Form {}"),
                (
                    "src/notice.ts",
                    "const text = '// Code generated. DO NOT EDIT.'"
                ),
                ("src/late.ts", "a()\nb()\nc()\nd()\ne()\n// DO NOT EDIT"),
            ]),
            [Generated, Generated, Generated, Generated, Generated, Code, Code]
        );
    }

    #[test]
    fn modules_that_set_up_fixtures_are_test_code_and_stay() {
        let vendored = BTreeSet::new();
        let file = |path: &str, text: &str| PreviewedFile {
            path: path.to_string(),
            language: SourceLanguage::Python,
            role: role_of(path, text, &vendored),
        };
        for (setup, text) in [
            (
                "tests/fixtures/users.py",
                "import pytest\n@pytest.fixture\n",
            ),
            (
                "fixtures/index.ts",
                "export const test = base.test.extend({});",
            ),
        ] {
            let setup = file(setup, text);
            assert_eq!(setup.role, FileRole::Test);
            let data = file(&setup.path.replace(".", "/broken."), "def (");
            assert_eq!(data.role, FileRole::Fixture);
            assert!(exclusions(&[setup, data], &BTreeSet::new(), &vendored).is_empty());
        }
    }

    #[test]
    fn a_directory_inside_an_excluded_one_is_part_of_it() {
        let ignored = BTreeSet::from(["coverage".to_string()]);
        let vendored = BTreeSet::new();
        let files: Vec<PreviewedFile> = [
            "coverage/a.js",
            "coverage/fixtures/b.js",
            "test/[slug]/fixtures/c.js",
            "src/d.js",
        ]
        .iter()
        .map(|path| PreviewedFile {
            path: path.to_string(),
            language: SourceLanguage::JavaScript,
            role: role_of(path, "", &vendored),
        })
        .collect();
        let found = exclusions(&files, &ignored, &vendored);
        assert_eq!(
            found
                .iter()
                .map(|e| (e.pattern(), e.reason, e.files))
                .collect::<Vec<_>>(),
            [
                ("coverage/**".to_string(), ExclusionReason::GitIgnored, 2),
                (
                    "test/[[]slug[]]/fixtures/**".to_string(),
                    ExclusionReason::Fixtures,
                    1
                ),
            ]
        );
    }

    #[test]
    fn a_directory_with_a_handful_of_files_is_not_worth_a_line() {
        let file = |path: String| PreviewedFile {
            role: role_of(&path, "", &BTreeSet::new()),
            path,
            language: SourceLanguage::Go,
        };
        let mut files: Vec<PreviewedFile> =
            (0..400).map(|i| file(format!("pkg/a{i}.go"))).collect();
        files.extend((0..4).map(|i| file(format!("pkg/testdata/b{i}.go"))));
        assert!(exclusions(&files, &BTreeSet::new(), &BTreeSet::new()).is_empty());
        files.push(file("pkg/testdata/b4.go".to_string()));
        assert_eq!(
            exclusions(&files, &BTreeSet::new(), &BTreeSet::new())[0].files,
            5
        );
    }
}
