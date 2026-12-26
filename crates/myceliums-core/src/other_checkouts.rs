//! What other checkouts of a project have already embedded (#184).
//!
//! A vector depends on the model and the text of a symbol, not on the
//! directory the project lies in. A new git worktree or a second clone holds
//! almost the text of the checkouts that have an index, so its first index
//! takes their vectors instead of computing them again. That is nearly all the
//! time a first index needs.

use crate::checkout::Checkout;
use crate::config::EmbeddingSection;
use crate::embedding_stats::EmbeddingStats;
use crate::embeddings::{IndexEmbeddingMeta, PreviousVectors, TakenVectors};
use crate::error::Result;
use myceliums_storage::schema::VECTOR_GEOMETRY_VERSION;
use myceliums_storage::{CodeSymbol, RepoInfo, RepoRegistry, Store};
use std::path::{Path, PathBuf};
use tracing::{info, warn};

/// Most indexes one analysis takes vectors from. The checkouts of a project
/// differ little, so further ones hold little that the first do not.
const MAX_INDEXES: usize = 3;

/// The index of another checkout of the project being analyzed.
#[derive(Debug, Clone)]
pub struct CheckoutIndex {
    checkout: PathBuf,
    repo_id: String,
    db_path: PathBuf,
    geometry_version: u32,
}

impl CheckoutIndex {
    /// The indexes in `registry` of other checkouts of the project at `root`
    /// (worktrees of its repository, clones) that have vectors, computed as
    /// `embedding` asks for, the latest analysis first. Anything unreadable
    /// counts as no index: the vectors are then computed.
    pub async fn of_project(
        registry: &RepoRegistry,
        data_dir: &Path,
        root: &Path,
        embedding: &EmbeddingSection,
    ) -> Vec<Self> {
        let Ok(embedder) = IndexEmbeddingMeta::from_config(embedding) else {
            return Vec::new();
        };
        let mut indexes = Vec::new();
        for index in registered(registry, data_dir, root).unwrap_or_default() {
            if index.has_vectors_of(&embedder).await.unwrap_or(false) {
                indexes.push(index);
            }
            if indexes.len() == MAX_INDEXES {
                break;
            }
        }
        indexes
    }

    /// The checkout that was analyzed.
    pub fn checkout(&self) -> &Path {
        &self.checkout
    }

    /// Its vectors, or `None` when it has none that a new index can use.
    async fn vectors(&self) -> Result<Option<PreviousVectors>> {
        PreviousVectors::load(&self.store().await?, self.geometry_version).await
    }

    /// Whether it has any that `embedder` computed. An index whose embedding
    /// was put off or failed names its embedder, too.
    async fn has_vectors_of(&self, embedder: &IndexEmbeddingMeta) -> Result<bool> {
        if self.geometry_version != VECTOR_GEOMETRY_VERSION {
            return Ok(false);
        }
        let store = self.store().await?;
        let recorded = store.get_index_meta(IndexEmbeddingMeta::META_KEY).await?;
        let used: Option<IndexEmbeddingMeta> =
            recorded.and_then(|json| serde_json::from_str(&json).ok());
        if used.is_none_or(|used| used.fingerprint() != embedder.fingerprint()) {
            return Ok(false);
        }
        let stats = EmbeddingStats::load(&store).await?;
        // A background embedding keeps what it has so far with the chunks.
        Ok(stats.is_none_or(|stats| stats.symbols_embedded > 0) || store.chunk_count().await? > 0)
    }

    async fn store(&self) -> Result<Store> {
        Ok(Store::open_existing(&self.db_path, &self.repo_id).await?)
    }
}

/// A linked git worktree that has no index, of a repository that has one.
#[derive(Debug, Clone)]
pub struct NewWorktree {
    /// The directory in it to analyze: what corresponds to the one that was
    /// analyzed in the other checkout.
    pub project: PathBuf,
    /// The index in the other checkout.
    pub like: RepoInfo,
}

impl NewWorktree {
    /// The one that `dir` lies in, if it does. An index of the checkout
    /// around the worktree (`.claude/worktrees/feature`) is not its own.
    pub fn around(registry: &RepoRegistry, dir: &Path) -> Option<Self> {
        let dir = dir.canonicalize().ok()?;
        let here = Checkout::around(&dir).filter(|here| here.is_linked)?;
        let indexed = |info: &RepoInfo| Path::new(&info.path).canonicalize().ok();
        let own = registry.find_containing(&dir).and_then(indexed);
        if own.is_some_and(|own| own.starts_with(&here.top)) {
            return None;
        }
        let of_the_same_repository = registry.repos.values().filter_map(|info| {
            let path = indexed(info)?;
            let there = Checkout::around(&path)?;
            let part = path.strip_prefix(&there.top).ok()?;
            let project: PathBuf = here.top.components().chain(part.components()).collect();
            let answers = there.repository == here.repository && dir.starts_with(&project);
            answers.then(|| Self {
                project,
                like: info.clone(),
            })
        });
        // The closest to `dir`, as for a directory in several indexes.
        of_the_same_repository.max_by_key(|found| {
            let depth = found.project.components().count();
            (depth, found.like.analyzed_at.clone())
        })
    }
}

/// Gives the `symbols` that have no vector in `taken` those of the same text in
/// `indexes`, one index after the other until hardly any symbol lacks one:
/// reading another index takes as long as embedding a few symbols.
pub(crate) async fn fill_gaps(
    taken: &mut TakenVectors,
    symbols: &[CodeSymbol],
    meta: &IndexEmbeddingMeta,
    indexes: &[CheckoutIndex],
) {
    for index in indexes {
        let missing = taken.missing();
        if missing.len() * 100 <= symbols.len() {
            return;
        }
        let checkout = index.checkout.display();
        let vectors = match index.vectors().await {
            Ok(Some(vectors)) => vectors,
            Ok(None) => continue,
            Err(e) => {
                warn!("cannot read the vectors of {checkout}: {e}");
                continue;
            }
        };
        let without: Vec<&CodeSymbol> = missing.iter().map(|&at| &symbols[at]).collect();
        taken.add(&missing, vectors.take_all(&without, meta));
        let found = missing.len() - taken.missing().len();
        info!("Took {found} vectors from the index of {checkout}");
    }
}

/// The indexes in `registry` of other checkouts of the project at `root`, the
/// latest analysis first.
fn registered(registry: &RepoRegistry, data_dir: &Path, root: &Path) -> Option<Vec<CheckoutIndex>> {
    let root = root.canonicalize().ok()?;
    let here = Checkout::around(&root)?;
    // A part of a repository can be analyzed on its own. The text of a symbol
    // names its file from there on, so only the same part has the same texts.
    let part = root.strip_prefix(&here.top).ok()?;
    let mut others: Vec<_> = registry
        .repos
        .values()
        .filter(|info| {
            let is_other = |path: PathBuf| {
                let there = Checkout::around(&path)?;
                let same_part = path.strip_prefix(&there.top).ok()? == part;
                (path != root && same_part && here.shares_project_with(&there)).then_some(())
            };
            let path = Path::new(&info.path).canonicalize().ok();
            path.and_then(is_other).is_some()
        })
        .collect();
    others.sort_by(|a, b| b.analyzed_at.cmp(&a.analyzed_at));
    let index = |info: &&RepoInfo| CheckoutIndex {
        checkout: PathBuf::from(&info.path),
        repo_id: info.id.clone(),
        db_path: RepoRegistry::repo_db_path(data_dir, &info.id),
        geometry_version: info.vector_geometry_version,
    };
    Some(others.iter().map(index).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkout::tests::{clone_of, repository};

    fn register(registry: &mut RepoRegistry, path: &Path, analyzed_at: &str) {
        registry.register(RepoInfo {
            id: path.display().to_string().replace('/', "-"),
            name: "project".to_string(),
            path: path.display().to_string(),
            analyzed_at: analyzed_at.to_string(),
            symbol_count: 0,
            file_count: 0,
            analyzed_commit: None,
            vector_geometry_version: 0,
            classification_version: 0,
            call_record_version: 0,
        });
    }

    fn checkouts(registry: &RepoRegistry, root: &Path) -> Vec<PathBuf> {
        let found = registered(registry, Path::new("/data"), root).unwrap_or_default();
        found.into_iter().map(|index| index.checkout).collect()
    }

    #[test]
    fn worktrees_and_clones_are_found_with_the_latest_analysis_first() {
        let dir = tempfile::tempdir().unwrap();
        let main = repository(dir.path());
        let (w, beside) = (main.join("w"), dir.path().join("beside"));
        let clone = dir.path().join("clone");
        clone_of(&main.display().to_string(), &clone);
        let other = dir.path().join("other");
        clone_of("https://example.com/other.git", &other);
        let removed = dir.path().join("removed");

        let mut registry = RepoRegistry::default();
        register(&mut registry, &main, "2026-01-01T00:00:00Z");
        register(&mut registry, &beside, "2026-01-03T00:00:00Z");
        register(&mut registry, &clone, "2026-01-02T00:00:00Z");
        register(&mut registry, &other, "2026-01-04T00:00:00Z");
        register(&mut registry, &removed, "2026-01-05T00:00:00Z");

        assert_eq!(checkouts(&registry, &w), [&*beside, &clone, &main]);
        assert_eq!(checkouts(&registry, &main), [&*beside, &clone]);
        assert!(checkouts(&registry, &other).is_empty());
        assert!(checkouts(&registry, dir.path()).is_empty(), "no checkout");
    }

    #[test]
    fn a_new_worktree_is_indexed_like_the_closest_index_of_the_repository() {
        let dir = tempfile::tempdir().unwrap();
        let main = repository(dir.path()).canonicalize().unwrap();
        let (w, beside) = (main.join("w"), main.with_file_name("beside"));
        let mut registry = RepoRegistry::default();
        assert!(NewWorktree::around(&registry, &beside).is_none());

        register(&mut registry, &main, "2026-01-01T00:00:00Z");
        register(&mut registry, &main.join("src"), "2026-01-01T00:00:00Z");
        let project = |dir: &Path| {
            let found = NewWorktree::around(&registry, dir)?;
            Some((found.project, PathBuf::from(found.like.path)))
        };
        // `w` lies in the checkout that has the index, `beside` next to it.
        for worktree in [&w, &beside] {
            assert_eq!(project(worktree), Some((worktree.clone(), main.clone())));
            let src = worktree.join("src");
            assert_eq!(project(&src), Some((src.clone(), main.join("src"))));
        }
        assert_eq!(project(&main), None, "not a worktree");

        register(&mut registry, &beside, "2026-01-02T00:00:00Z");
        assert!(NewWorktree::around(&registry, &beside.join("src")).is_none());
        let found = NewWorktree::around(&registry, &w).unwrap();
        assert_eq!(Path::new(&found.like.path), beside, "the latest analysis");
    }

    const DATA: &str = "data";

    fn embedding(model: &str) -> EmbeddingSection {
        EmbeddingSection {
            provider: "openai-compatible".to_string(),
            model: model.to_string(),
            base_url: Some("http://127.0.0.1:9/v1".to_string()),
            dim: Some(4),
            ..Default::default()
        }
    }

    fn symbols(count: u32) -> Vec<CodeSymbol> {
        let symbol = |i| CodeSymbol {
            uid: format!("ours-{i}"),
            name: format!("f{i}"),
            qualified_name: format!("f{i}"),
            kind: myceliums_storage::SymbolKind::Function,
            file_path: "src/a.ts".to_string(),
            start_line: i,
            end_line: i,
            signature: String::new(),
            content: String::new(),
            repo_id: "ours".to_string(),
            metadata: None,
        };
        (0..count).map(symbol).collect()
    }

    /// Registers an index of `path` below `dir` in which every one of `symbols`
    /// has a vector, computed as `embedding` says.
    async fn embedded(
        registry: &mut RepoRegistry,
        dir: &Path,
        path: &Path,
        symbols: &[CodeSymbol],
        embedding: &EmbeddingSection,
    ) {
        register(registry, path, "2026-01-01T00:00:00Z");
        let info = registry
            .repos
            .values_mut()
            .find(|info| Path::new(&info.path) == path);
        let info = info.unwrap();
        info.vector_geometry_version = myceliums_storage::schema::VECTOR_GEOMETRY_VERSION;
        let db = RepoRegistry::repo_db_path(&dir.join(DATA), &info.id);
        std::fs::create_dir_all(&db).unwrap();
        let store = Store::open(&db, &info.id).await.unwrap();
        store.set_embedding_dim(4);
        let theirs: Vec<CodeSymbol> = symbols
            .iter()
            .map(|symbol| CodeSymbol {
                uid: format!("theirs-{}", symbol.uid),
                repo_id: info.id.clone(),
                ..symbol.clone()
            })
            .collect();
        store.store_symbols(&theirs).await.unwrap();
        let vectors = theirs.iter().enumerate().map(|(i, symbol)| {
            let mut vector = vec![0.0; 4];
            vector[i % 4] = 1.0;
            (symbol.uid.clone(), vector)
        });
        store.store_embeddings(vectors.collect()).await.unwrap();
        let meta = IndexEmbeddingMeta::from_config(embedding).unwrap();
        let meta = serde_json::to_string(&meta).unwrap();
        store
            .set_index_meta(IndexEmbeddingMeta::META_KEY, &meta)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn only_vectors_of_the_same_model_are_offered() {
        let dir = tempfile::tempdir().unwrap();
        let main = repository(dir.path());
        let beside = dir.path().join("beside");
        let mut registry = RepoRegistry::default();
        embedded(
            &mut registry,
            dir.path(),
            &main,
            &symbols(1),
            &embedding("a"),
        )
        .await;
        // Registered, but without an index.
        register(&mut registry, &main.join("w"), "2026-01-02T00:00:00Z");
        let data = dir.path().join(DATA);
        for (model, expected) in [("a", 1), ("b", 0)] {
            let found =
                CheckoutIndex::of_project(&registry, &data, &beside, &embedding(model)).await;
            assert_eq!(found.len(), expected, "model {model}");
        }

        // An analysis whose embedding failed names its model as well.
        let info = registry.find_by_path(main.to_str().unwrap()).unwrap();
        let db = RepoRegistry::repo_db_path(&data, &info.id);
        let store = Store::open(&db, &info.id).await.unwrap();
        EmbeddingStats::complete(1, 0).record(&store).await.unwrap();
        let found = CheckoutIndex::of_project(&registry, &data, &beside, &embedding("a")).await;
        assert!(found.is_empty());
    }

    /// Reading another index takes time, also when it is for one symbol.
    #[tokio::test]
    async fn another_index_is_read_for_many_symbols_not_for_a_few() {
        let dir = tempfile::tempdir().unwrap();
        let main = repository(dir.path());
        let (section, symbols) = (embedding("a"), symbols(200));
        let mut registry = RepoRegistry::default();
        embedded(&mut registry, dir.path(), &main, &symbols, &section).await;
        let data = dir.path().join(DATA);
        let beside = dir.path().join("beside");
        let indexes = CheckoutIndex::of_project(&registry, &data, &beside, &section).await;
        let meta = IndexEmbeddingMeta::from_config(&section).unwrap();
        for (gaps, left) in [(2, 2), (3, 0), (200, 0)] {
            let mut taken = TakenVectors {
                primary: vec![Some(vec![0.5; 4]); 200],
                ..Default::default()
            };
            taken.primary[..gaps].fill(None);
            fill_gaps(&mut taken, &symbols, &meta, &indexes).await;
            assert_eq!(taken.missing().len(), left, "{gaps} without a vector");
            let theirs = |i: usize| (0..4).map(|at| f32::from(at == i % 4)).collect::<Vec<_>>();
            for (i, vector) in taken.primary.iter().enumerate().skip(left) {
                let expected = if i < gaps { theirs(i) } else { vec![0.5; 4] };
                assert_eq!(vector.as_ref(), Some(&expected), "symbol {i}");
            }
        }
    }

    /// `myc analyze packages/a` names files from `packages/a` on.
    #[test]
    fn only_the_same_part_of_the_project_counts() {
        let dir = tempfile::tempdir().unwrap();
        let main = repository(dir.path());
        let beside = dir.path().join("beside");
        let mut registry = RepoRegistry::default();
        register(&mut registry, &main, "2026-01-01T00:00:00Z");
        register(&mut registry, &main.join("src"), "2026-01-01T00:00:00Z");
        assert_eq!(checkouts(&registry, &beside), [&*main]);
        assert_eq!(
            checkouts(&registry, &beside.join("src")),
            [&*main.join("src")]
        );
    }
}
