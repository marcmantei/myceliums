//! The files in which a repository declares names for its own modules:
//! `package.json`, `tsconfig.json`, `Cargo.toml`.

use std::path::Path;

use super::parent_dir;
use crate::index_scope::IndexScope;

/// Config files larger than this are not read (a generated package.json can
/// be large, a config file is not).
pub(super) const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// The files under `root` whose name `is_wanted`: (repository-relative path,
/// contents). Skips what the analyzer's file walk skips, a file that is too
/// large or unreadable, and symlinks, which may point out of the repository.
pub(super) fn config_files(root: &Path, is_wanted: fn(&str) -> bool) -> Vec<(String, String)> {
    let mut files = Vec::new();
    for entry in IndexScope::walk(root).flatten() {
        if entry.path_is_symlink()
            || !entry.file_type().is_file()
            || !is_wanted(&entry.file_name().to_string_lossy())
            || entry
                .metadata()
                .map_or(true, |m| m.len() > MAX_CONFIG_BYTES)
        {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let path = entry.path().strip_prefix(root).unwrap_or(entry.path());
        files.push((path.to_string_lossy().replace('\\', "/"), text));
    }
    files
}

/// Of the packages with one name, the one `importer` means: the one it shares
/// the most leading directories with, then the one outside an example, fixture
/// or test directory. `None` when that leaves a tie.
pub(super) fn nearest_package<'a, P>(
    importer: &str,
    packages: impl IntoIterator<Item = &'a P>,
    dir: impl Fn(&P) -> &str,
) -> Option<&'a P> {
    let shared = |package: &P| {
        parent_dir(importer)
            .split('/')
            .zip(dir(package).split('/'))
            .take_while(|(a, b)| a == b)
            .count()
    };
    let mut ranked: Vec<_> = packages
        .into_iter()
        .map(|p| ((shared(p), !is_example_dir(dir(p))), p))
        .collect();
    ranked.sort_by_key(|(rank, _)| std::cmp::Reverse(*rank));
    match ranked.as_slice() {
        [(first, _), (second, _), ..] if first == second => None,
        [(_, nearest), ..] => Some(nearest),
        [] => None,
    }
}

/// Directory names that mark example, fixture and test packages: of two
/// workspace members with one name, one inside such a directory loses.
const EXAMPLE_DIRS: &[&str] = &[
    "example",
    "examples",
    "fixture",
    "fixtures",
    "__fixtures__",
    "test",
    "tests",
    "__tests__",
    "e2e",
    "demo",
    "demos",
    "playground",
    "playgrounds",
    "sandbox",
    "sample",
    "samples",
    "template",
    "templates",
];

/// Whether a package directory lies in an example, fixture or test tree.
pub(super) fn is_example_dir(dir: &str) -> bool {
    dir.split('/')
        .any(|segment| EXAMPLE_DIRS.contains(&segment))
}
