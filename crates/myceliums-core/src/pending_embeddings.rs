//! Embedding the symbols an index in use holds without a vector, resumably
//! (#157).
//!
//! A full analysis with [`crate::Analyzer::defer_embeddings`] builds the graph
//! and leaves every symbol it could not take a vector over for to this step.
//! The MCP server runs it in the background after `analyze` answered, so a
//! first index — hundreds of megabytes of model download and minutes of
//! inference with the default model — never runs inside one tool call. `myc
//! analyze` waits for it, but the graph is in use meanwhile, and a run that is
//! interrupted after an hour has not lost the hour (#243).
//!
//! It writes the live index while tools read it, so it touches no table the
//! graph is read from until it is done. Every few slices, the vectors so far
//! are added to the `chunks` table — a symbol's own vector staged as chunk 0,
//! next to its body chunks — where vector search finds them, and the
//! accounting is updated; neither table counts towards the index's graph
//! generation ([`crate::service::UNCACHED_TABLES`]), so cached graphs stay and
//! running reads do not fail. At the end the staged vectors move onto their
//! symbols' rows in one write, and the tables are compacted. A run that stops
//! — the process ends, the model or a write fails — keeps what it staged; the
//! next run moves that first and embeds only the rest.

use crate::embedding_stats::EmbeddingStats;
use crate::embeddings::{embedding_stopped, get_embedder_for, EmbedOptions, IndexEmbeddingMeta};
use crate::error::{MyceliumError, Result};
use crate::progress::EmbeddingProgress;
use myceliums_storage::{ChunkVector, CodeSymbol, Store};
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// Symbols embedded per slice: how often a stop request and the progress are
/// looked at between model calls.
pub const PENDING_SLICE_SYMBOLS: usize = 256;

/// Symbols that are put in order of their length before they are sliced. A
/// model batch is padded to its longest text, so symbols of about one length
/// in a slice save work: 15 % of the tokens on a repository of 36,000 symbols
/// (#243). Not all symbols at once: the search by meaning covers what is
/// embedded so far, and that should not be the longest symbols alone.
const SORTED_SYMBOLS: usize = 16 * PENDING_SLICE_SYMBOLS;

/// Staged vectors are written once this many symbols are embedded...
pub const PERSIST_SYMBOLS: usize = 1024;

/// ...or once this long has passed since the last write: what a stopped run
/// loses at most.
pub const PERSIST_INTERVAL: Duration = Duration::from_secs(20);

/// Called with the pending symbols embedded so far as [`embed_pending`]
/// proceeds.
pub type PendingProgress<'a> = &'a (dyn Fn(EmbeddingProgress) + Send + Sync);

/// The texts of the pending symbols, in the order they are embedded. The time
/// left is estimated from their bytes and not from their number: a model reads
/// a long text for a hundred times as long as a short one, and the long ones
/// come first ([`SORTED_SYMBOLS`]).
struct Workload {
    /// The bytes before each symbol; the last entry counts all of them.
    bytes_before: Vec<usize>,
}

impl Workload {
    fn of(bytes: impl Iterator<Item = usize>) -> Self {
        let mut bytes_before = vec![0];
        bytes_before.extend(bytes.scan(0, |sum, bytes| {
            *sum += bytes;
            Some(*sum)
        }));
        Self { bytes_before }
    }

    /// How long the symbols after the first `done` take if these took
    /// `elapsed`; nothing before there is a pace, or when none is left.
    fn time_left(&self, done: usize, elapsed: Duration) -> Option<Duration> {
        let total = *self.bytes_before.last()?;
        let read = *self.bytes_before.get(done)?;
        (0 < read && read < total).then(|| elapsed.mul_f64((total - read) as f64 / read as f64))
    }
}

/// What a run of [`embed_pending`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingOutcome {
    /// Symbols the index holds.
    pub symbols_total: usize,
    /// Symbols that had no vector when the run started.
    pub pending: usize,
    /// Of those, the ones this run embedded and stored.
    pub embedded: usize,
    /// Texts that the embedding server refused whole and took only cut short;
    /// their symbols are among the embedded ones.
    pub cut: usize,
    /// Of the pending symbols, the ones the embedding server has no vector
    /// for: it does not take their text, or answers without finite numbers.
    pub refused: usize,
    /// What the server answered to the last of them.
    pub refusal: Option<String>,
    /// Whether the run stopped early because `stop` (or
    /// [`crate::embeddings::stop_embedding`]) asked it to.
    pub stopped: bool,
}

/// The pending symbols of the index in `store`: those without a vector.
pub async fn pending_symbols(store: &Store) -> Result<(Vec<CodeSymbol>, usize)> {
    let symbols = store.get_symbols_with_vectors().await?;
    let total = symbols.len();
    let pending = symbols
        .into_iter()
        .filter_map(|(symbol, vector)| vector.is_none().then_some(symbol))
        .collect();
    Ok((pending, total))
}

/// Embed every symbol of the index in `store` that has no vector, with the
/// embedder the index records, [`PENDING_SLICE_SYMBOLS`] at a time, staging
/// the vectors and moving them onto the symbols' rows at the end (see the
/// module documentation). `stop` is asked before every slice and between
/// two model batches; a stopped run keeps what it staged.
///
/// Fails when the index records no embedder, when the model cannot be loaded
/// or embed, or when a write fails; the accounting then counts the symbols
/// still without a vector as failures, and what was staged stays.
pub async fn embed_pending(
    store: &Store,
    options: EmbedOptions,
    progress: Option<PendingProgress<'_>>,
    stop: &(dyn Fn() -> bool + Send + Sync),
) -> Result<PendingOutcome> {
    let outcome = embed_and_store(store, options, progress, stop).await;
    if outcome.is_err() {
        // What failed may be the store itself.
        if let Err(e) = count_failures(store).await {
            warn!("Failed to update embedding accounting in index: {e:#}");
        }
    }
    outcome
}

/// Counts every symbol without a vector as a failure: the run ended with an
/// error, and only a run that somebody asks for embeds them (#272).
async fn count_failures(store: &Store) -> Result<()> {
    let Some(stats) = EmbeddingStats::load(store).await? else {
        return Ok(());
    };
    let without_vector = stats.symbols_total.saturating_sub(stats.symbols_embedded);
    EmbeddingStats {
        embedding_failures: without_vector,
        ..stats
    }
    .record(store)
    .await
}

/// [`embed_pending`]; an error leaves the accounting at the last write.
async fn embed_and_store(
    store: &Store,
    options: EmbedOptions,
    progress: Option<PendingProgress<'_>>,
    stop: &(dyn Fn() -> bool + Send + Sync),
) -> Result<PendingOutcome> {
    let meta: IndexEmbeddingMeta = match store.get_index_meta(IndexEmbeddingMeta::META_KEY).await? {
        Some(json) => serde_json::from_str(&json)?,
        None => {
            return Err(MyceliumError::Embedding(
                "the index records no embedding model; run a full analysis".to_string(),
            ))
        }
    };
    store.set_embedding_dim(meta.dim as i32);
    let stopped = || stop() || embedding_stopped();
    // What an earlier run staged and did not move.
    let leftovers = store.promote_staged_vectors().await?;
    if leftovers > 0 {
        info!("Moved {leftovers} vectors a stopped background embedding had staged");
    }
    let (mut pending, symbols_total) = pending_symbols(store).await?;
    for symbols in pending.chunks_mut(SORTED_SYMBOLS) {
        symbols.sort_by_key(|symbol| std::cmp::Reverse(symbol.content.len()));
    }
    let mut outcome = PendingOutcome {
        symbols_total,
        pending: pending.len(),
        embedded: 0,
        cut: 0,
        refused: 0,
        refusal: None,
        stopped: false,
    };
    let embedded_before = symbols_total - pending.len();
    let record = |embedded: usize, failures: usize| EmbeddingStats {
        symbols_total,
        symbols_embedded: embedded_before + embedded,
        embedding_failures: failures,
    };
    record(0, 0).record(store).await?;
    if pending.is_empty() {
        if leftovers > 0 {
            compact(store).await;
        }
        return Ok(outcome);
    }
    info!(
        "Embedding {} of {} symbols of the index in use ({})",
        pending.len(),
        symbols_total,
        meta.identity()
    );
    // Rows a run of an earlier build stored before the symbol's own vector:
    // the symbol is embedded again, chunks included.
    let uids: Vec<String> = pending.iter().map(|s| s.uid.clone()).collect();
    store.delete_chunk_vectors_of(&uids).await?;
    store.ensure_chunks_table().await?;
    let report = |done: usize, time_left: Option<Duration>| {
        if let Some(progress) = progress {
            progress(EmbeddingProgress {
                done,
                total: pending.len(),
                time_left,
            });
        }
    };
    report(0, None);
    let embedder = match get_embedder_for(meta.clone()).await {
        Ok(embedder) => embedder,
        Err(e) if e.is_cancelled() || stopped() => {
            outcome.stopped = true;
            return Ok(outcome);
        }
        Err(e) => return Err(e),
    };
    let workload = Workload::of(pending.iter().map(|s| embedder.text_bytes(s)));
    // Without the time the model took to download and to load.
    let began = Instant::now();
    let report = |done| report(done, workload.time_left(done, began.elapsed()));
    let mut staged: Vec<ChunkVector> = Vec::new();
    let mut staged_symbols = 0;
    let mut last_write = Instant::now();
    let mut done = 0;
    for slice in pending.chunks(PENDING_SLICE_SYMBOLS) {
        if stopped() {
            outcome.stopped = true;
            break;
        }
        let refs: Vec<&CodeSymbol> = slice.iter().collect();
        let within = |texts_done: usize, texts_total: usize| {
            report(done + texts_done * slice.len() / texts_total.max(1));
        };
        let mut vectors = match embedder
            .embed_index_until(&refs, options, None, Some(&within), &stopped)
            .await
        {
            Ok(vectors) => vectors,
            Err(e) if e.is_cancelled() => {
                outcome.stopped = true;
                break;
            }
            Err(e) => {
                outcome.embedded += write_staged(store, &mut staged, &mut staged_symbols).await?;
                record(outcome.embedded, outcome.refused)
                    .record(store)
                    .await?;
                return Err(e);
            }
        };
        outcome.cut += vectors.cut;
        if let Some(refusal) = vectors.refusal.take() {
            outcome.refusal = Some(refusal);
        }
        let chunks = vectors.chunk_rows(&refs);
        for (symbol, vector) in refs.iter().zip(vectors.primary) {
            let Some(vector) = vector else {
                outcome.refused += 1;
                continue;
            };
            staged_symbols += 1;
            staged.push(ChunkVector {
                symbol_uid: symbol.uid.clone(),
                file_path: symbol.file_path.clone(),
                chunk_index: 0,
                text_hash: String::new(),
                vector,
            });
        }
        staged.extend(chunks);
        done += slice.len();
        if staged_symbols >= PERSIST_SYMBOLS || last_write.elapsed() >= PERSIST_INTERVAL {
            outcome.embedded += write_staged(store, &mut staged, &mut staged_symbols).await?;
            record(outcome.embedded, outcome.refused)
                .record(store)
                .await?;
            last_write = Instant::now();
        }
        report(done);
    }
    outcome.embedded += write_staged(store, &mut staged, &mut staged_symbols).await?;
    record(outcome.embedded, outcome.refused)
        .record(store)
        .await?;
    if !outcome.stopped {
        // Every vector there will be: onto the symbols' rows, in one write.
        let promoted = store.promote_staged_vectors().await?;
        if promoted < outcome.embedded {
            warn!(
                "{} of {} embedded symbols were no longer in the index",
                outcome.embedded - promoted,
                outcome.embedded
            );
        }
        compact(store).await;
    }
    info!(
        "Embedded {} of {} pending symbols, {} cut and {} refused by the server{}",
        outcome.embedded,
        outcome.pending,
        outcome.cut,
        outcome.refused,
        if outcome.stopped { " (stopped)" } else { "" }
    );
    Ok(outcome)
}

/// Adds the staged rows to the `chunks` table in one write; returns how many
/// symbols they cover.
async fn write_staged(
    store: &Store,
    staged: &mut Vec<ChunkVector>,
    staged_symbols: &mut usize,
) -> Result<usize> {
    if staged.is_empty() {
        return Ok(0);
    }
    store.store_chunk_vectors(std::mem::take(staged)).await?;
    Ok(std::mem::take(staged_symbols))
}

/// Compacts the tables the embedding wrote in many small commits. Best
/// effort: an uncompacted table is only slower to scan.
async fn compact(store: &Store) {
    if let Err(e) = store.compact_vector_tables().await {
        warn!("Could not compact the vector tables: {e:#}");
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::config::ProjectConfig;
    use crate::embeddings::PreviousVectors;
    use crate::Analyzer;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Dimension of the fake model's vectors.
    pub(crate) const FAKE_DIM: usize = 8;

    /// A deterministic, non-zero unit-free vector for `text`.
    fn fake_vector(text: &str) -> Vec<f32> {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(text.as_bytes());
        (0..FAKE_DIM).map(|i| 1.0 + digest[i] as f32).collect()
    }

    /// An OpenAI-compatible embeddings endpoint on localhost: the base URL
    /// and how many texts it has embedded.
    pub(crate) async fn fake_embedding_server() -> (String, Arc<AtomicUsize>) {
        embedding_server_with(|_| None).await
    }

    /// [`fake_embedding_server`] that answers a request with the error status
    /// `error` returns for its texts.
    pub(crate) async fn embedding_server_with(
        error: impl Fn(&[&str]) -> Option<u16> + Send + Sync + 'static,
    ) -> (String, Arc<AtomicUsize>) {
        let texts = Arc::new(AtomicUsize::new(0));
        let counter = texts.clone();
        let base_url = server_answering(move |inputs| match error(inputs) {
            Some(status) => (status, r#"{"error":"not taken"}"#.to_string()),
            None => {
                counter.fetch_add(inputs.len(), Ordering::SeqCst);
                (200, vectors_for(inputs))
            }
        })
        .await;
        (base_url, texts)
    }

    /// The body of an answer with a vector for each of `texts`.
    fn vectors_for(texts: &[&str]) -> String {
        let data: Vec<serde_json::Value> = texts
            .iter()
            .enumerate()
            .map(|(i, text)| serde_json::json!({ "index": i, "embedding": fake_vector(text) }))
            .collect();
        serde_json::json!({ "data": data }).to_string()
    }

    /// A server on localhost that answers a request for vectors with the
    /// status and the body `answer` returns for its texts: the base URL.
    async fn server_answering(
        answer: impl Fn(&[&str]) -> (u16, String) + Send + Sync + 'static,
    ) -> String {
        let answer = Arc::new(answer);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let answer = answer.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 8192];
                    let (body_at, length) = loop {
                        let n = socket.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..end]).to_lowercase();
                            let length: usize = head
                                .lines()
                                .find_map(|l| l.strip_prefix("content-length:"))
                                .and_then(|v| v.trim().parse().ok())
                                .unwrap_or(0);
                            break (end + 4, length);
                        }
                    };
                    while buf.len() < body_at + length {
                        let n = socket.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let request: serde_json::Value =
                        serde_json::from_slice(&buf[body_at..body_at + length]).unwrap();
                    let inputs: Vec<&str> = request["input"]
                        .as_array()
                        .map(|inputs| inputs.iter().filter_map(|t| t.as_str()).collect())
                        .unwrap_or_default();
                    let (status, body) = answer(&inputs);
                    let head = format!(
                        "HTTP/1.1 {status} -\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(body.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}/v1")
    }

    /// A server on localhost that takes every connection and never answers:
    /// the base URL, and how many connections there were.
    pub(crate) async fn silent_server() -> (String, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let connections = Arc::new(AtomicUsize::new(0));
        let counter = connections.clone();
        tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                open.push(socket);
                counter.fetch_add(1, Ordering::SeqCst);
            }
        });
        (format!("http://{addr}/v1"), connections)
    }

    pub(crate) fn config(base_url: &str) -> ProjectConfig {
        let mut config = ProjectConfig::default();
        config.embedding.provider = "openai-compatible".to_string();
        config.embedding.model = "fake".to_string();
        config.embedding.base_url = Some(base_url.to_string());
        config.embedding.dim = Some(FAKE_DIM);
        config
    }

    /// A project of `n` TypeScript functions in two files.
    fn project(root: &Path, n: usize, changed: bool) {
        std::fs::create_dir_all(root.join("src")).unwrap();
        let functions = |from: usize, to: usize| {
            (from..to)
                .map(|i| format!("export function f{i}(): number {{\n    return {i};\n}}\n"))
                .collect::<String>()
        };
        std::fs::write(root.join("src/a.ts"), functions(0, n / 2)).unwrap();
        let mut b = functions(n / 2, n);
        if changed {
            b.push_str("export function added(): number {\n    return -1;\n}\n");
        }
        std::fs::write(root.join("src/b.ts"), b).unwrap();
    }

    async fn deferred(root: &Path, db: &Path, base_url: &str) -> crate::analyzer::AnalysisResult {
        let store = Store::open(db, "pending-test").await.unwrap();
        Analyzer::with_config(store, root.to_path_buf(), config(base_url))
            .defer_embeddings(true)
            .analyze()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_deferred_analysis_leaves_the_embedding_to_embed_pending() {
        let (base_url, texts) = fake_embedding_server().await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        project(&root, 6, false);
        let db = dir.path().join("db");

        let result = deferred(&root, &db, &base_url).await;
        assert_eq!(
            texts.load(Ordering::SeqCst),
            0,
            "no model call in the analysis"
        );
        assert!(result.symbols_total >= 6);
        assert_eq!(result.symbols_embedded, 0);
        assert_eq!(result.embedding_failures, 0, "pending is no failure");
        assert_eq!(result.embeddings_pending, result.symbols_total);

        let store = Store::open(&db, "pending-test").await.unwrap();
        let stats = EmbeddingStats::load(&store).await.unwrap().unwrap();
        assert_eq!((stats.symbols_embedded, stats.embedding_failures), (0, 0));
        assert!(
            store
                .get_index_meta(IndexEmbeddingMeta::META_KEY)
                .await
                .unwrap()
                .is_some(),
            "the embedder is recorded for the pending run"
        );

        let seen = std::sync::Mutex::new(Vec::new());
        let progress =
            |p: EmbeddingProgress| seen.lock().unwrap().push((p.done, p.total, p.time_left));
        let outcome = embed_pending(&store, EmbedOptions::default(), Some(&progress), &|| false)
            .await
            .unwrap();
        assert_eq!(outcome.pending, result.symbols_total);
        assert_eq!(outcome.embedded, result.symbols_total);
        assert!(!outcome.stopped);
        assert_eq!(texts.load(Ordering::SeqCst), result.symbols_total);
        let (left, _) = pending_symbols(&store).await.unwrap();
        assert!(left.is_empty());
        let stats = EmbeddingStats::load(&store).await.unwrap().unwrap();
        assert!(!stats.is_partial(), "{stats:?}");
        let seen = seen.into_inner().unwrap();
        assert_eq!(seen.first(), Some(&(0, result.symbols_total, None)));
        assert_eq!(
            seen.last(),
            Some(&(result.symbols_total, result.symbols_total, None))
        );
    }

    /// The longest texts come first: by their number, the first ten of a
    /// hundred symbols would announce nine times as long for the rest.
    #[test]
    fn the_time_left_goes_by_the_text_and_not_by_the_number_of_symbols() {
        let lengths = std::iter::repeat_n(9_000, 10).chain(std::iter::repeat_n(100, 90));
        let workload = Workload::of(lengths);
        let left = |done, seconds| workload.time_left(done, Duration::from_secs(seconds));
        assert_eq!(left(0, 5), None, "no pace yet");
        assert_eq!(left(5, 50), Some(Duration::from_secs(60)));
        assert_eq!(left(10, 100), Some(Duration::from_secs(10)));
        assert_eq!(left(100, 110), None, "nothing is left");
    }

    #[tokio::test]
    async fn an_interrupted_run_resumes_where_it_stopped() {
        let (base_url, texts) = fake_embedding_server().await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let n = PENDING_SLICE_SYMBOLS + 40;
        project(&root, n, false);
        let db = dir.path().join("db");
        let result = deferred(&root, &db, &base_url).await;
        let store = Store::open(&db, "pending-test").await.unwrap();

        // Stopped after the first slice, as a server shutting down would be.
        let done = AtomicUsize::new(0);
        let progress = |p: EmbeddingProgress| done.store(p.done, Ordering::SeqCst);
        let stop = || done.load(Ordering::SeqCst) >= PENDING_SLICE_SYMBOLS;
        let first = embed_pending(&store, EmbedOptions::default(), Some(&progress), &stop)
            .await
            .unwrap();
        assert!(first.stopped);
        assert_eq!(first.embedded, PENDING_SLICE_SYMBOLS);
        let stats = EmbeddingStats::load(&store).await.unwrap().unwrap();
        assert_eq!(stats.symbols_embedded, PENDING_SLICE_SYMBOLS);
        // Staged, not yet on the symbols' rows: the graph tables are as the
        // analysis left them.
        let (left, _) = pending_symbols(&store).await.unwrap();
        assert_eq!(left.len(), result.symbols_total);
        let staged = store.get_chunk_vectors().await.unwrap();
        assert_eq!(
            staged.iter().filter(|c| c.chunk_index == 0).count(),
            PENDING_SLICE_SYMBOLS
        );

        let second = embed_pending(&store, EmbedOptions::default(), None, &|| false)
            .await
            .unwrap();
        assert_eq!(second.pending, result.symbols_total - PENDING_SLICE_SYMBOLS);
        assert_eq!(second.embedded, second.pending);
        assert_eq!(
            texts.load(Ordering::SeqCst),
            result.symbols_total,
            "nothing is embedded twice"
        );
        assert!(!EmbeddingStats::load(&store)
            .await
            .unwrap()
            .unwrap()
            .is_partial());
    }

    /// An index of a file with `functions`, to embed with the server at
    /// `base_url`.
    async fn index_of(functions: &str, dir: &Path, base_url: &str) -> Store {
        let root = dir.join("project");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.ts"), functions).unwrap();
        deferred(&root, &dir.join("db"), base_url).await;
        Store::open(&dir.join("db"), "pending-test").await.unwrap()
    }

    fn short_functions(n: usize) -> String {
        (0..n)
            .map(|i| format!("export function f{i}(): number {{\n    return {i};\n}}\n"))
            .collect()
    }

    /// #243: one symbol longer than what the server's model reads made the
    /// server refuse the request, and no symbol got a vector.
    #[tokio::test]
    async fn a_text_too_long_for_the_server_is_cut_and_the_others_are_not() {
        const LONGEST: usize = 1_000;
        let taken = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = taken.clone();
        let (base_url, texts) = embedding_server_with(move |texts| {
            if texts.len() > 4 {
                return Some(422);
            }
            if texts.iter().any(|text| text.len() > LONGEST) {
                return Some(400);
            }
            seen.lock().unwrap().extend(texts.iter().map(|t| t.len()));
            None
        })
        .await;
        let lines = |n: usize| "    console.log(\"line\");\n".repeat(n);
        let functions = format!(
            "{}export function long() {{\n{}}}\nexport function longer() {{\n{}}}\n",
            short_functions(20),
            lines(60),
            lines(600),
        );
        let dir = tempfile::tempdir().unwrap();
        let store = index_of(&functions, dir.path(), &base_url).await;

        let outcome = embed_pending(&store, EmbedOptions::default(), None, &|| false)
            .await
            .unwrap();
        assert_eq!((outcome.embedded, outcome.refused), (outcome.pending, 0));
        assert_eq!((outcome.cut, &outcome.refusal), (2, &None));
        assert!(outcome.pending >= 22, "{outcome:?}");
        assert_eq!(texts.load(Ordering::SeqCst), outcome.pending);
        let (left, _) = pending_symbols(&store).await.unwrap();
        assert!(left.is_empty());
        // As much of the long ones as a half, a quarter, ... leaves.
        let taken = taken.lock().unwrap();
        let longest = taken.iter().filter(|&&len| len > LONGEST / 2).count();
        assert_eq!(longest, 2, "{taken:?}");
    }

    /// A text that the server takes at no length leaves its symbol without a
    /// vector, and the run says why. The others are embedded.
    #[tokio::test]
    async fn a_text_the_server_does_not_take_costs_only_its_symbol() {
        let (base_url, _) = embedding_server_with(|texts| {
            let is_refused = texts.iter().any(|text| text.contains("unspeakable"));
            is_refused.then_some(500)
        })
        .await;
        let functions = format!(
            "{}export function unspeakable(): number {{\n    return 1;\n}}\n",
            short_functions(20)
        );
        let dir = tempfile::tempdir().unwrap();
        let store = index_of(&functions, dir.path(), &base_url).await;

        let outcome = embed_pending(&store, EmbedOptions::default(), None, &|| false)
            .await
            .unwrap();
        assert_eq!(outcome.refused, 1);
        assert_eq!(outcome.embedded, outcome.pending - 1);
        let refusal = outcome.refusal.unwrap();
        assert!(refusal.contains("500"), "{refusal}");
        let (left, _) = pending_symbols(&store).await.unwrap();
        let left: Vec<&str> = left.iter().map(|symbol| symbol.name.as_str()).collect();
        assert_eq!(left, ["unspeakable"]);
        let stats = EmbeddingStats::load(&store).await.unwrap().unwrap();
        assert_eq!(stats.embedding_failures, 1);
        assert_eq!(stats.symbols_embedded, outcome.embedded);
    }

    /// A server that takes no text at all — the wrong model, no key — ends
    /// the run after a few requests, with its answer.
    #[tokio::test]
    async fn a_server_that_takes_nothing_ends_the_run() {
        for (status, most) in [(401, 1), (400, 40), (500, 40)] {
            let requests = Arc::new(AtomicUsize::new(0));
            let counter = requests.clone();
            let (base_url, _) = embedding_server_with(move |_| {
                counter.fetch_add(1, Ordering::SeqCst);
                Some(status)
            })
            .await;
            let dir = tempfile::tempdir().unwrap();
            let store = index_of(&short_functions(200), dir.path(), &base_url).await;
            let error = embed_pending(&store, EmbedOptions::default(), None, &|| false)
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains(&status.to_string()), "{error}");
            let requests = requests.load(Ordering::SeqCst);
            assert!(requests <= most, "{requests} requests answered {status}");
            let stats = EmbeddingStats::load(&store).await.unwrap().unwrap();
            assert_eq!(stats.embedding_failures, stats.symbols_total);
        }
    }

    /// `n` functions of about 2,000 to 5,000 bytes, each of another length.
    fn long_functions(n: usize) -> String {
        (0..n)
            .map(|i| {
                let body = "    work();\n".repeat(200 + 10 * i);
                format!("export function long{i}() {{\n{body}}}\n")
            })
            .collect()
    }

    /// #272: a server that answered 500 for a moment had its texts cut, and
    /// nobody heard that the vectors stand for a fraction of their symbols.
    #[tokio::test]
    async fn a_server_error_that_passes_cuts_no_text() {
        // The fifth request has the longest text alone. The error passes while
        // the run waits, or right after it, when half of the text is sent.
        for failing in [6, 8] {
            let requests = AtomicUsize::new(0);
            let taken = Arc::new(std::sync::Mutex::new(Vec::new()));
            let seen = taken.clone();
            let (base_url, _) = embedding_server_with(move |texts| {
                if requests.fetch_add(1, Ordering::SeqCst) < failing {
                    return Some(500);
                }
                seen.lock().unwrap().extend(texts.iter().map(|t| t.len()));
                None
            })
            .await;
            let functions = short_functions(20) + &long_functions(1);
            let dir = tempfile::tempdir().unwrap();
            let store = index_of(&functions, dir.path(), &base_url).await;

            let outcome = embed_pending(&store, EmbedOptions::default(), None, &|| false)
                .await
                .unwrap();
            assert_eq!(outcome.embedded, outcome.pending);
            assert_eq!((outcome.cut, outcome.refused), (0, 0), "{failing}");
            let taken = taken.lock().unwrap();
            let halves = taken.iter().filter(|&&len| len > 1_000 && len < 2_000);
            assert_eq!(halves.count(), usize::from(failing == 8), "{taken:?}");
            assert!(taken.iter().max() > Some(&2_000), "{taken:?}");
        }
    }

    /// #272: a server that means "too long" by 500 gets the whole text again
    /// only until the run knows it: a thousand long texts cost one wait.
    #[tokio::test]
    async fn only_the_first_text_that_is_too_long_is_waited_for() {
        let alone = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = alone.clone();
        let (base_url, _) = embedding_server_with(move |texts| {
            if let [text] = texts {
                seen.lock().unwrap().push(text.len());
            }
            texts.iter().any(|text| text.len() > 1_000).then_some(500)
        })
        .await;
        let dir = tempfile::tempdir().unwrap();
        let store = index_of(&long_functions(30), dir.path(), &base_url).await;

        let outcome = embed_pending(&store, EmbedOptions::default(), None, &|| false)
            .await
            .unwrap();
        assert_eq!(outcome.embedded, outcome.pending);
        assert_eq!((outcome.cut, outcome.refused), (30, 0));
        let mut whole: Vec<usize> = alone.lock().unwrap().clone();
        let longest = whole.iter().copied().max().unwrap();
        // Once, after each of the three pauses, and when it was taken cut.
        assert_eq!(whole.iter().filter(|&&len| len == longest).count(), 5);
        whole.retain(|&len| len > longest / 2 && len < longest);
        let sent = whole.len();
        whole.sort_unstable();
        whole.dedup();
        assert_eq!(sent, whole.len(), "another text was sent whole twice");
    }

    /// #272: one vector with a `null` in it ended every run at the same place.
    #[tokio::test]
    async fn a_vector_without_finite_numbers_costs_only_its_symbol() {
        let numbers = ["null", "NaN", "-Infinity", "1e39"];
        let base_url = server_answering(move |texts| {
            let vectors: Vec<String> = texts
                .iter()
                .enumerate()
                .map(|(i, text)| {
                    let mut vector: Vec<String> =
                        fake_vector(text).iter().map(f32::to_string).collect();
                    for (n, number) in numbers.iter().enumerate() {
                        if text.contains(&format!("numberless{n}")) {
                            vector[n] = number.to_string();
                        }
                    }
                    format!(r#"{{"index":{i},"embedding":[{}]}}"#, vector.join(","))
                })
                .collect();
            (200, format!(r#"{{"data":[{}]}}"#, vectors.join(",")))
        })
        .await;
        let numberless: String = (0..numbers.len())
            .map(|n| format!("export function numberless{n}(): number {{\n    return 1;\n}}\n"))
            .collect();
        let functions = short_functions(20) + &numberless;
        let dir = tempfile::tempdir().unwrap();
        let store = index_of(&functions, dir.path(), &base_url).await;

        let outcome = embed_pending(&store, EmbedOptions::default(), None, &|| false)
            .await
            .unwrap();
        assert_eq!((outcome.refused, outcome.cut), (numbers.len(), 0));
        assert_eq!(outcome.embedded, outcome.pending - numbers.len());
        let refusal = outcome.refusal.unwrap();
        assert!(refusal.contains("null, NaN or infinite"), "{refusal}");
        let (left, _) = pending_symbols(&store).await.unwrap();
        let mut left: Vec<&str> = left.iter().map(|symbol| symbol.name.as_str()).collect();
        left.sort_unstable();
        let expected = ["numberless0", "numberless1", "numberless2", "numberless3"];
        assert_eq!(left, expected);
        let stats = EmbeddingStats::load(&store).await.unwrap().unwrap();
        assert_eq!(stats.embedding_failures, numbers.len());
    }

    /// #272: a write that failed after the first thousand symbols left the
    /// others "for later", without a word and without a failure.
    #[tokio::test]
    async fn a_write_that_fails_makes_failures_of_the_symbols_without_a_vector() {
        let dir = tempfile::tempdir().unwrap();
        let chunks = dir.path().join("db/chunks.lance");
        let texts = AtomicUsize::new(0);
        let (base_url, _) = embedding_server_with(move |sent| {
            // The first vectors are written: the next write finds no table.
            if texts.fetch_add(sent.len(), Ordering::SeqCst) == PERSIST_SYMBOLS {
                std::fs::rename(&chunks, chunks.with_extension("gone")).unwrap();
                std::fs::write(&chunks, "not a table").unwrap();
            }
            None
        })
        .await;
        let functions = short_functions(PERSIST_SYMBOLS + 100);
        let store = index_of(&functions, dir.path(), &base_url).await;

        embed_pending(&store, EmbedOptions::default(), None, &|| false)
            .await
            .unwrap_err();
        let stats = EmbeddingStats::load(&store).await.unwrap().unwrap();
        assert_eq!(stats.symbols_embedded, PERSIST_SYMBOLS);
        assert_eq!(
            stats.embedding_failures,
            stats.symbols_total - PERSIST_SYMBOLS
        );
    }

    /// #272: whoever stops a run — the end of the process, an analysis that
    /// needs the index — does not wait for a server that does not answer.
    #[tokio::test]
    async fn a_stopped_run_leaves_a_silent_server_alone() {
        let (base_url, connections) = silent_server().await;
        let dir = tempfile::tempdir().unwrap();
        let store = index_of(&short_functions(20), dir.path(), &base_url).await;
        let stop = || connections.load(Ordering::SeqCst) > 0;
        let run = embed_pending(&store, EmbedOptions::default(), None, &stop);
        let outcome = tokio::time::timeout(Duration::from_secs(20), run)
            .await
            .expect("the run waits for the server")
            .unwrap();
        assert!(outcome.stopped);
        let stats = EmbeddingStats::load(&store).await.unwrap().unwrap();
        assert_eq!((stats.symbols_embedded, stats.embedding_failures), (0, 0));
    }

    /// #272: the message said that the answer could not be parsed, or that the
    /// request failed, and neither what the server wrote nor why.
    #[tokio::test]
    async fn an_error_shows_the_answer_of_the_server_and_its_cause() {
        let run = |base_url: String| async move {
            let dir = tempfile::tempdir().unwrap();
            let store = index_of(&short_functions(20), dir.path(), &base_url).await;
            let outcome = embed_pending(&store, EmbedOptions::default(), None, &|| false).await;
            format!("{:#}", outcome.unwrap_err())
        };
        let answer = format!(
            "model 'fake' is\n\tnot loaded\u{1b}[2J {}",
            "x".repeat(5_000)
        );
        for status in [200, 503] {
            let answer = answer.clone();
            let error = run(server_answering(move |_| (status, answer.clone())).await).await;
            assert!(error.contains(&status.to_string()), "{error}");
            assert!(
                error.contains("model 'fake' is not loaded [2J xx"),
                "{error}"
            );
            assert!(!error.contains(char::is_control), "{error:?}");
            assert!(error.len() < 400, "{error}");
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let nobody = format!("http://{}/v1", listener.local_addr().unwrap());
        drop(listener);
        let error = run(nobody.clone()).await;
        assert!(error.contains(&nobody), "{error}");
        assert!(error.contains("refused"), "{error}");
    }

    /// Symbols of about one length are embedded together: a model batch is
    /// padded to its longest text.
    #[tokio::test]
    async fn symbols_are_embedded_in_order_of_their_length() {
        let lengths = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = lengths.clone();
        let (base_url, _) = embedding_server_with(move |texts| {
            seen.lock().unwrap().extend(texts.iter().map(|t| t.len()));
            None
        })
        .await;
        let functions: String = (0..PENDING_SLICE_SYMBOLS + 40)
            .map(|i| {
                let body = "    work();\n".repeat(1 + 7 * i % 50);
                format!("export function f{i}() {{\n{body}}}\n")
            })
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let store = index_of(&functions, dir.path(), &base_url).await;
        embed_pending(&store, EmbedOptions::default(), None, &|| false)
            .await
            .unwrap();
        let lengths = lengths.lock().unwrap();
        let (first, second) = lengths.split_at(PENDING_SLICE_SYMBOLS);
        assert!(first.iter().min() >= second.iter().max(), "{lengths:?}");
    }

    #[tokio::test]
    async fn a_deferred_reanalysis_keeps_the_vectors_of_unchanged_symbols() {
        let (base_url, texts) = fake_embedding_server().await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        project(&root, 6, false);
        let first_db = dir.path().join("first");
        deferred(&root, &first_db, &base_url).await;
        let first = Store::open(&first_db, "pending-test").await.unwrap();
        embed_pending(&first, EmbedOptions::default(), None, &|| false)
            .await
            .unwrap();
        let embedded_once = texts.load(Ordering::SeqCst);

        project(&root, 6, true);
        let previous =
            PreviousVectors::load(&first, myceliums_storage::schema::VECTOR_GEOMETRY_VERSION)
                .await
                .unwrap();
        let second_db = dir.path().join("second");
        let store = Store::open(&second_db, "pending-test").await.unwrap();
        let result = Analyzer::with_config(store, root.clone(), config(&base_url))
            .with_previous_vectors(previous)
            .defer_embeddings(true)
            .analyze()
            .await
            .unwrap();
        assert_eq!(result.embeddings_pending, 1, "only the added function");
        assert_eq!(result.embeddings_reused, result.symbols_total - 1);

        let store = Store::open(&second_db, "pending-test").await.unwrap();
        let outcome = embed_pending(&store, EmbedOptions::default(), None, &|| false)
            .await
            .unwrap();
        assert_eq!(outcome.embedded, 1);
        assert_eq!(texts.load(Ordering::SeqCst), embedded_once + 1);
    }

    /// While vectors are staged, no table the graph is read from changes:
    /// the index's graph generation stays, cached graphs and running reads
    /// survive the background embedding, and vector search already finds the
    /// staged symbols — and never one without a vector. Moving the vectors in
    /// at the end is one new generation.
    #[tokio::test]
    async fn staging_keeps_the_graph_generation_and_search_finds_the_staged_symbols() {
        use crate::service::IndexFingerprint;
        let (base_url, _) = fake_embedding_server().await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let n = PENDING_SLICE_SYMBOLS + 40;
        project(&root, n, false);
        let db = dir.path().join("db");
        let result = deferred(&root, &db, &base_url).await;
        let store = Store::open(&db, "pending-test").await.unwrap();
        let before = IndexFingerprint::read(&db);

        let done = AtomicUsize::new(0);
        let progress = |p: EmbeddingProgress| done.store(p.done, Ordering::SeqCst);
        let stop = || done.load(Ordering::SeqCst) >= PENDING_SLICE_SYMBOLS;
        embed_pending(&store, EmbedOptions::default(), Some(&progress), &stop)
            .await
            .unwrap();
        assert_eq!(
            IndexFingerprint::read(&db),
            before,
            "staging and the accounting are no new graph generation"
        );
        let staged: std::collections::HashSet<String> = store
            .get_chunk_vectors()
            .await
            .unwrap()
            .into_iter()
            .filter(|c| c.chunk_index == 0)
            .map(|c| c.symbol_uid)
            .collect();
        let query = fake_vector("export function f3(): number {");
        let mut query = query;
        crate::embeddings::l2_normalize(&mut query);
        let hits = store.vector_search(&query, 50).await.unwrap();
        assert_eq!(hits.len(), 50, "staged symbols are found");
        assert!(
            hits.iter().all(|(s, _)| staged.contains(&s.uid)),
            "only symbols with a vector are found"
        );

        embed_pending(&store, EmbedOptions::default(), None, &|| false)
            .await
            .unwrap();
        assert_ne!(
            IndexFingerprint::read(&db),
            before,
            "moving the vectors in is"
        );
        assert!(store
            .get_chunk_vectors()
            .await
            .unwrap()
            .iter()
            .all(|c| c.chunk_index > 0));
        let (left, _) = pending_symbols(&store).await.unwrap();
        assert!(left.is_empty());
        let hits = store.vector_search(&query, 10).await.unwrap();
        assert_eq!(hits.len(), 10);
        assert!(result.symbols_total > 50);
    }

    #[tokio::test]
    async fn an_index_without_an_embedder_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), "pending-test").await.unwrap();
        let err = embed_pending(&store, EmbedOptions::default(), None, &|| false)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("no embedding model"), "{err}");
    }
}
