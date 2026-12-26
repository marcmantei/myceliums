//! Whether an index can be used as it is.
//!
//! [`check_cache`] says whether an analysis that was stored before can be
//! reused or has to run again: because of its format, its age, or files that
//! changed since ([`Freshness`]).

use crate::error::Result;
use crate::freshness::Freshness;
use myceliums_storage::{schema, RepoInfo, RepoRegistry, Store};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

/// Result of checking whether cached analysis can be reused.
#[derive(Debug)]
pub enum CacheDecision {
    /// Cached analysis is fresh enough to reuse.
    UseCached {
        /// The registered id of the cached analysis.
        repo_id: String,
        /// How current it is.
        freshness: Freshness,
    },
    /// Re-analysis is needed.
    ReanalyzeNeeded {
        /// Why the cache cannot be used.
        reason: String,
    },
}

/// Minutes after which an index is built again even if no file changed, when
/// the caller names no other limit.
pub const DEFAULT_MAX_AGE_MINUTES: u64 = 60;

/// Whether the index below `data_dir` that `info` describes can be used as it
/// is: written by this version of the analysis, not older than
/// `max_age_minutes`, and no file it concerns changed since.
pub async fn check_cache(info: &RepoInfo, data_dir: &Path, max_age_minutes: u64) -> CacheDecision {
    match reason_to_analyze(info, data_dir, max_age_minutes).await {
        Ok(freshness) => CacheDecision::UseCached {
            repo_id: info.id.clone(),
            freshness,
        },
        Err(reason) => CacheDecision::ReanalyzeNeeded { reason },
    }
}

async fn reason_to_analyze(
    info: &RepoInfo,
    data_dir: &Path,
    max_age_minutes: u64,
) -> std::result::Result<Freshness, String> {
    if let Some(reason) = outdated_format(info) {
        return Err(reason);
    }
    let analyzed_at = chrono::DateTime::parse_from_rfc3339(&info.analyzed_at)
        .map_err(|_| "Could not parse analyzed_at timestamp".to_string())?;
    let age = chrono::Utc::now().signed_duration_since(analyzed_at);
    let age = age.num_minutes().max(0) as u64;
    if age > max_age_minutes {
        return Err(format!(
            "Analysis is {age} minutes old (max: {max_age_minutes})"
        ));
    }
    match freshness_in(data_dir, info).await {
        Ok(freshness) if freshness.is_behind() => Err(format!(
            "{} files changed since the analysis",
            freshness.changed_files.unwrap_or_default()
        )),
        Ok(freshness) => Ok(freshness),
        Err(e) => Err(format!("the index cannot be read: {e}")),
    }
}

/// How current the index below `data_dir` is that `info` describes.
pub async fn freshness_in(data_dir: &Path, info: &RepoInfo) -> Result<Freshness> {
    let db_path = RepoRegistry::repo_db_path(data_dir, &info.id);
    let store = Store::open_existing(&db_path, &info.id).await?;
    let files = Arc::new(store.get_files().await?);
    Ok(Freshness::of(info, files, &store).await)
}

/// Why an index has to be built again although no file changed: another version
/// of the analysis wrote it, which recorded less, or something else. `None`
/// when this version did.
pub fn outdated_format(info: &RepoInfo) -> Option<String> {
    // Vectors from before embeddings were L2-normalized: their L2 ordering is
    // not cosine ordering (issue #29).
    if info.vector_geometry_version != schema::VECTOR_GEOMETRY_VERSION {
        return Some(format!(
            "Vector geometry version {} is stale (current: {}) — embeddings must be rebuilt",
            info.vector_geometry_version,
            schema::VECTOR_GEOMETRY_VERSION
        ));
    }
    // From before symbols were classified as test or product code (#146): it
    // ranks its tests like product code.
    if info.classification_version != schema::SYMBOL_CLASSIFICATION_VERSION {
        return Some(format!(
            "Symbol classification version {} is stale (current: {}) — test code must be \
             re-classified so search can rank it below product code",
            info.classification_version,
            schema::SYMBOL_CLASSIFICATION_VERSION
        ));
    }
    // From before every caller's unlinked calls were recorded (#169): its graph
    // walks would look complete.
    if info.call_record_version != schema::CALL_RECORD_VERSION {
        return Some(format!(
            "Call record version {} is stale (current: {}) — the calls graph walks cannot \
             follow must be recorded",
            info.call_record_version,
            schema::CALL_RECORD_VERSION
        ));
    }
    None
}

/// Whether an older version of the analysis wrote the index. One that a newer
/// version wrote is left to that one: two installed versions must not rebuild
/// each other's index in turn.
pub fn is_from_older_version(info: &RepoInfo) -> bool {
    info.vector_geometry_version < schema::VECTOR_GEOMETRY_VERSION
        || info.classification_version < schema::SYMBOL_CLASSIFICATION_VERSION
        || info.call_record_version < schema::CALL_RECORD_VERSION
}

/// Get the current HEAD commit hash for a repository.
pub fn get_head_commit(repo_path: &Path) -> Result<String> {
    let output = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(repo_path)
        .output()?;

    if !output.status.success() {
        crate::error::bail!(
            "git rev-parse HEAD failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}

// ── In-process query result cache ────────────────────────────────────

use dashmap::DashMap;
use rustc_hash::FxHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

struct CacheEntry {
    result: String,
    created_at: Instant,
}

/// Thread-safe, TTL-based query result cache.
///
/// Keyed on `(query, repo_id, commit)` triples so results are automatically
/// invalidated when the repository advances to a new commit.
pub struct QueryCache {
    entries: DashMap<u64, CacheEntry>,
    max_entries: usize,
    ttl: Duration,
    hits: AtomicU64,
    misses: AtomicU64,
}

impl QueryCache {
    /// Create a new cache with the given capacity and TTL (in seconds).
    pub fn new(max_entries: usize, ttl_secs: u64) -> Self {
        Self {
            entries: DashMap::with_capacity(max_entries),
            max_entries,
            ttl: Duration::from_secs(ttl_secs),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    /// Look up a cached result. Returns `None` on miss or expiry.
    pub fn get(&self, query: &str, repo_id: &str, commit: &str) -> Option<String> {
        let key = Self::make_key(query, repo_id, commit);
        if let Some(entry) = self.entries.get(&key) {
            if entry.created_at.elapsed() < self.ttl {
                self.hits.fetch_add(1, Ordering::Relaxed);
                return Some(entry.result.clone());
            }
            drop(entry); // drop Ref before remove
            self.entries.remove(&key);
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        None
    }

    /// Insert a query result into the cache, evicting expired or oldest
    /// entries when at capacity.
    pub fn insert(&self, query: &str, repo_id: &str, commit: &str, result: String) {
        let key = Self::make_key(query, repo_id, commit);
        // Evict if at capacity
        if self.entries.len() >= self.max_entries {
            let mut to_remove = None;
            for entry in self.entries.iter() {
                if entry.value().created_at.elapsed() >= self.ttl {
                    to_remove = Some(*entry.key());
                    break;
                }
            }
            if to_remove.is_none() {
                // No expired entry found — evict the first entry we see.
                if let Some(entry) = self.entries.iter().next() {
                    to_remove = Some(*entry.key());
                }
            }
            if let Some(k) = to_remove {
                self.entries.remove(&k);
            }
        }
        self.entries.insert(
            key,
            CacheEntry {
                result,
                created_at: Instant::now(),
            },
        );
    }

    /// Remove all cached entries (e.g. after a new analysis completes).
    pub fn invalidate_repo(&self, _repo_id: &str) {
        self.entries.clear();
    }

    /// Return `(hits, misses)` counters.
    pub fn stats(&self) -> (u64, u64) {
        (
            self.hits.load(Ordering::Relaxed),
            self.misses.load(Ordering::Relaxed),
        )
    }

    fn make_key(query: &str, repo_id: &str, commit: &str) -> u64 {
        let mut hasher = FxHasher::default();
        query.hash(&mut hasher);
        repo_id.hash(&mut hasher);
        commit.hash(&mut hasher);
        hasher.finish()
    }
}

#[cfg(all(test, feature = "embeddings"))]
mod check_cache_tests {
    use super::*;
    use crate::index_build::{BuildOptions, IndexBuild};
    use crate::lock::{AnalysisLock, LockOutcome};
    use std::path::PathBuf;

    /// A project with one file and an index of it, built a moment ago.
    async fn analyzed(data: &Path) -> (PathBuf, RepoInfo) {
        let project = data.canonicalize().unwrap().join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("a.ts"), "export const a = 1;").unwrap();
        let options = BuildOptions {
            skip_embeddings: true,
            ..Default::default()
        };
        let build = IndexBuild::prepare(data, &project, None, options)
            .await
            .unwrap();
        let id = crate::analyzer::repo_id_from_path(&project);
        let LockOutcome::Acquired(lock) = AnalysisLock::acquire(data, &id).unwrap() else {
            panic!("locked");
        };
        (project, build.run(&lock).await.unwrap().info)
    }

    async fn reason(info: &RepoInfo, data: &Path) -> Option<String> {
        match check_cache(info, data, DEFAULT_MAX_AGE_MINUTES).await {
            CacheDecision::UseCached { .. } => None,
            CacheDecision::ReanalyzeNeeded { reason } => Some(reason),
        }
    }

    #[tokio::test]
    async fn an_index_is_used_until_a_file_changes() {
        let data = tempfile::tempdir().unwrap();
        let (project, info) = analyzed(data.path()).await;
        assert_eq!(reason(&info, data.path()).await, None);
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(project.join("b.ts"), "export const b = 1;").unwrap();
        let reason = reason(&info, data.path()).await.unwrap();
        assert_eq!(reason, "1 files changed since the analysis");
    }

    #[tokio::test]
    async fn age_and_format_call_for_another_analysis() {
        let data = tempfile::tempdir().unwrap();
        let (_, info) = analyzed(data.path()).await;
        let changed = |change: fn(&mut RepoInfo)| {
            let mut info = info.clone();
            change(&mut info);
            info
        };
        for (info, expected) in [
            (
                changed(|info| info.analyzed_at = "2020-01-01T00:00:00Z".to_string()),
                "minutes old",
            ),
            (
                changed(|info| info.vector_geometry_version -= 1),
                "geometry",
            ),
            (
                changed(|info| info.classification_version = 0),
                "classification",
            ),
            (
                changed(|info| info.call_record_version = 0),
                "Call record version 0",
            ),
        ] {
            let reason = reason(&info, data.path()).await.expect(expected);
            assert!(reason.contains(expected), "{reason}");
        }
        assert!(is_from_older_version(&changed(|info| {
            info.call_record_version = 0
        })));
        let newer = changed(|info| info.call_record_version += 1);
        assert!(outdated_format(&newer).is_some() && !is_from_older_version(&newer));
    }

    #[tokio::test]
    async fn a_missing_index_is_built_again() {
        let data = tempfile::tempdir().unwrap();
        let (_, info) = analyzed(data.path()).await;
        crate::remove_index(&RepoRegistry::repo_db_path(data.path(), &info.id)).unwrap();
        let reason = reason(&info, data.path()).await.unwrap();
        assert!(reason.contains("cannot be read"), "{reason}");
    }
}

#[cfg(test)]
mod query_cache_tests {
    use super::*;

    #[test]
    fn query_cache_insert_and_get() {
        let cache = QueryCache::new(64, 60);
        cache.insert("SELECT *", "repo-1", "abc123", "result-1".to_string());

        let hit = cache.get("SELECT *", "repo-1", "abc123");
        assert_eq!(hit, Some("result-1".to_string()));

        // Different commit → miss
        let miss = cache.get("SELECT *", "repo-1", "def456");
        assert_eq!(miss, None);
    }

    #[test]
    fn query_cache_ttl_expiry() {
        // 1 ms TTL so entries expire almost immediately
        let cache = QueryCache {
            entries: DashMap::with_capacity(64),
            max_entries: 64,
            ttl: Duration::from_millis(1),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        };
        cache.insert("q", "r", "c", "val".to_string());
        std::thread::sleep(Duration::from_millis(5));

        let result = cache.get("q", "r", "c");
        assert_eq!(result, None, "entry should have expired");
    }

    #[test]
    fn query_cache_invalidate_repo() {
        let cache = QueryCache::new(64, 60);
        cache.insert("q1", "repo-1", "c1", "v1".to_string());
        cache.insert("q2", "repo-1", "c1", "v2".to_string());

        cache.invalidate_repo("repo-1");

        assert_eq!(cache.get("q1", "repo-1", "c1"), None);
        assert_eq!(cache.get("q2", "repo-1", "c1"), None);
    }

    #[test]
    fn query_cache_stats_counting() {
        let cache = QueryCache::new(64, 60);
        cache.insert("q", "r", "c", "v".to_string());

        // 1 hit
        let _ = cache.get("q", "r", "c");
        // 2 misses
        let _ = cache.get("q", "r", "other");
        let _ = cache.get("missing", "r", "c");

        let (hits, misses) = cache.stats();
        assert_eq!(hits, 1);
        assert_eq!(misses, 2);
    }

    #[test]
    fn query_cache_capacity_eviction() {
        let cache = QueryCache::new(2, 60);
        cache.insert("q1", "r", "c", "v1".to_string());
        cache.insert("q2", "r", "c", "v2".to_string());
        // At capacity — inserting a third should evict one
        cache.insert("q3", "r", "c", "v3".to_string());

        // The newest entry must exist
        assert_eq!(cache.get("q3", "r", "c"), Some("v3".to_string()));
        // At most 2 entries remain
        assert!(cache.entries.len() <= 2);
    }
}
