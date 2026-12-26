//! The files of the checkout a question is asked in.
//!
//! The index of a repository's main checkout answers for its linked git
//! worktrees too, as long as they have none of their own. An agent often
//! works in such a worktree, whose files are not those that were analyzed.
//!
//! Only a worktree inside the analyzed directory can have been analyzed with
//! it (`worktrees/feature`, but not `.worktrees/feature`: the analysis skips
//! hidden directories). Then its files are in the index like any others.

use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use myceliums_storage::{CodeSymbol, RepoInfo, RepoRegistry};

use super::source::{PresentFile, SourceFiles};

/// A larger file is data or generated code. The analysis skips it too, unless
/// `analysis.max_file_size_kb` says otherwise.
const MAX_FILE_BYTES: u64 = 4 << 20;

/// The files of a checkout on disk.
#[derive(Debug, Clone)]
pub struct WorkingTree {
    root: PathBuf,
    /// What was analyzed, when that is another checkout.
    analyzed: Option<PathBuf>,
}

impl WorkingTree {
    /// The checkout at `root`, which was analyzed.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            analyzed: None,
        }
    }

    /// The files a question to the index `asked`, which holds `symbols`, is
    /// about when it is asked in `dir`: those that were analyzed, or those of
    /// the linked worktree `dir` lies in when it shares that index. An index
    /// in `registry` that is its own answers for that worktree instead.
    pub fn around(
        dir: Option<&Path>,
        asked: &RepoInfo,
        symbols: &[CodeSymbol],
        registry: &RepoRegistry,
    ) -> Self {
        let analyzed = PathBuf::from(&asked.path);
        match dir.and_then(|dir| in_sharing_worktree(dir, &analyzed, symbols, registry)) {
            Some(root) => Self {
                root,
                analyzed: Some(analyzed),
            },
            None => Self::new(analyzed),
        }
    }
}

impl SourceFiles for WorkingTree {
    /// Reads only regular files inside the checkout, whatever the index or a
    /// symbolic link says.
    fn read(&self, path: &str) -> PresentFile {
        let relative = Path::new(path);
        let leads_down = |part| matches!(part, Component::Normal(_));
        // Without the checkout itself nothing is known about its files.
        let (true, Ok(root)) = (
            relative.components().all(leads_down),
            self.root.canonicalize(),
        ) else {
            return PresentFile::Unreadable;
        };
        let file = match root.join(relative).canonicalize() {
            Ok(file) if file.starts_with(&root) => file,
            // It is gone, or a file is where its directory was.
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                return PresentFile::Missing
            }
            _ => return PresentFile::Unreadable,
        };
        match file.metadata() {
            // A directory took its place.
            Ok(now) if now.is_dir() => PresentFile::Missing,
            // Not a named pipe: that would block the reader for good.
            Ok(now) if now.is_file() && now.len() <= MAX_FILE_BYTES => {
                std::fs::read_to_string(file).map_or(PresentFile::Unreadable, PresentFile::Text)
            }
            _ => PresentFile::Unreadable,
        }
    }

    fn root(&self) -> Option<&Path> {
        Some(&self.root)
    }

    fn analyzed_root(&self) -> Option<&Path> {
        self.analyzed.as_deref()
    }
}

/// The directory that corresponds to `root` in the linked worktree `dir` lies
/// in, when the index of `root` is the one that answers for it: `root` is in
/// the main checkout, `dir` is in no directory of the worktree that has an
/// index of its own, and the worktree was not analyzed as a part of `root`.
fn in_sharing_worktree(
    dir: &Path,
    root: &Path,
    symbols: &[CodeSymbol],
    registry: &RepoRegistry,
) -> Option<PathBuf> {
    let root = root.canonicalize().ok()?;
    let here = Checkout::around(&dir.canonicalize().ok()?)?;
    let analyzed = Checkout::around(&root)?;
    if !here.is_linked || analyzed.is_linked || here.repository != analyzed.repository {
        return None;
    }
    let has_its_own_index = registry
        .find_containing(dir)
        .and_then(|own| Path::new(&own.path).canonicalize().ok())
        .is_some_and(|own| own.starts_with(&here.top));
    let is_part_of_root = here.top.strip_prefix(&root).is_ok_and(|top| {
        let in_top = |symbol: &CodeSymbol| Path::new(&symbol.file_path).starts_with(top);
        symbols.iter().any(in_top)
    });
    if has_its_own_index || is_part_of_root {
        return None;
    }
    // A part of a repository can be analyzed on its own.
    let part = root.strip_prefix(&analyzed.top).ok()?;
    let same_place: PathBuf = here.top.components().chain(part.components()).collect();
    same_place.is_dir().then_some(same_place)
}

/// A checkout of a git repository.
struct Checkout {
    /// The directory the files are in.
    top: PathBuf,
    /// The git directory all checkouts of the repository share.
    repository: PathBuf,
    /// Whether `git worktree add` made it.
    is_linked: bool,
}

impl Checkout {
    /// The checkout that `dir`, an absolute path, lies in.
    fn around(dir: &Path) -> Option<Self> {
        let top = dir.ancestors().find(|dir| dir.join(".git").exists())?;
        let git = top.join(".git");
        let (repository, is_linked) = if git.is_dir() {
            (git, false)
        } else {
            // `gitdir: <repository>/worktrees/<name>`, where `commondir`
            // leads back to the repository. A submodule has a link as well,
            // but no `commondir`: it is a repository of its own.
            let link = read_line(&git)?;
            let own = top.join(link.strip_prefix("gitdir:")?.trim());
            match read_line(&own.join("commondir")) {
                Some(shared) => (own.join(shared), true),
                None => (own, false),
            }
        };
        Some(Self {
            top: top.to_path_buf(),
            repository: repository.canonicalize().ok()?,
            is_linked,
        })
    }
}

/// The text of a file git keeps one line in.
fn read_line(file: &Path) -> Option<String> {
    if !file.is_file() {
        return None;
    }
    Some(std::fs::read_to_string(file).ok()?.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explore::test_index::symbol;
    use std::fs;

    fn text(text: &str) -> PresentFile {
        PresentFile::Text(text.to_string())
    }

    #[test]
    fn a_checkout_gives_only_its_own_files() {
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret.ts"), "secret").unwrap();
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("src")).unwrap();
        fs::write(root.path().join("src/a.ts"), "ok").unwrap();
        let tree = WorkingTree::new(root.path());
        assert_eq!(tree.read("src/a.ts"), text("ok"));
        let absolute = outside.path().join("secret.ts");
        assert_eq!(
            tree.read(absolute.to_str().unwrap()),
            PresentFile::Unreadable
        );
        let name = outside.path().file_name().unwrap().to_str().unwrap();
        assert_eq!(
            tree.read(&format!("../{name}/secret.ts")),
            PresentFile::Unreadable
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.path(), root.path().join("link")).unwrap();
            assert_eq!(tree.read("link/secret.ts"), PresentFile::Unreadable);
        }
    }

    #[test]
    fn a_deleted_file_is_not_an_unreadable_one() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("src")).unwrap();
        fs::write(root.path().join("src/data.ts"), [0xff, 0xfe]).unwrap();
        let tree = WorkingTree::new(root.path());
        assert_eq!(tree.read("src/a.ts"), PresentFile::Missing);
        assert_eq!(tree.read("moved/a.ts"), PresentFile::Missing);
        assert_eq!(tree.read("src/data.ts"), PresentFile::Unreadable, "no text");
        // A directory became a file, or a file a directory.
        assert_eq!(tree.read("src/data.ts/a.ts"), PresentFile::Missing);
        assert_eq!(tree.read("src"), PresentFile::Missing);
        // An index can be read where its checkout is not.
        let nowhere = WorkingTree::new(root.path().join("nowhere"));
        assert_eq!(nowhere.read("src/a.ts"), PresentFile::Unreadable);
    }

    #[test]
    fn a_huge_file_is_not_read() {
        let root = tempfile::tempdir().unwrap();
        let file = fs::File::create(root.path().join("data.ts")).unwrap();
        let tree = WorkingTree::new(root.path());
        file.set_len(MAX_FILE_BYTES).unwrap();
        assert!(matches!(tree.read("data.ts"), PresentFile::Text(_)));
        file.set_len(MAX_FILE_BYTES + 1).unwrap();
        assert_eq!(tree.read("data.ts"), PresentFile::Unreadable);
    }

    /// Reading it would wait for a writer that never comes.
    #[cfg(unix)]
    #[test]
    fn a_named_pipe_is_not_read() {
        let root = tempfile::tempdir().unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(root.path().join("pipe.ts"))
            .status();
        if !made.is_ok_and(|status| status.success()) {
            return;
        }
        let (done, read) = std::sync::mpsc::channel();
        let tree = WorkingTree::new(root.path());
        std::thread::spawn(move || done.send(tree.read("pipe.ts")));
        let read = read.recv_timeout(std::time::Duration::from_secs(10));
        assert_eq!(read, Ok(PresentFile::Unreadable));
    }

    /// A repository at `<dir>/main` with the linked worktrees `<dir>/main/w`
    /// and `<dir>/beside`, as `git worktree add` lays them out.
    fn repository(dir: &Path) -> PathBuf {
        let main = dir.join("main");
        for (name, top) in [("w", main.join("w")), ("beside", dir.join("beside"))] {
            let own = main.join(".git/worktrees").join(name);
            fs::create_dir_all(&own).unwrap();
            fs::write(own.join("commondir"), "../..\n").unwrap();
            fs::create_dir_all(top.join("src")).unwrap();
            fs::write(top.join(".git"), format!("gitdir: {}\n", own.display())).unwrap();
            fs::write(top.join("src/a.ts"), name).unwrap();
        }
        fs::create_dir_all(main.join("src")).unwrap();
        fs::write(main.join("src/a.ts"), "main").unwrap();
        main
    }

    /// The index of `root`.
    fn index(root: &Path) -> RepoInfo {
        RepoInfo {
            id: root.display().to_string(),
            name: "repository".to_string(),
            path: root.display().to_string(),
            analyzed_at: "2026-01-01T00:00:00Z".to_string(),
            symbol_count: 0,
            file_count: 0,
            analyzed_commit: None,
            vector_geometry_version: 0,
            classification_version: 0,
            call_record_version: 0,
        }
    }

    /// The files of a question asked in `dir` to the first of the `indexed`
    /// directories, whose index holds a symbol of each of the `files`.
    fn asked_about(dir: &Path, indexed: &[&Path], files: &[&str]) -> WorkingTree {
        let mut registry = RepoRegistry::default();
        for root in indexed {
            registry.register(index(root));
        }
        let symbols: Vec<CodeSymbol> = files.iter().map(|path| symbol("f", path, "")).collect();
        WorkingTree::around(Some(dir), &index(indexed[0]), &symbols, &registry)
    }

    fn asked_in(dir: &Path, indexed: &[&Path]) -> WorkingTree {
        asked_about(dir, indexed, &["src/a.ts"])
    }

    #[test]
    fn work_in_a_linked_worktree_is_about_its_files() {
        let dir = tempfile::tempdir().unwrap();
        let main = repository(dir.path());
        let read = |from: &Path, root: &Path, path: &str| asked_in(from, &[root]).read(path);
        assert_eq!(read(&main, &main, "src/a.ts"), text("main"));
        assert_eq!(read(&main.join("src"), &main, "src/a.ts"), text("main"));
        assert_eq!(read(&main.join("w"), &main, "src/a.ts"), text("w"));
        assert_eq!(read(&main.join("w/src"), &main, "src/a.ts"), text("w"));
        let beside = dir.path().join("beside");
        assert_eq!(read(&beside, &main, "src/a.ts"), text("beside"));
        // A part of the repository on its own.
        assert_eq!(read(&beside, &main.join("src"), "a.ts"), text("beside"));
        let nowhere = WorkingTree::around(None, &index(&main), &[], &RepoRegistry::default());
        assert_eq!(nowhere.read("src/a.ts"), text("main"));
        // The reader of an answer learns which files it is about.
        let here = asked_in(&beside, &[&main]);
        assert_eq!(here.root(), Some(&*beside.canonicalize().unwrap()));
        assert_eq!(here.analyzed_root(), Some(&*main));
        assert_eq!(asked_in(&main, &[&main]).analyzed_root(), None);
    }

    /// `git worktree add w` in the checkout, and the analysis walked into it.
    #[test]
    fn a_worktree_that_was_analyzed_with_its_repository_shares_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let main = repository(dir.path());
        let from_w = |files: &[&str]| asked_about(&main.join("w/src"), &[&main], files);
        let together = from_w(&["src/a.ts", "w/src/a.ts"]);
        assert_eq!(together.read("w/src/a.ts"), text("w"));
        assert_eq!(together.analyzed_root(), None);
        // A name that only starts the same is another directory.
        assert_eq!(from_w(&["web/a.ts"]).read("src/a.ts"), text("w"));
    }

    /// Who asks for the index of another checkout means that checkout.
    #[test]
    fn a_checkout_with_an_index_of_its_own_is_asked_for_itself() {
        let dir = tempfile::tempdir().unwrap();
        let main = repository(dir.path());
        let (beside, w) = (dir.path().join("beside"), main.join("w"));
        let read = |from: &Path, indexed: &[&Path]| asked_in(from, indexed).read("src/a.ts");
        assert_eq!(read(&main, &[&beside]), text("beside"));
        assert_eq!(read(&w, &[&beside]), text("beside"));
        assert_eq!(read(&beside, &[&main, &beside]), text("main"));
        assert_eq!(read(&w, &[&main, &w]), text("main"));
        assert_eq!(read(&w, &[&w, &main]), text("w"));
        // The index of another worktree says nothing about this one.
        assert_eq!(read(&w, &[&main, &beside]), text("w"));
    }

    #[test]
    fn work_in_another_repository_says_nothing_about_this_one() {
        let dir = tempfile::tempdir().unwrap();
        let main = repository(dir.path());
        let other = tempfile::tempdir().unwrap();
        fs::create_dir_all(other.path().join(".git")).unwrap();
        // A submodule links to a repository of its own.
        let submodule = main.join("vendor/lib");
        fs::create_dir_all(&submodule).unwrap();
        fs::create_dir_all(main.join(".git/modules/lib")).unwrap();
        fs::write(submodule.join(".git"), "gitdir: ../../.git/modules/lib\n").unwrap();
        // A broken link is no repository at all.
        let broken = main.join("broken");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join(".git"), "gitdir: /nowhere\n").unwrap();
        let nowhere = tempfile::tempdir().unwrap();
        for from in [other.path(), &submodule, &broken, nowhere.path()] {
            let tree = asked_in(from, &[&main]);
            assert_eq!(tree.root(), Some(main.as_path()), "from {}", from.display());
        }
    }
}
