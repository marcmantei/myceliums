//! The crates of a repository, by the names code uses for them (#262).
//!
//! `use store_core::index::Index` names a crate, and only a `Cargo.toml`
//! says which directory that is. Without it the path is a library's, and
//! every call into another crate of the same repository is lost.
//!
//! | `Cargo.toml` | what it declares |
//! |---|---|
//! | `[package] name` | the package, and its library: `store-core` is `store_core` in code |
//! | `[lib] name`, `path` | another name, another root file than `src/lib.rs` |
//! | `path` of a `[[bin]]`, `[[test]]`, … | another root file: `crate::` in its modules starts there |
//! | `[package] edition` | since 2018 a `use` path starts in its own module or with a crate; before, at the crate root |
//! | a dependency's `path` | a package of the repository; its library's name counts in the code of the dependent |
//! | a dependency's `package` | the name before the `=` counts instead: `store = { package = "store-core", … }` |
//! | `[workspace.dependencies]` | what a member's `store.workspace = true` stands for |
//! | `[patch.…]` | the path of a dependency that has only a version |
//!
//! Only a dependency gives a crate's name a meaning: next to a package that
//! is called `log`, the others may use the `log` of crates.io. The files are
//! read once per analysis.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use toml::{Table, Value};

use super::config_files::{config_files, is_example_dir, nearest_package};
use super::js_project::join;
use super::parent_dir;

/// A directory with a `Cargo.toml` that declares a package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Package {
    /// Repository-relative directory, empty at the root.
    dir: String,
    /// The library's name in code.
    library_name: String,
    /// The library's root file, repository-relative. A package that is only a
    /// program has none there.
    pub(super) library: String,
    /// Edition 2015: `use` paths start at the crate root.
    pub(super) is_edition_2015: bool,
}

/// The crates a repository declares.
#[derive(Debug, Clone, Default)]
pub struct RustCrates {
    /// Directory → its package.
    packages: BTreeMap<String, Package>,
    /// Directory of a package → name in its code → directory of the package
    /// whose library that is.
    names: BTreeMap<String, BTreeMap<String, String>>,
    /// The root files the manifests name.
    declared_roots: BTreeSet<String>,
}

impl RustCrates {
    /// Reads every `Cargo.toml` under `root` that the analyzer's file walk
    /// comes by.
    pub fn load(root: &Path) -> Self {
        Self::from_files(config_files(root, is_manifest))
    }

    /// The crates described by manifests, given as (repository-relative path,
    /// contents). Files of other names and unreadable ones are ignored.
    pub fn from_files(files: impl IntoIterator<Item = (String, String)>) -> Self {
        let mut manifests: BTreeMap<String, Table> = BTreeMap::new();
        for (path, text) in files {
            let is_manifest = is_manifest(path.rsplit('/').next().unwrap_or(&path));
            if let Some(manifest) = is_manifest.then(|| text.parse().ok()).flatten() {
                manifests.insert(parent_dir(&path).to_string(), manifest);
            }
        }
        let mut crates = Self::default();
        for (dir, manifest) in &manifests {
            let package = package(dir, manifest);
            crates.packages.extend(package.map(|p| (dir.clone(), p)));
            crates.declared_roots.extend(declared_roots(dir, manifest));
        }
        for (dir, package) in &crates.packages {
            let mut names = names_of_dependencies(dir, &manifests, &crates.packages);
            // Its programs, tests and examples call its library by name.
            names.insert(package.library_name.clone(), dir.clone());
            crates.names.insert(dir.clone(), names);
        }
        crates
    }

    /// Number of packages.
    pub fn count(&self) -> usize {
        self.packages.len()
    }

    /// The package `file` belongs to: that of the nearest directory above it.
    pub(super) fn package_of(&self, file: &str) -> Option<&Package> {
        dirs_from(parent_dir(file)).find_map(|dir| self.packages.get(dir))
    }

    /// The package whose library code in `importer` calls `name`; `None` when
    /// that is none of the repository's.
    pub(super) fn named(&self, importer: &str, name: &str) -> Option<&Package> {
        if let Some(package) = self.package_of(importer) {
            return self.packages.get(self.names.get(&package.dir)?.get(name)?);
        }
        // A file without a package (code in the documentation) declares no
        // dependencies: the nearest crate of that name.
        let packages = self.packages.values();
        let named = packages.filter(|p| p.library_name == name && !is_example_dir(&p.dir));
        nearest_package(importer, named, |p| &p.dir)
    }

    /// Whether a crate can start with `file`: a library, a program, a test, a
    /// benchmark, an example or a build script, where Cargo looks for it or
    /// where the manifest says it is.
    pub(super) fn is_root(&self, file: &str) -> bool {
        let dir = parent_dir(file);
        let name = file[dir.len()..].trim_start_matches('/');
        if matches!(name, "lib.rs" | "main.rs") || self.declared_roots.contains(file) {
            return true;
        }
        self.package_of(file).is_some_and(|package| {
            let below = dir[package.dir.len()..].trim_start_matches('/');
            matches!(below, "tests" | "benches" | "examples" | "src/bin")
                || (below.is_empty() && name == "build.rs")
        })
    }
}

/// `dir` and the directories it is in, the nearest first, the repository's
/// root (empty) last.
fn dirs_from(dir: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(dir), |dir| (!dir.is_empty()).then(|| parent_dir(dir)))
}

/// Whether a file of this name declares crates.
pub(super) fn is_manifest(name: &str) -> bool {
    name == "Cargo.toml"
}

/// The package a manifest declares; a workspace's own manifest may have none.
fn package(dir: &str, manifest: &Table) -> Option<Package> {
    let declared = manifest.get("package")?.as_table()?;
    let name = declared.get("name")?.as_str()?;
    let library = |key: &str| manifest.get("lib")?.as_table()?.get(key)?.as_str();
    Some(Package {
        dir: dir.to_string(),
        library_name: name_in_code(library("name").unwrap_or(name)),
        library: join(dir, library("path").unwrap_or("src/lib.rs"))?,
        // `edition.workspace = true` is a table, and newer than 2018.
        is_edition_2015: declared
            .get("edition")
            .is_none_or(|edition| edition.as_str() == Some("2015")),
    })
}

fn name_in_code(package: &str) -> String {
    package.replace('-', "_")
}

/// The root files a manifest names for its library, programs, tests,
/// benchmarks and examples.
fn declared_roots(dir: &str, manifest: &Table) -> Vec<String> {
    ["lib", "bin", "test", "bench", "example"]
        .iter()
        .filter_map(|kind| manifest.get(*kind))
        .flat_map(|targets| match targets {
            Value::Array(targets) => targets.iter().collect(),
            target => vec![target],
        })
        .filter_map(|target| join(dir, target.get("path")?.as_str()?))
        .collect()
}

/// The crates of the repository that the package in `dir` depends on: the name
/// each has in its code → the directory of the package.
fn names_of_dependencies(
    dir: &str,
    manifests: &BTreeMap<String, Table>,
    packages: &BTreeMap<String, Package>,
) -> BTreeMap<String, String> {
    let is_workspace = |dir: &&str| {
        let manifest = manifests.get(*dir);
        manifest.is_some_and(|manifest| manifest.contains_key("workspace"))
    };
    let workspace = dirs_from(dir).find(is_workspace).unwrap_or(dir);
    let mut names = BTreeMap::new();
    for (key, declared) in dependencies(&manifests[dir]) {
        let is_inherited = declared.get("workspace").and_then(Value::as_bool);
        let (dir, declared) = match is_inherited {
            Some(true) => {
                let shared = manifests[workspace].get("workspace");
                let shared = shared.and_then(|table| table.get("dependencies")?.get(key));
                (workspace, shared.unwrap_or(declared))
            }
            _ => (dir, declared),
        };
        let value = |key: &str| declared.get(key).and_then(Value::as_str);
        let package = value("package");
        let path = match value("path") {
            Some(path) => join(dir, path),
            None => patched(&manifests[workspace], package.unwrap_or(key))
                .and_then(|path| join(workspace, path)),
        };
        if let Some(target) = path.and_then(|path| packages.get(&path)) {
            let name = package.map(|_| name_in_code(key));
            let name = name.unwrap_or_else(|| target.library_name.clone());
            names.insert(name, target.dir.clone());
        }
    }
    names
}

/// The dependencies a manifest declares for its package, by the name before
/// the `=`.
fn dependencies(manifest: &Table) -> Vec<(&String, &Value)> {
    const KINDS: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];
    let targets = manifest.get("target").and_then(Value::as_table);
    let targets = targets.into_iter().flat_map(Table::values);
    std::iter::once(manifest)
        .chain(targets.filter_map(Value::as_table))
        .flat_map(|scope| KINDS.iter().filter_map(|kind| scope.get(*kind)?.as_table()))
        .flatten()
        .collect()
}

/// The path that a workspace's manifest gives the package `name` in place of
/// the published one.
fn patched<'a>(workspace: &'a Table, name: &str) -> Option<&'a str> {
    let sources = workspace.get("patch")?.as_table()?.values();
    let mut patches = sources.filter_map(Value::as_table).flatten();
    patches.find_map(|(key, patch)| {
        let package = patch.get("package").and_then(Value::as_str);
        let is_meant = package.unwrap_or(key) == name;
        patch.get("path").filter(|_| is_meant)?.as_str()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crates(manifests: &[(&str, &str)]) -> RustCrates {
        RustCrates::from_files(
            manifests
                .iter()
                .map(|(path, text)| (path.to_string(), text.to_string())),
        )
    }

    fn library<'a>(crates: &'a RustCrates, importer: &str, name: &str) -> Option<&'a str> {
        crates.named(importer, name).map(|p| p.library.as_str())
    }

    #[test]
    fn a_library_has_the_name_code_uses() {
        let crates = crates(&[
            ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]"),
            (
                "crates/store/Cargo.toml",
                "[package]\nname = \"store-core\"\nedition = \"2021\"",
            ),
            (
                "crates/http/Cargo.toml",
                "[package]\nname = \"shop-http\"\n[lib]\nname = \"http_api\"\npath = \"api.rs\"\n\
                 [dependencies]\nstore-core = { path = \"../store\" }\nserde = \"1\"",
            ),
            ("crates/broken/Cargo.toml", "[package\nname = \"broken\""),
        ]);
        assert_eq!(crates.count(), 2);
        for importer in ["crates/http/api.rs", "docs/snippets/open.rs"] {
            let named = |name| library(&crates, importer, name);
            assert_eq!(named("store_core"), Some("crates/store/src/lib.rs"));
            assert_eq!(named("http_api"), Some("crates/http/api.rs"));
            for name in ["store-core", "shop_http", "store", "serde", "broken"] {
                assert_eq!(named(name), None, "{name}");
            }
        }
        let package = |file| crates.package_of(file).map(|p| p.dir.as_str());
        assert_eq!(
            package("crates/store/src/index/tree.rs"),
            Some("crates/store")
        );
        assert_eq!(package("crates/storefront/src/lib.rs"), None);
        let is_2015 = |file| crates.package_of(file).unwrap().is_edition_2015;
        assert!(!is_2015("crates/store/a.rs") && is_2015("crates/http/a.rs"));
    }

    #[test]
    fn a_crate_starts_where_cargo_looks_or_where_the_manifest_says() {
        let crates = crates(&[
            ("Cargo.toml", "[package]\nname = \"shop\""),
            (
                "store/Cargo.toml",
                "[package]\nname = \"store\"\n[[bin]]\nname = \"shelf\"\npath = \"cli/shelf.rs\"\n\
                 [[test]]\nname = \"all\"\npath = \"checks/all.rs\"",
            ),
        ]);
        for root in [
            "src/main.rs",
            "build.rs",
            "examples/open.rs",
            "store/src/lib.rs",
            "store/src/bin/clean.rs",
            "store/tests/open.rs",
            "store/cli/shelf.rs",
            "store/checks/all.rs",
        ] {
            assert!(crates.is_root(root), "{root}");
        }
        for module in [
            "src/store.rs",
            "src/build.rs",
            "store/src/tests/open.rs",
            "store/tests/common/mod.rs",
            "store/cli/table.rs",
        ] {
            assert!(!crates.is_root(module), "{module}");
        }
    }

    /// Only what a package depends on has a name in its code: the `log` next
    /// to it is another one than the `log` of crates.io, and so is a fixture.
    #[test]
    fn a_crate_of_the_repository_is_named_by_its_dependents() {
        let crates = crates(&[
            (
                "Cargo.toml",
                "[package]\nname = \"shop\"\n[dependencies]\nlog = \"0.4\"\n\
                 [dev-dependencies]\nsupport = { path = \"tests/support\" }",
            ),
            ("log/Cargo.toml", "[package]\nname = \"log\""),
            ("core/Cargo.toml", "[package]\nname = \"core\""),
            ("tests/fixtures/log/Cargo.toml", "[package]\nname = \"log\""),
            ("tests/support/Cargo.toml", "[package]\nname = \"support\""),
        ]);
        for name in ["log", "core"] {
            assert_eq!(library(&crates, "src/lib.rs", name), None, "{name}");
        }
        assert_eq!(
            library(&crates, "tests/fixtures/log/tests/it.rs", "log"),
            Some("tests/fixtures/log/src/lib.rs")
        );
        assert_eq!(
            library(&crates, "tests/open.rs", "support"),
            Some("tests/support/src/lib.rs")
        );
    }

    /// A dependency under another name, for one member and for all that
    /// inherit it from the workspace. Two versions of one package have two.
    #[test]
    fn a_renamed_dependency_is_the_package_at_its_path() {
        let crates = crates(&[
            (
                "Cargo.toml",
                "[workspace.dependencies]\nstore = { package = \"store-core\", path = \"v2\" }",
            ),
            ("v1/Cargo.toml", "[package]\nname = \"store-core\""),
            ("v2/Cargo.toml", "[package]\nname = \"store-core\""),
            (
                "app/Cargo.toml",
                "[package]\nname = \"app\"\n[dependencies]\nstore.workspace = true\n\
                 [target.'cfg(unix)'.dev-dependencies]\n\
                 old-store = { package = \"store-core\", path = \"../v1\" }",
            ),
        ]);
        let named = |name| library(&crates, "app/src/a.rs", name);
        assert_eq!(named("store"), Some("v2/src/lib.rs"));
        assert_eq!(named("old_store"), Some("v1/src/lib.rs"));
        assert_eq!(named("store_core"), None);
        assert_eq!(library(&crates, "v2/src/lib.rs", "store"), None);
    }

    /// `[patch]` puts a package of the repository in the place of the
    /// published one that the others depend on.
    #[test]
    fn a_patch_gives_a_dependency_its_path() {
        let crates = crates(&[
            (
                "Cargo.toml",
                "[workspace]\n[patch.crates-io]\nstore = { path = \"store\" }\n\
                 old-shelf = { package = \"shelf\", path = \"shelf\" }",
            ),
            ("store/Cargo.toml", "[package]\nname = \"store\""),
            ("shelf/Cargo.toml", "[package]\nname = \"shelf\""),
            (
                "app/Cargo.toml",
                "[package]\nname = \"app\"\n[dependencies]\nstore = \"2\"\n\
                 shelf = { version = \"1\" }",
            ),
        ]);
        let named = |name| library(&crates, "app/src/a.rs", name);
        assert_eq!(named("store"), Some("store/src/lib.rs"));
        assert_eq!(named("shelf"), Some("shelf/src/lib.rs"));
        assert_eq!(named("old_shelf"), None);
    }
}
