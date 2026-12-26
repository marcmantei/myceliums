//! Whether an index shows its project as it is now (#184).
//!
//! An index shows the files as they were when its analysis began. It is
//! behind once a file it was made from, or would be made from now, changed
//! after that: edited, added, removed, or replaced by checking out another
//! commit. The file system says which ones did. Git is asked only for the
//! commit that is checked out, so a project without git is judged the same
//! way, and a commit of files the index has already seen changes nothing.

use crate::config::CONFIG_FILENAME;
use crate::error::Result;
use crate::index_scope::{
    blanks_managed_blocks, indexed_text, text_fingerprint, IndexScope, INDEXED_TEXT_META_KEY,
    RESOLUTION_CONFIGS_META_KEY,
};
use crate::name_refs::resource_kind;
use myceliums_storage::{FileNode, RepoInfo, Store};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// A git call that takes longer than this is given up: the commit is only
/// named in the answer.
const GIT_TIMEOUT: Duration = Duration::from_millis(1500);

/// A file that claims to be from later than this from now is on a disk whose
/// clock is wrong. Its time says nothing, and must not make an index look
/// behind for ever.
const CLOCK_TOLERANCE: Duration = Duration::from_secs(60);

/// Key of the `index_meta` record listing the files the analysis found to read
/// that are not in the index themselves, as a JSON array of paths: the
/// configuration, resources in which nothing is named, files that cannot be
/// parsed.
const READ_BESIDES_META_KEY: &str = "files_read_besides";

/// How an index relates to its project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FreshnessState {
    /// It shows the files as they are.
    Current,
    /// Files changed since.
    Behind,
    /// The project's directory cannot be read.
    Unknown,
}

/// How current an index is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Freshness {
    /// When the analysis began (RFC 3339).
    pub analyzed_at: String,
    /// The commit that was checked out then, if any.
    pub analyzed_commit: Option<String>,
    /// The commit that is checked out now, if git can tell.
    pub head_commit: Option<String>,
    /// How many files changed since; `None` when that is unknown.
    pub changed_files: Option<usize>,
    /// What follows from that.
    pub state: FreshnessState,
}

impl Freshness {
    /// How current the index `info` describes is. `files` are the files it
    /// holds, `store` the index itself.
    pub async fn of(info: &RepoInfo, files: Arc<Vec<FileNode>>, store: &Store) -> Self {
        let head = {
            let root = PathBuf::from(&info.path);
            tokio::task::spawn_blocking(move || head_commit(&root))
        };
        let changed = changed_files(info, files, store).await;
        Self::new(info, head.await.ok().flatten(), changed.map(|c| c.len()))
    }

    /// What `changed_files` files changed since the analysis of `info` mean.
    pub fn new(info: &RepoInfo, head_commit: Option<String>, changed_files: Option<usize>) -> Self {
        Self {
            analyzed_at: info.analyzed_at.clone(),
            analyzed_commit: info.analyzed_commit.clone(),
            head_commit,
            changed_files,
            state: match changed_files {
                Some(0) => FreshnessState::Current,
                Some(_) => FreshnessState::Behind,
                None => FreshnessState::Unknown,
            },
        }
    }

    /// Whether a new analysis would see something this index has not.
    pub fn is_behind(&self) -> bool {
        self.state == FreshnessState::Behind
    }

    /// The state in one line, without a full stop: `commit 1a2b3c4 = HEAD, up
    /// to date`. `advice` follows when the index is behind: how to bring it up
    /// to date, or that it is about to be.
    pub fn line(&self, advice: &str) -> String {
        let short = |commit: &str| crate::text::prefix_chars(commit, 7).to_string();
        let (analyzed, head) = (&self.analyzed_commit, &self.head_commit);
        let moved = analyzed.is_some() && head.is_some() && analyzed != head;
        let of = match (analyzed, head) {
            (Some(commit), Some(_)) if !moved => format!("commit {} = HEAD", short(commit)),
            (Some(commit), Some(head)) => {
                format!("commit {}, HEAD is now {}", short(commit), short(head))
            }
            (Some(commit), None) => format!("commit {}, current HEAD unknown", short(commit)),
            (None, _) => format!("built {}", minute(&self.analyzed_at)),
        };
        match self.changed_files {
            Some(0) if moved => format!("{of} with the same files, up to date"),
            Some(0) => format!("{of}, up to date"),
            Some(n) => format!(
                "{of}, but {n} file{} changed since indexing — {advice}",
                if n == 1 { "" } else { "s" }
            ),
            None => format!("{of}; its directory cannot be read, so changes since are unknown"),
        }
    }
}

/// An RFC 3339 time to the minute, in UTC.
fn minute(time: &str) -> String {
    match chrono::DateTime::parse_from_rfc3339(time) {
        Ok(at) => at
            .with_timezone(&chrono::Utc)
            .format("%Y-%m-%d %H:%M UTC")
            .to_string(),
        Err(_) => time.to_string(),
    }
}

fn head_commit(root: &Path) -> Option<String> {
    let head = crate::git_read::git_read(root, &["rev-parse", "HEAD"], GIT_TIMEOUT).ok()?;
    let head = head.trim();
    (!head.is_empty()).then(|| head.to_string())
}

/// The files, relative to the project, whose change since the analysis `info`
/// describes can change its index. `None` when the project's directory cannot
/// be read.
pub async fn changed_files(
    info: &RepoInfo,
    files: Arc<Vec<FileNode>>,
    store: &Store,
) -> Option<Vec<PathBuf>> {
    // Without a time nothing is known to be older than the analysis.
    let built = chrono::DateTime::parse_from_rfc3339(&info.analyzed_at)
        .map_or(SystemTime::UNIX_EPOCH, SystemTime::from);
    let root = PathBuf::from(&info.path);
    let look = {
        let (root, files) = (root.clone(), files.clone());
        move || {
            root.is_dir().then(|| {
                // An unreadable `.myceliums.toml` fails the next analysis;
                // until then the default selection decides.
                let scope = IndexScope::for_project(&root).unwrap_or_default();
                let since = Since::of(built);
                let found = since.look(&root, &scope, &files);
                (scope, found)
            })
        }
    };
    let (scope, found) = tokio::task::spawn_blocking(look).await.ok()??;
    if found.changed.is_empty() && !found.has_other_entries {
        return Some(Vec::new());
    }
    // What the analysis recorded about files whose names or times do not tell
    // enough.
    let bases: Vec<String> = recorded(store, RESOLUTION_CONFIGS_META_KEY).await;
    let texts: BTreeMap<String, String> = recorded(store, INDEXED_TEXT_META_KEY).await;
    let read_besides: Option<BTreeSet<PathBuf>> = recorded(store, READ_BESIDES_META_KEY).await;
    let index = Indexed {
        scope: scope.with_resolution_configs(bases),
        texts,
        files,
        root,
    };
    tokio::task::spawn_blocking(move || {
        let held: HashSet<&Path> = index.files.iter().map(|f| Path::new(&f.path)).collect();
        let mut changed = found.changed;
        changed.retain(|rel| index.differs_in(rel, held.contains(rel.as_path())));
        // An index of an older version does not say what it was read besides.
        if let Some(read_besides) = read_besides.filter(|_| found.has_other_entries) {
            let is_new = |rel: &PathBuf| !read_besides.contains(rel) && index.reads(rel);
            changed.extend(found.maybe_new.into_iter().filter(is_new));
            let is_gone = |rel: &PathBuf| !index.root.join(rel).exists();
            changed.extend(read_besides.into_iter().filter(is_gone));
        }
        changed
    })
    .await
    .ok()
}

/// A JSON value from the index's own metadata; its default when it is missing
/// or unreadable.
async fn recorded<T: serde::de::DeserializeOwned + Default>(store: &Store, key: &str) -> T {
    let json = store.get_index_meta(key).await.ok().flatten();
    json.and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default()
}

/// The files an analysis of the project at `root` is about to read, to be
/// recorded with [`record_read_besides`] when it is done.
pub(crate) fn files_to_read(root: &Path, scope: &IndexScope) -> Vec<PathBuf> {
    let walked = IndexScope::walk(root).flatten();
    let files = walked.filter(|entry| entry.file_type().is_file());
    let config = root.join(CONFIG_FILENAME);
    files
        .map(|entry| entry.into_path())
        .chain(config.exists().then_some(config))
        .filter_map(|path| path.strip_prefix(root).map(Path::to_path_buf).ok())
        .filter(|rel| reads(scope, root, rel))
        .collect()
}

/// Records in the index in `store` which of `files`, the files its analysis
/// read, it does not hold.
pub(crate) async fn record_read_besides(store: &Store, files: Vec<PathBuf>) -> Result<()> {
    let held = store.get_files().await?;
    let held: HashSet<&Path> = held.iter().map(|file| Path::new(&file.path)).collect();
    let bases: Vec<PathBuf> = recorded(store, RESOLUTION_CONFIGS_META_KEY).await;
    let besides: BTreeSet<PathBuf> = files
        .into_iter()
        .chain(bases)
        .filter(|rel| !held.contains(rel.as_path()))
        .collect();
    let json = serde_json::to_string(&besides)?;
    Ok(store.set_index_meta(READ_BESIDES_META_KEY, &json).await?)
}

/// Whether an analysis of the project at `root` reads `rel`.
fn reads(scope: &IndexScope, root: &Path, rel: &Path) -> bool {
    scope.affects_index(root, rel) || resource_kind(rel).is_some() && scope.admits(rel)
}

/// What the file system says happened to a project since its analysis.
struct Found {
    /// Files that were written, renamed or put in place, and files of the
    /// index that are not there any more.
    changed: Vec<PathBuf>,
    /// Files the index does not hold, below a directory with other entries
    /// than before. One that came with a directory keeps its times.
    maybe_new: Vec<PathBuf>,
    /// Whether a directory got or lost an entry.
    has_other_entries: bool,
}

/// What happened to a directory, or to one it is in.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    AsBefore,
    /// It got or lost an entry.
    OtherEntries,
    /// It was moved here as it is, with all that is below it.
    Moved,
}

/// The time an analysis began.
struct Since {
    built: SystemTime,
    latest: SystemTime,
}

impl Since {
    fn of(built: SystemTime) -> Self {
        let latest = SystemTime::now() + CLOCK_TOLERANCE;
        Self { built, latest }
    }

    fn includes(&self, time: Option<SystemTime>) -> bool {
        time.is_some_and(|time| time > self.built && time < self.latest)
    }

    fn is_touched(&self, meta: std::io::Result<Metadata>) -> bool {
        self.includes(meta.ok().and_then(|meta| changed_at(&meta)))
    }

    fn place(&self, directory: std::io::Result<Metadata>) -> Place {
        let Ok(meta) = directory else {
            return Place::AsBefore;
        };
        // Its own time of writing is that of its last new or lost entry.
        if self.includes(meta.modified().ok()) {
            Place::OtherEntries
        } else if self.includes(changed_at(&meta)) {
            Place::Moved
        } else {
            Place::AsBefore
        }
    }

    /// Looks at the project at `root`, whose index holds `files`.
    fn look(&self, root: &Path, scope: &IndexScope, files: &[FileNode]) -> Found {
        let held: HashSet<&Path> = files.iter().map(|file| Path::new(&file.path)).collect();
        let mut unseen = held.clone();
        let (mut changed, mut maybe_new) = (Vec::new(), Vec::new());
        let mut has_other_entries = false;
        // The directories the walk is in, from the root down.
        let mut places: Vec<Place> = Vec::new();
        for entry in IndexScope::walk(root).flatten() {
            places.truncate(entry.depth());
            let place = places.last().copied().unwrap_or(Place::AsBefore);
            let meta = || entry.metadata().map_err(std::io::Error::from);
            if entry.file_type().is_dir() {
                let own = self.place(meta());
                has_other_entries |= own == Place::OtherEntries;
                places.push(place.max(own));
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(root) else {
                continue;
            };
            if !entry.file_type().is_file() {
                continue;
            }
            unseen.remove(rel);
            if place == Place::Moved || self.is_touched(meta()) {
                changed.push(rel.to_path_buf());
            } else if place == Place::OtherEntries && !held.contains(rel) {
                maybe_new.push(rel.to_path_buf());
            }
        }
        changed.extend(unseen.into_iter().map(Path::to_path_buf));
        // Not found by the walk, which skips hidden files and build output.
        let read_besides = std::iter::once(Path::new(CONFIG_FILENAME))
            .chain(scope.scip_indexes().iter().map(PathBuf::as_path));
        for rel in read_besides {
            let is_known = || changed.iter().any(|known| known == rel);
            if self.is_touched(root.join(rel).metadata()) && !is_known() {
                changed.push(rel.to_path_buf());
            }
        }
        Found {
            changed,
            maybe_new,
            has_other_entries,
        }
    }
}

/// When a file got its content or its place, as the file system knows it. The
/// time of the last write is not enough: a file that was moved or unpacked
/// keeps it.
#[cfg(unix)]
fn changed_at(meta: &Metadata) -> Option<SystemTime> {
    use std::os::unix::fs::MetadataExt;
    let seconds = u64::try_from(meta.ctime()).ok()?;
    let nanos = u32::try_from(meta.ctime_nsec()).ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::new(seconds, nanos))
}

#[cfg(not(unix))]
fn changed_at(meta: &Metadata) -> Option<SystemTime> {
    meta.modified().ok()
}

/// What the index was made from.
struct Indexed {
    root: PathBuf,
    scope: IndexScope,
    files: Arc<Vec<FileNode>>,
    /// Fingerprints of the text that was indexed for files with a block
    /// `myc setup-claude` manages ([`INDEXED_TEXT_META_KEY`]).
    texts: BTreeMap<String, String>,
}

impl Indexed {
    /// Whether a new analysis reads something else from the touched file
    /// `rel` than the last one, which has it in the index if `is_held`.
    fn differs_in(&self, rel: &Path, is_held: bool) -> bool {
        match (is_held, self.reads(rel)) {
            (true, true) => !self.is_same_text(rel),
            // Dropped by the next analysis (removed, now too large, …), or
            // read for the first time.
            (true, false) | (false, true) => true,
            (false, false) => false,
        }
    }

    fn reads(&self, rel: &Path) -> bool {
        reads(&self.scope, &self.root, rel)
    }

    /// Whether the change is confined to the managed block, which the
    /// analysis leaves out.
    fn is_same_text(&self, rel: &Path) -> bool {
        let Some(recorded) = self.texts.get(rel.to_string_lossy().as_ref()) else {
            return false;
        };
        let language = self.scope.language(rel);
        let Some(language) = language.filter(|language| blanks_managed_blocks(*language)) else {
            return false;
        };
        std::fs::read_to_string(self.root.join(rel))
            .is_ok_and(|now| text_fingerprint(&indexed_text(language, &now)) == *recorded)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::Analyzer;
    use std::fs;

    /// A project with an index of it.
    struct Project {
        dir: tempfile::TempDir,
        store: Store,
        info: RepoInfo,
    }

    impl Project {
        /// Analyzes a project that holds `files` (path, content).
        async fn with(files: &[(&str, &str)]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let project = Self {
                store: Store::open(&dir.path().join("db"), "p").await.unwrap(),
                info: RepoInfo {
                    id: "p".to_string(),
                    name: "p".to_string(),
                    path: dir.path().join("p").display().to_string(),
                    analyzed_at: String::new(),
                    symbol_count: 0,
                    file_count: 0,
                    analyzed_commit: None,
                    vector_geometry_version: 0,
                    classification_version: 0,
                    call_record_version: 0,
                },
                dir,
            };
            for (path, content) in files {
                project.write(path, content);
            }
            project.analyzed().await
        }

        async fn analyzed(mut self) -> Self {
            // File systems keep times in steps of some milliseconds.
            std::thread::sleep(Duration::from_millis(20));
            self.info.analyzed_at = chrono::Utc::now().to_rfc3339();
            // As `IndexBuild` does: every analysis fills an empty directory.
            let db = self.dir.path().join(&self.info.analyzed_at);
            let store = Store::open(&db, "p").await.unwrap();
            let analyzer = Analyzer::new(store, self.root()).set_skip_embeddings(true);
            let files = files_to_read(
                &self.root(),
                &IndexScope::for_project(&self.root()).unwrap(),
            );
            analyzer.analyze().await.unwrap();
            self.store = Store::open(&db, "p").await.unwrap();
            record_read_besides(&self.store, files).await.unwrap();
            std::thread::sleep(Duration::from_millis(20));
            self
        }

        fn root(&self) -> PathBuf {
            PathBuf::from(&self.info.path)
        }

        fn write(&self, path: &str, content: &str) {
            let file = self.root().join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }

        fn git(&self, args: &[&str]) {
            let done = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .current_dir(self.root())
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {done:?}");
        }

        async fn freshness(&self) -> Freshness {
            let files = Arc::new(self.store.get_files().await.unwrap());
            Freshness::of(&self.info, files, &self.store).await
        }

        async fn changed(&self) -> Vec<String> {
            let files = Arc::new(self.store.get_files().await.unwrap());
            let changed = changed_files(&self.info, files, &self.store).await;
            let mut changed: Vec<String> = changed
                .unwrap()
                .iter()
                .map(|path| path.display().to_string())
                .collect();
            changed.sort();
            changed
        }
    }

    #[tokio::test]
    async fn edits_additions_and_removals_are_changes() {
        let project = Project::with(&[
            ("src/a.ts", "export const a = 1;"),
            ("src/b.ts", "export const b = 1;"),
            ("src/c.ts", "export const c = 1;"),
        ])
        .await;
        assert_eq!(project.changed().await, [""; 0]);

        project.write("src/a.ts", "export const a = 2;");
        assert_eq!(project.changed().await, ["src/a.ts"]);
        // In a directory that is new as well.
        project.write("lib/new/d.ts", "export const d = 1;");
        assert_eq!(project.changed().await, ["lib/new/d.ts", "src/a.ts"]);
        fs::remove_file(project.root().join("src/b.ts")).unwrap();
        // A renamed file keeps the time of its last write.
        let c = project.root().join("src/c.ts");
        fs::rename(&c, c.with_file_name("e.ts")).unwrap();
        let changed = [
            "lib/new/d.ts",
            "src/a.ts",
            "src/b.ts",
            "src/c.ts",
            "src/e.ts",
        ];
        assert_eq!(project.changed().await, changed);
        assert_eq!(project.analyzed().await.changed().await, [""; 0]);
    }

    /// The files in a directory that is moved keep all their times.
    #[tokio::test]
    async fn a_directory_that_is_moved_brings_its_files() {
        let mut project = Project::with(&[
            ("package.json", "{}"),
            ("src/a.ts", "export const a = 1;"),
            ("one/x.ts", "export const one = 1;"),
            ("two/x.ts", "export const two = 1;"),
        ])
        .await;
        let elsewhere = project.dir.path().join("elsewhere");
        fs::create_dir_all(elsewhere.join("deep")).unwrap();
        fs::write(elsewhere.join("deep/b.ts"), "export const b = 1;").unwrap();
        fs::write(elsewhere.join("logo.png"), "").unwrap();
        project = project.analyzed().await;

        let root = project.root();
        fs::rename(&elsewhere, root.join("src/came")).unwrap();
        assert_eq!(project.changed().await, ["src/came/deep/b.ts"]);
        project = project.analyzed().await;
        assert_eq!(project.changed().await, [""; 0]);
        // Something else gets a place beside them.
        project.write("src/note.log", "");
        project.write("note.log", "");
        assert_eq!(project.changed().await, [""; 0]);

        for (from, to) in [("one", "three"), ("two", "one"), ("three", "two")] {
            fs::rename(root.join(from), root.join(to)).unwrap();
        }
        #[cfg(unix)]
        assert_eq!(project.changed().await, ["one/x.ts", "two/x.ts"]);
    }

    #[tokio::test]
    async fn a_configuration_that_is_gone_is_a_change() {
        let project = Project::with(&[
            (
                CONFIG_FILENAME,
                "[analysis]\nexclude = [\"generated/**\"]\n",
            ),
            ("src/a.ts", "export const a = 1;"),
            ("tsconfig.json", "{\"extends\": \"./config/base.json\"}"),
            ("config/base.json", "{}"),
        ])
        .await;
        for file in [CONFIG_FILENAME, "tsconfig.json"] {
            fs::remove_file(project.root().join(file)).unwrap();
        }
        assert_eq!(project.changed().await, [CONFIG_FILENAME, "tsconfig.json"]);
        assert_eq!(project.analyzed().await.changed().await, [""; 0]);
    }

    #[tokio::test]
    async fn only_what_the_analysis_reads_counts() {
        let config = "[analysis]\nexclude = [\"generated/**\"]\nscip = [\"build/index.scip\"]\n";
        let project = Project::with(&[
            ("src/a.ts", "export const a = 1;"),
            ("generated/g.ts", "export const g = 1;"),
        ])
        .await;
        for unread in [
            ".claude/settings.json",
            "node_modules/x/index.js",
            "build/out.js",
            "logo.png",
        ] {
            project.write(unread, "{}");
        }
        assert_eq!(project.changed().await, [""; 0]);
        for read in ["package.json", "app/spring.factories", "app/x.yaml"] {
            project.write(read, "{}");
            assert_eq!(project.changed().await, [read]);
            fs::remove_file(project.root().join(read)).unwrap();
        }
        // The configuration, and a file it takes out of the index.
        project.write(CONFIG_FILENAME, config);
        assert_eq!(project.changed().await, [CONFIG_FILENAME]);
        let project = project.analyzed().await;
        project.write("generated/h.ts", "export const h = 1;");
        assert_eq!(project.changed().await, [""; 0]);
        project.write("build/index.scip", "");
        assert_eq!(project.changed().await, ["build/index.scip"]);
    }

    /// `myc setup-claude` writes into CLAUDE.md after the analysis.
    #[tokio::test]
    async fn a_managed_block_is_no_change() {
        let block = format!(
            "{}\nrouting\n{}\n",
            crate::index_scope::MANAGED_BLOCK_BEGIN,
            crate::index_scope::MANAGED_BLOCK_END
        );
        let project = Project::with(&[("CLAUDE.md", "# Project\n")]).await;
        project.write("CLAUDE.md", &format!("# Project\n\n{block}"));
        assert_eq!(project.changed().await, [""; 0]);
        project.write("CLAUDE.md", &format!("# Project\n\nMore.\n\n{block}"));
        assert_eq!(project.changed().await, ["CLAUDE.md"]);
        // In any other file the markers are plain text.
        let project = Project::with(&[("src/a.py", "a = 1\n")]).await;
        project.write("src/a.py", &format!("a = 1\n{block}"));
        assert_eq!(project.changed().await, ["src/a.py"]);
    }

    #[tokio::test]
    async fn a_project_that_is_gone_is_unknown() {
        let project = Project::with(&[("src/a.ts", "export const a = 1;")]).await;
        fs::remove_dir_all(project.root()).unwrap();
        let freshness = project.freshness().await;
        assert_eq!(freshness.state, FreshnessState::Unknown);
        assert!(!freshness.is_behind());
    }

    /// An agent asks after an edit, then commits it. The commit records files;
    /// it does not change them.
    #[tokio::test]
    async fn a_commit_of_indexed_files_changes_nothing() {
        let mut project = Project::with(&[("src/a.ts", "export const a = 1;")]).await;
        project.git(&["init", "-q"]);
        project.git(&["add", "."]);
        project.git(&["commit", "-qm", "one"]);
        project.info.analyzed_commit = head_commit(&project.root());
        project.write("src/b.ts", "export const b = 1;");
        let project = project.analyzed().await;
        project.git(&["add", "."]);
        project.git(&["commit", "-qm", "two"]);

        let freshness = project.freshness().await;
        assert_eq!(freshness.state, FreshnessState::Current);
        assert_ne!(freshness.head_commit, freshness.analyzed_commit);
        let line = freshness.line("run analyze to refresh");
        assert!(line.ends_with("with the same files, up to date"), "{line}");
        // Another commit with other files.
        project.git(&["checkout", "-q", "HEAD~1"]);
        assert_eq!(project.freshness().await.changed_files, Some(1));
    }

    #[test]
    fn the_line_names_commits_changes_and_the_way_out() {
        let info = |commit: Option<&str>| RepoInfo {
            id: "p".to_string(),
            name: "p".to_string(),
            path: "/p".to_string(),
            analyzed_at: "2026-11-20T10:00:00+00:00".to_string(),
            symbol_count: 0,
            file_count: 0,
            analyzed_commit: commit.map(str::to_string),
            vector_geometry_version: 0,
            classification_version: 0,
            call_record_version: 0,
        };
        let line = |commit: Option<&str>, head: Option<&str>, changed| {
            Freshness::new(&info(commit), head.map(str::to_string), changed)
                .line("run analyze to refresh")
        };
        let (a, b) = (Some("abcdef0123"), Some("1234567890"));
        assert_eq!(line(a, a, Some(0)), "commit abcdef0 = HEAD, up to date");
        assert_eq!(
            line(a, a, Some(1)),
            "commit abcdef0 = HEAD, but 1 file changed since indexing — run analyze to refresh"
        );
        assert_eq!(
            line(a, b, Some(3)),
            "commit abcdef0, HEAD is now 1234567, but 3 files changed since indexing — run \
             analyze to refresh"
        );
        assert_eq!(
            line(a, b, Some(0)),
            "commit abcdef0, HEAD is now 1234567 with the same files, up to date"
        );
        assert_eq!(
            line(None, None, Some(0)),
            "built 2026-11-20 10:00 UTC, up to date"
        );
        assert!(line(a, None, None).contains("current HEAD unknown; its directory"));
    }
}
