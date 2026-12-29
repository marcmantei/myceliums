//! Per-project configuration via `.myceliums.toml`.
//!
//! A [`ProjectConfig`] controls which files are analyzed, how large they may
//! be, and tuning parameters for community detection and process tracing.

use crate::error::Result;
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The canonical config file name placed in project roots.
pub const CONFIG_FILENAME: &str = ".myceliums.toml";

/// Top-level project configuration, read from `.myceliums.toml`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ProjectConfig {
    /// The `[project]` section.
    #[serde(default)]
    pub project: ProjectSection,
    /// The `[analysis]` section.
    #[serde(default)]
    pub analysis: AnalysisSection,
    /// The `[process]` section.
    #[serde(default)]
    pub process: ProcessSection,
    /// The `[community]` section.
    #[serde(default)]
    pub community: CommunitySection,
    /// The `[embedding]` section.
    #[serde(default)]
    pub embedding: EmbeddingSection,
}

/// Embedding provider configuration.
///
/// The chosen model determines the vectors stored in the index, so this
/// section is part of the project config (committed, shared by the team)
/// rather than per-user state. Changing it takes effect on the next
/// analysis run, which re-embeds all symbols.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EmbeddingSection {
    /// Embedding provider: `"local"` (bundled ONNX models via fastembed) or
    /// `"openai-compatible"` (any server speaking the OpenAI embeddings API,
    /// e.g. Ollama, LM Studio, TEI, vLLM, or a cloud provider).
    #[serde(default = "EmbeddingSection::default_provider")]
    pub provider: String,
    /// Model identifier. For `local`, one of the curated registry ids
    /// (see `myc doctor` for the list). For `openai-compatible`, the model
    /// name passed to the API.
    #[serde(default = "EmbeddingSection::default_model")]
    pub model: String,
    /// Cross-encoder reranker id used when `rerank` is requested at search
    /// time. One of the curated reranker registry ids.
    #[serde(default = "EmbeddingSection::default_reranker")]
    pub reranker: String,
    /// Base URL of the embeddings API. Required for `openai-compatible`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Vector dimension. Required for `openai-compatible` (cannot be derived);
    /// ignored for `local` (derived from the registry).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dim: Option<usize>,
    /// Name of the environment variable holding the API key for
    /// `openai-compatible`. The key itself never goes into this file.
    #[serde(default = "EmbeddingSection::default_api_key_env")]
    pub api_key_env: String,
    /// Prefix prepended to search queries (e.g. `"query: "` for E5-style
    /// models). For `local` models this is ignored — the registry value wins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_prefix: Option<String>,
    /// Prefix prepended to indexed documents (e.g. `"passage: "`).
    /// For `local` models this is ignored — the registry value wins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passage_prefix: Option<String>,
    /// Split long symbols into overlapping, window-sized chunks, each with
    /// its own vector, so the end of a long function is searchable too
    /// (#157). Unset: the shipped default. Local models only — a remote
    /// model's tokenizer is not available to count chunk boundaries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunking: Option<bool>,
}

impl Default for EmbeddingSection {
    fn default() -> Self {
        Self {
            provider: Self::default_provider(),
            model: Self::default_model(),
            reranker: Self::default_reranker(),
            base_url: None,
            dim: None,
            api_key_env: Self::default_api_key_env(),
            query_prefix: None,
            passage_prefix: None,
            chunking: None,
        }
    }
}

impl EmbeddingSection {
    fn default_provider() -> String {
        "local".to_string()
    }

    fn default_model() -> String {
        // `embeddings::DEFAULT_LOCAL_EMBEDDING_MODEL`, which a build without
        // the `embeddings` feature does not have (#157).
        "jina-embeddings-v2-base-code".to_string()
    }

    fn default_reranker() -> String {
        "bge-reranker-v2-m3".to_string()
    }

    fn default_api_key_env() -> String {
        "MYCELIUMS_EMBEDDING_API_KEY".to_string()
    }
}

/// The `[project]` section of `.myceliums.toml`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ProjectSection {
    /// Human-readable project name (defaults to directory name).
    #[serde(default)]
    pub name: String,
    /// Languages to analyze. Empty means auto-detect all supported languages.
    #[serde(default)]
    pub languages: Vec<String>,
}

/// The `[analysis]` section of `.myceliums.toml`: which files are analyzed and how.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AnalysisSection {
    /// Glob patterns for files/directories to include (empty = include all).
    #[serde(default)]
    pub include: Vec<String>,
    /// Glob patterns for files/directories to exclude.
    #[serde(default = "AnalysisSection::default_exclude")]
    pub exclude: Vec<String>,
    /// Maximum file size in KB to analyze (0 = no limit).
    #[serde(default = "AnalysisSection::default_max_file_size_kb")]
    pub max_file_size_kb: u64,
    /// Cap on the per-file tree-sitter parse budget in seconds (0 = no
    /// timeout). The budget itself grows with the file's size up to this cap;
    /// see [`crate::parser::parse_budget`].
    #[serde(default = "AnalysisSection::default_parse_timeout_secs")]
    pub parse_timeout_secs: u64,
    /// Maximum line length in bytes (0 = no limit).
    #[serde(default = "AnalysisSection::default_max_line_length_bytes")]
    pub max_line_length_bytes: usize,
    /// File name patterns to skip (e.g., "min.js", "bundle.js").
    #[serde(default = "AnalysisSection::default_skip_patterns")]
    pub skip_patterns: Vec<String>,
    /// Deprecated and ignored. The index is written in as few portions as
    /// possible: small ones saved no memory and took most of the time of an
    /// analysis (#184). Still accepted so existing `.myceliums.toml` files
    /// parse, and never written by `myc init`. [`ProjectConfig::load`] logs a
    /// deprecation warning for any value but the one `myc init` used to write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_size: Option<usize>,
    /// Deprecated and ignored like `batch_size`; it never had an effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_buffer_size: Option<usize>,
    /// Use DSL-driven parsing for supported languages (Python, Go).
    /// When false (default), uses hand-coded extractors.
    #[serde(default)]
    pub use_dsl: bool,
    /// SCIP indexes of the project, as paths relative to it: files in which an
    /// indexer built on a compiler (scip-typescript, scip-go, rust-analyzer, …)
    /// wrote down what every name refers to. They decide the calls in the files
    /// they cover ([`crate::scip`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scip: Vec<String>,
    /// Build an index that is behind again before an answer is given from it
    /// (#184).
    #[serde(default = "AnalysisSection::default_auto_refresh")]
    pub auto_refresh: bool,
    /// Deprecated and ignored. Vector search is exact at every size and no ANN
    /// index is built (issue #117); the field was never read before that
    /// either. Still accepted so existing `.myceliums.toml` files parse —
    /// [`ProjectConfig::load`] logs a deprecation warning when it is set — and
    /// never written by `myc init`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ann_threshold: Option<usize>,
    /// Most texts embedded in one batch (default 256). An upper bound: the
    /// token budget (`embedding_batch_tokens`) usually binds first.
    #[serde(default = "AnalysisSection::default_embedding_batch_size")]
    pub embedding_batch_size: usize,
    /// Most tokens in one embedding batch, counted as texts × padded length
    /// (`0`: the default, 16384 — 32 full 512-token windows). The memory
    /// knob: activations grow with it. Texts are sorted by length before
    /// batching, so short symbols share large batches (#157).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub embedding_batch_tokens: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// The `[process]` section of `.myceliums.toml`: process tracing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ProcessSection {
    /// Named entry points for process tracing.
    #[serde(default)]
    pub entry_points: Vec<String>,
}

/// The `[community]` section of `.myceliums.toml`: community detection.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CommunitySection {
    /// Run community detection during analysis (`false` = skip it, as
    /// `myc analyze --skip-communities` does).
    #[serde(default = "CommunitySection::default_enabled")]
    pub enabled: bool,
    /// Minimum number of symbols for a community to be reported.
    #[serde(default = "CommunitySection::default_min_community_size")]
    pub min_community_size: usize,
    /// Leiden modularity resolution (higher = more, smaller communities).
    #[serde(default = "CommunitySection::default_resolution")]
    pub resolution: f64,
    /// Wall-clock budget of community detection in seconds (0 = no limit).
    /// When it runs out the best partition so far is kept and the index
    /// records the communities as partial.
    #[serde(default = "CommunitySection::default_time_budget_secs")]
    pub time_budget_secs: u64,
    /// Most Leiden iterations before the partition is kept as partial
    /// (`0` counts as 1: one iteration always runs).
    #[serde(default = "CommunitySection::default_max_iterations")]
    pub max_iterations: usize,
}

// ── Defaults ──────────────────────────────────────────────────────────

impl Default for AnalysisSection {
    fn default() -> Self {
        Self {
            include: Vec::new(),
            exclude: Self::default_exclude(),
            max_file_size_kb: Self::default_max_file_size_kb(),
            parse_timeout_secs: Self::default_parse_timeout_secs(),
            max_line_length_bytes: Self::default_max_line_length_bytes(),
            skip_patterns: Self::default_skip_patterns(),
            batch_size: None,
            channel_buffer_size: None,
            use_dsl: false,
            scip: Vec::new(),
            auto_refresh: true,
            ann_threshold: None,
            embedding_batch_size: Self::default_embedding_batch_size(),
            embedding_batch_tokens: 0,
        }
    }
}

impl AnalysisSection {
    fn default_auto_refresh() -> bool {
        true
    }

    fn default_exclude() -> Vec<String> {
        vec![
            "node_modules/**".into(),
            ".git/**".into(),
            "target/**".into(),
            "dist/**".into(),
            "build/**".into(),
            "__pycache__/**".into(),
            ".venv/**".into(),
            "venv/**".into(),
        ]
    }

    fn default_max_file_size_kb() -> u64 {
        crate::index_scope::DEFAULT_MAX_FILE_SIZE_BYTES / 1024
    }

    fn default_parse_timeout_secs() -> u64 {
        30
    }

    fn default_max_line_length_bytes() -> usize {
        5120
    }

    fn default_skip_patterns() -> Vec<String> {
        vec![
            "min.js".into(),
            "min.css".into(),
            "bundle.js".into(),
            "map".into(),
        ]
    }

    fn default_embedding_batch_size() -> usize {
        256
    }
}

impl Default for CommunitySection {
    fn default() -> Self {
        Self {
            enabled: Self::default_enabled(),
            min_community_size: Self::default_min_community_size(),
            resolution: Self::default_resolution(),
            time_budget_secs: Self::default_time_budget_secs(),
            max_iterations: Self::default_max_iterations(),
        }
    }
}

impl CommunitySection {
    fn default_enabled() -> bool {
        true
    }

    fn default_time_budget_secs() -> u64 {
        crate::community::DEFAULT_TIME_BUDGET.as_secs()
    }

    fn default_max_iterations() -> usize {
        crate::community::DEFAULT_MAX_ITERATIONS
    }

    fn default_min_community_size() -> usize {
        3
    }

    fn default_resolution() -> f64 {
        1.0
    }
}

// ── I/O ───────────────────────────────────────────────────────────────

impl ProjectConfig {
    /// The configuration of the project at `root`; `None` without a
    /// `.myceliums.toml`.
    pub fn of_project(root: &Path) -> Result<Option<Self>> {
        let path = root.join(CONFIG_FILENAME);
        path.exists().then(|| Self::load(&path)).transpose()
    }

    /// Load a `ProjectConfig` from a `.myceliums.toml` file.
    pub fn load(path: &Path) -> Result<Self> {
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read config file: {}", path.display()))?;
        let config: ProjectConfig =
            toml::from_str(&content).with_context(|| "Failed to parse .myceliums.toml")?;
        for warning in deprecation_warnings(path, &config.analysis) {
            tracing::warn!("{warning}");
        }
        Ok(config)
    }

    /// Write the config to the given file path as TOML.
    pub fn save(&self, path: &Path) -> Result<()> {
        let content = toml::to_string_pretty(self).with_context(|| "Failed to serialize config")?;
        std::fs::write(path, content)
            .with_context(|| format!("Failed to write config file: {}", path.display()))?;
        Ok(())
    }
}

/// Adds the globs `patterns` to `[analysis] exclude` in the `.myceliums.toml`
/// of the project at `root`, and returns those that were not there yet. The
/// rest of the file stays as it is, comments included. Without a file, one is
/// created that holds nothing else.
pub fn add_excludes(root: &Path, patterns: &[String]) -> Result<Vec<String>> {
    let path = root.join(CONFIG_FILENAME);
    let content = match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("Failed to read config file: {}", path.display()))?
        }
    };
    let mut document: toml_edit::DocumentMut = content
        .parse()
        .with_context(|| format!("Failed to parse {}", path.display()))?;
    let exclude = document
        .entry("analysis")
        .or_insert_with(toml_edit::table)
        .as_table_like_mut()
        .with_context(|| "`analysis` is not a table")?
        .entry("exclude")
        .or_insert_with(|| toml_edit::value(toml_edit::Array::new()))
        .as_array_mut()
        .with_context(|| "`[analysis] exclude` is not a list")?;

    let known: Vec<String> = exclude
        .iter()
        .filter_map(|pattern| pattern.as_str().map(str::to_string))
        .collect();
    let added: Vec<String> = patterns
        .iter()
        .filter(|pattern| !known.contains(pattern))
        .cloned()
        .collect();
    if added.is_empty() {
        return Ok(added);
    }
    append(exclude, &added);
    std::fs::write(&path, document.to_string())
        .with_context(|| format!("Failed to write config file: {}", path.display()))?;
    Ok(added)
}

/// Appends `patterns` to `list`: one per line, unless the file has the list in
/// one line. Comments stay behind the pattern they are written behind.
fn append(list: &mut toml_edit::Array, patterns: &[String]) {
    let text = |raw: Option<&toml_edit::RawString>| {
        raw.and_then(|raw| raw.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let in_one_line = !list.is_empty()
        && !text(Some(list.trailing())).contains('\n')
        && list.iter().all(|value| {
            !text(value.decor().prefix()).contains('\n')
                && !text(value.decor().suffix()).contains('\n')
        });
    // What is written between the last pattern and the closing bracket.
    let mut rest = String::new();
    if let Some(last) = list.len().checked_sub(1).and_then(|i| list.get_mut(i)) {
        rest = text(last.decor().suffix());
        last.decor_mut().set_suffix("");
    }
    rest += &text(Some(list.trailing()));

    for (i, pattern) in patterns.iter().enumerate() {
        let mut value = toml_edit::Value::from(pattern.as_str());
        value.decor_mut().set_prefix(match (in_one_line, i) {
            (true, _) => " ".to_string(),
            (false, 0) => format!("{}\n    ", rest.trim_end()),
            (false, _) => "\n    ".to_string(),
        });
        list.push_formatted(value);
    }
    if in_one_line {
        list.set_trailing(rest);
    } else {
        list.set_trailing_comma(true);
        list.set_trailing("\n");
    }
}

/// The warnings [`ProjectConfig::load`] logs for settings that do nothing any
/// more. `myc init` used to write `batch_size = 500` and
/// `channel_buffer_size = 8`: nobody chose those, so they get no warning.
fn deprecation_warnings(path: &Path, analysis: &AnalysisSection) -> Vec<String> {
    let in_portions = "an analysis writes its index in as few portions as possible, \
                       which needs no more memory";
    [
        (
            "ann_threshold",
            analysis.ann_threshold,
            "vector search is exact at every repository size and no ANN index is built",
        ),
        (
            "batch_size",
            analysis.batch_size.filter(|&n| n != 500),
            in_portions,
        ),
        (
            "channel_buffer_size",
            analysis.channel_buffer_size.filter(|&n| n != 8),
            in_portions,
        ),
    ]
    .into_iter()
    .filter_map(|(setting, value, reason)| {
        let value = value?;
        Some(format!(
            "{}: `analysis.{setting} = {value}` is deprecated and ignored — {reason}. \
             Remove the line.",
            path.display()
        ))
    })
    .collect()
}

// ── Tests ─────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config() {
        let cfg = ProjectConfig::default();
        assert_eq!(cfg.analysis.max_file_size_kb, 1024);
        assert_eq!(cfg.community.min_community_size, 3);
        assert!(!cfg.analysis.exclude.is_empty());
        assert_eq!(cfg.analysis.ann_threshold, None);
    }

    /// Issue #117: `ann_threshold` is deprecated. An old config that sets it
    /// still loads (with a warning naming the file), and `myc init`'s
    /// template — the serialized default — no longer contains it.
    #[test]
    fn deprecated_ann_threshold_still_parses_and_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_FILENAME);
        std::fs::write(&path, "[analysis]\nann_threshold = 10000\n").unwrap();
        let cfg = ProjectConfig::load(&path).unwrap();
        assert_eq!(cfg.analysis.ann_threshold, Some(10_000));
        let warnings = deprecation_warnings(&path, &cfg.analysis);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("deprecated") && warnings[0].contains(".myceliums.toml"));

        let template = toml::to_string_pretty(&ProjectConfig::default()).unwrap();
        assert!(!template.contains("ann_threshold"), "{template}");
    }

    /// Issue #184: the portions an index is written in are no setting any
    /// more. A file from an older `myc init` stays silent, a value somebody
    /// chose does not.
    #[test]
    fn deprecated_batch_settings_still_parse_and_warn_only_when_somebody_chose_them() {
        let warnings_of = |lines: &str| {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(CONFIG_FILENAME);
            std::fs::write(&path, format!("[analysis]\n{lines}\n")).unwrap();
            let cfg = ProjectConfig::load(&path).unwrap();
            deprecation_warnings(&path, &cfg.analysis)
        };
        let from_init = warnings_of("batch_size = 500\nchannel_buffer_size = 8");
        assert!(from_init.is_empty(), "{from_init:?}");

        let chosen = warnings_of("batch_size = 50\nchannel_buffer_size = 2");
        assert_eq!(chosen.len(), 2, "{chosen:?}");
        assert!(chosen[0].contains("`analysis.batch_size = 50` is deprecated and ignored"));
        assert!(chosen[1].contains("`analysis.channel_buffer_size = 2`"));

        let template = toml::to_string_pretty(&ProjectConfig::default()).unwrap();
        assert!(!template.contains("\nbatch_size"), "{template}");
        assert!(!template.contains("channel_buffer_size"), "{template}");
    }

    #[test]
    fn test_roundtrip() {
        let cfg = ProjectConfig::default();
        let serialized = toml::to_string_pretty(&cfg).unwrap();
        let deserialized: ProjectConfig = toml::from_str(&serialized).unwrap();
        assert_eq!(cfg, deserialized);
    }

    #[test]
    fn test_parse_minimal() {
        let input = r#"
[project]
name = "my-app"
languages = ["rust", "python"]

[analysis]
max_file_size_kb = 1024
"#;
        let cfg: ProjectConfig = toml::from_str(input).unwrap();
        assert_eq!(cfg.project.name, "my-app");
        assert_eq!(cfg.project.languages, vec!["rust", "python"]);
        assert_eq!(cfg.analysis.max_file_size_kb, 1024);
        // defaults still apply for omitted fields
        assert_eq!(cfg.community.resolution, 1.0);
    }

    /// #172: community detection can be switched off and has a budget.
    #[test]
    fn community_switch_and_budget_parse() {
        let defaults: ProjectConfig = toml::from_str("").unwrap();
        assert!(defaults.community.enabled);
        assert_eq!(defaults.community.time_budget_secs, 60);
        assert_eq!(defaults.community.max_iterations, 100);

        let cfg: ProjectConfig = toml::from_str(
            "[community]\nenabled = false\ntime_budget_secs = 5\nmax_iterations = 3\n",
        )
        .unwrap();
        assert!(!cfg.community.enabled);
        assert_eq!(cfg.community.time_budget_secs, 5);
        assert_eq!(cfg.community.max_iterations, 3);
        let options = crate::community::CommunityOptions::from_config(&cfg.community);
        assert_eq!(options.budget.time, Some(std::time::Duration::from_secs(5)));
        assert_eq!(options.budget.max_iterations, 3);

        let unlimited: ProjectConfig =
            toml::from_str("[community]\ntime_budget_secs = 0\n").unwrap();
        let options = crate::community::CommunityOptions::from_config(&unlimited.community);
        assert_eq!(options.budget.time, None);
    }

    #[test]
    fn test_empty_toml_uses_defaults() {
        let cfg: ProjectConfig = toml::from_str("").unwrap();
        assert_eq!(cfg, ProjectConfig::default());
    }

    #[test]
    fn test_embedding_defaults() {
        let cfg: ProjectConfig = toml::from_str("").unwrap();
        assert_eq!(cfg.embedding.provider, "local");
        assert_eq!(cfg.embedding.model, "jina-embeddings-v2-base-code");
        assert_eq!(cfg.embedding.reranker, "bge-reranker-v2-m3");
        assert_eq!(cfg.embedding.api_key_env, "MYCELIUMS_EMBEDDING_API_KEY");
        assert!(cfg.embedding.base_url.is_none());
        assert!(cfg.embedding.dim.is_none());
    }

    #[test]
    fn test_embedding_openai_compatible() {
        let input = r#"
[embedding]
provider = "openai-compatible"
model = "nomic-embed-text"
base_url = "http://localhost:11434/v1"
dim = 768
"#;
        let cfg: ProjectConfig = toml::from_str(input).unwrap();
        assert_eq!(cfg.embedding.provider, "openai-compatible");
        assert_eq!(cfg.embedding.model, "nomic-embed-text");
        assert_eq!(
            cfg.embedding.base_url.as_deref(),
            Some("http://localhost:11434/v1")
        );
        assert_eq!(cfg.embedding.dim, Some(768));
        // defaults still apply for omitted fields
        assert_eq!(cfg.embedding.reranker, "bge-reranker-v2-m3");
    }

    #[test]
    fn test_save_and_load() {
        let dir = std::env::temp_dir().join("myceliums_config_test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CONFIG_FILENAME);

        let mut cfg = ProjectConfig::default();
        cfg.project.name = "test-project".into();
        cfg.save(&path).unwrap();

        let loaded = ProjectConfig::load(&path).unwrap();
        assert_eq!(loaded.project.name, "test-project");

        std::fs::remove_dir_all(&dir).ok();
    }

    fn with_excludes(content: Option<&str>, patterns: &[&str]) -> (Vec<String>, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_FILENAME);
        if let Some(content) = content {
            std::fs::write(&path, content).unwrap();
        }
        let patterns: Vec<String> = patterns.iter().map(|p| p.to_string()).collect();
        let added = add_excludes(dir.path(), &patterns).unwrap();
        (added, std::fs::read_to_string(&path).unwrap_or_default())
    }

    #[test]
    fn excludes_are_added_and_the_rest_of_the_file_stays() {
        let (added, content) = with_excludes(
            Some(
                "# our settings\n[project]\nname = \"shop\" # the shop\n\n[analysis]\n\
                 exclude = [\n    \"legacy/**\", # not ours\n]\nmax_file_size_kb = 256\n",
            ),
            &["coverage/**", "legacy/**"],
        );
        assert_eq!(added, ["coverage/**"]);
        assert_eq!(
            content,
            "# our settings\n[project]\nname = \"shop\" # the shop\n\n[analysis]\n\
             exclude = [\n    \"legacy/**\", # not ours\n    \"coverage/**\",\n]\n\
             max_file_size_kb = 256\n"
        );
    }

    #[test]
    fn a_list_keeps_its_comments_however_it_ends() {
        for (list, expected) in [
            (
                "[\n    \"legacy/**\"\n]",
                "[\n    \"legacy/**\",\n    \"coverage/**\",\n]",
            ),
            (
                "[\n    \"legacy/**\" # not ours\n]",
                "[\n    \"legacy/**\", # not ours\n    \"coverage/**\",\n]",
            ),
            (
                "[\n    # add here\n]",
                "[\n    # add here\n    \"coverage/**\",\n]",
            ),
            ("[]", "[\n    \"coverage/**\",\n]"),
            ("[ \"legacy/**\" ]", "[ \"legacy/**\", \"coverage/**\" ]"),
        ] {
            let file = |list: &str| format!("[analysis]\nexclude = {list}\nuse_dsl = false\n");
            let (_, content) = with_excludes(Some(&file(list)), &["coverage/**"]);
            assert_eq!(content, file(expected));
        }
    }

    #[test]
    fn a_list_in_one_line_stays_in_one_line() {
        let (_, content) = with_excludes(
            Some("[analysis]\nexclude = [\"legacy/**\"]\n"),
            &["coverage/**"],
        );
        assert_eq!(
            content,
            "[analysis]\nexclude = [\"legacy/**\", \"coverage/**\"]\n"
        );
    }

    #[test]
    fn without_a_file_one_with_the_excludes_is_created() {
        let (added, content) = with_excludes(None, &["coverage/**", "src/[[]id[]]/fixtures/**"]);
        assert_eq!(added.len(), 2);
        assert_eq!(
            content,
            "[analysis]\nexclude = [\n    \"coverage/**\",\n    \"src/[[]id[]]/fixtures/**\",\n]\n"
        );
        let config: ProjectConfig = toml::from_str(&content).unwrap();
        assert_eq!(config.analysis.exclude, added);
    }

    #[test]
    fn without_new_excludes_nothing_is_written() {
        let (added, content) = with_excludes(None, &[]);
        assert!(added.is_empty() && content.is_empty());
    }
}
