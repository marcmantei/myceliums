# Configuration Reference

Myceliums uses two configuration files: a per-project file for project-specific settings and a global file for user-wide defaults.

## Project Configuration

**File:** `.myceliums.toml` (placed in the project root)

Created with `myc init`. All fields are optional. Omitted fields use their defaults.

### `[project]`

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `name` | string | directory name | Human-readable project name |
| `languages` | list of strings | `[]` (auto-detect) | Languages to analyze. Empty means auto-detect all supported languages |

### `[analysis]`

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `include` | list of strings | `[]` (include all) | Glob patterns for files/directories to include. Empty means include everything |
| `exclude` | list of strings | see below | Glob patterns for files/directories to exclude |
| `max_file_size_kb` | integer | `1024` | Maximum file size in KB to analyze (0 = no limit). `myc analyze` names the files above it |
| `parse_timeout_secs` | integer | `30` | Cap on the processor time tree-sitter may spend parsing one file, in seconds (0 = no limit). Time in which the machine does something else does not count. Each file's budget grows with its size: 0.5 s plus 20 ms per KiB (about 1 s for a 25 KiB file, 21 s for 1 MiB), never more than this cap, so a small file that trips a pathological case in tree-sitter's error recovery costs half a second, not the full cap. Applies to every tree-sitter parse, including notebook code cells. A file over budget is skipped with a warning and counted as `parse timeout`; a notebook code cell over budget is skipped with a warning only. The per-KiB allowance was calibrated on well-formed code; files with many syntax errors recover more slowly and may hit the cap sooner. Files whose syntax tree is nested more than 10,000 levels deep are skipped the same way (`too deeply nested`) |
| `max_line_length_bytes` | integer | `5120` | Maximum line length in bytes (0 = no limit). A file with a longer line is left out, and `myc analyze` names it |
| `skip_patterns` | list of strings | see below | File name patterns to skip (substring match) |
| `batch_size`, `channel_buffer_size` | integer | unset | **Deprecated, ignored.** An analysis writes its index in as few portions as possible: small ones saved no memory and took most of the time (#184). Still accepted so existing files parse; `myc` logs a deprecation warning for a value other than the `500` and `8` that `myc init` used to write. Remove the lines |
| `scip` | list of strings | `[]` | [SCIP indexes](../guides/scip-indexes.md) of the project, as paths in it: a compiler then decides which symbol the calls in the files they cover mean. An absolute path or one with `..` is an error |
| `auto_refresh` | bool | `true` | Bring the index up to date before a question is answered from it, build that of a new git worktree with the first question, and embed changed symbols in the background ([when and how](../guides/current-index.md)). With `false`, only `analyze` and the SessionStart hook do that, and answers say when files changed |
| `use_dsl` | bool | `false` | Use DSL-driven parsing for supported languages (Python, Go). When false, uses hand-coded extractors |
| `ann_threshold` | integer | unset | **Deprecated, ignored.** Vector search is exact at every repository size and no ANN index is built (#117). Still accepted so existing files parse; `myc` logs a deprecation warning when it is set. Remove the line |
| `embedding_batch_size` | integer | `256` | Most texts embedded in one batch, or sent to an embedding server in one request. An upper bound: the token budget below usually binds first |
| `embedding_batch_tokens` | integer | `16384` | Most tokens in one embedding batch, counted as texts × padded length — the memory knob for local models (activations grow with it). Texts are sorted by length before batching, so short symbols share large batches and long ones small ones (#157). `0` or unset means the default, 32 full 512-token windows, measured safe on a 16 GB machine for every registry model |

**Default `exclude` patterns:**

```toml
exclude = [
    "node_modules/**",
    ".git/**",
    "target/**",
    "dist/**",
    "build/**",
    "__pycache__/**",
    ".venv/**",
    "venv/**",
]
```

Hidden directories are never indexed, and neither are other worktrees of the project's git repository that lie inside it, whatever `include` and `exclude` say.

**Default `skip_patterns`:**

```toml
skip_patterns = ["min.js", "min.css", "bundle.js", "map"]
```

### `[process]`

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `entry_points` | list of strings | `[]` | Named entry points for process tracing. If empty, entry points are auto-detected from exported functions and handlers |

### `[community]`

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `enabled` | bool | `true` | Run community detection during `myc analyze` and the MCP `analyze` tool. `false` skips it, as `myc analyze --skip-communities` (MCP: `skip_communities`) does: the index then has no communities and records them as `skipped`. Search, callers/callees, impact and flows do not use communities; only the community tools (`get_communities`, `get_community_detail`, `myc communities`) have nothing to list |
| `time_budget_secs` | integer | `60` | Wall-clock budget of community detection, in seconds (`0` = no limit). When it runs out, detection stops and keeps the best partition found so far (every Leiden move only raises modularity); the index records the communities as `partial` with the reason (`index_meta` key `communities`), and `analyze`, `get_communities`, `get_community_detail` and `myc communities` say so |
| `max_iterations` | integer | `100` | Most Leiden iterations (each one runs local moves, refinement and aggregation until the partition is stable at every level); detection repeats them until one changes nothing. Reaching the cap first also records the communities as `partial`. `0` counts as `1` (one iteration always runs). Django 5.1.4 with its tests converges after 11 to 23 iterations (0.2 to 0.4 s) |
| `min_community_size` | integer | `3` | Minimum number of symbols for a community to be reported. Currently not applied: every community is stored |
| `resolution` | float | `1.0` | Leiden modularity resolution for the communities stored by `analyze`. Higher values produce more (smaller) communities, lower values produce fewer (larger) communities. Values ≤ 0 count as `1.0` |

Community detection runs the Leiden algorithm for modularity on the symbols
joined by CALLS (weight 3) and CONTAINED_BY (1) relationships.
Each pass costs time linear in the number of edges; see #172 for
measurements.

- **Determinism.** The random seed is fixed and nodes are ordered by UID,
  so the same index always gives the same communities. A re-analysis of an
  unchanged tree can give slightly different ones: file nodes get new random
  UUIDs on every analysis, which changes the node order (Django 5.1.4 with
  its tests: 654 to 658 communities over three analyses).
- **Which settings apply where.** `enabled`, `time_budget_secs`,
  `max_iterations` and `resolution` apply to the communities `analyze`
  stores (read by `get_communities`, `get_community_detail`, `myc
  communities`). The tools that recompute communities on demand —
  `get_community_metrics`, the HTTP community metrics and graph views, wiki
  export, the architecture diagram and surprising connections — always use
  the defaults: a 60 s budget, 100 iterations and resolution 1.0. Only
  `get_community_metrics` says when such a run is partial.
- **Recorded modularity.** The `modularity` in the `index_meta` record and in
  `get_community_metrics` is computed at resolution 1.0 (standard
  Newman–Girvan modularity), whatever `resolution` is set to.

### `[embedding]`

Selects the model that turns code into the vectors used for semantic search.
The chosen model shapes every stored vector, so this section is committed with
the project (shared by the team) rather than kept as per-user state.

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `provider` | string | `"local"` | `"local"` (bundled ONNX models via fastembed) or `"openai-compatible"` (any server speaking the OpenAI embeddings API — Ollama, LM Studio, TEI, vLLM, or a cloud provider) |
| `model` | string | `"jina-embeddings-v2-base-code"` | Registry id for `local` (measured quality and costs per model: README, "Semantic search"); the API model name for `openai-compatible`. The fast option is `"multilingual-e5-small"` with `chunking = false`: about 4.4× faster first index, multilingual queries, lower quality on English code. Until #157 the default was `"multilingual-e5-small"`, and earlier `myc init` versions wrote it into this file |
| `reranker` | string | `"bge-reranker-v2-m3"` | Cross-encoder used when `rerank` is requested at search time |
| `base_url` | string | — | Embeddings API base URL. **Required** for `openai-compatible` |
| `dim` | integer | — | Vector dimension. **Required** for `openai-compatible` (cannot be derived); ignored for `local` |
| `api_key_env` | string | `"MYCELIUMS_EMBEDDING_API_KEY"` | Name of the environment variable holding the API key. The key itself never goes into this file |
| `query_prefix` | string | — | Prefix prepended to search queries (e.g. `"query: "` for E5-style models). Ignored for `local` — the registry value wins |
| `passage_prefix` | string | — | Prefix prepended to indexed documents (e.g. `"passage: "`). Ignored for `local` — the registry value wins |
| `chunking` | bool | `true` | Split long symbols into overlapping 512-token chunks with a vector each, so the end of a long function is searchable too; search still returns one row per symbol, scored by its best chunk. Chunking embeds with the structured document template (version 2), which it needs; `false` embeds with the model's own registry template (version 1 for the e5 family, the previous default). Measured (#157): +0.03 on queries whose answers are long symbols, no measurable change over all queries, about 2% more vectors. Local models only (chunk boundaries are counted in the model's tokens); ignored for `openai-compatible` |

Local models run in-process on ONNX Runtime. Every file a model loads (graph,
weights, `tokenizer.json`, `tokenizer_config.json`, `config.json`,
`special_tokens_map.json`) is downloaded once from a pinned HuggingFace
revision over HTTPS into the model cache (`FASTEMBED_CACHE_DIR`, else
`HF_HOME`, else `models/` in the data directory: `MYCELIUMS_DATA_DIR`, else
`~/.myceliums`), and checked against its pinned size and SHA-256. A mirror set
with `HF_ENDPOINT` must be an `https://` URL, and redirects are only followed
to HTTPS.
The environment variable `MYCELIUMS_EMBEDDING_THREADS` sets how many CPU
threads an embedding session uses (default: all logical cores) — a machine
setting, so it is not part of this file.

An embedding server (`openai-compatible`) has 10 seconds to accept a connection
and 300 seconds to answer a request; then the run ends with an error and keeps
what it has embedded. A slow model on a CPU can keep to that, because a request
for several texts has at most 128 KB of text, about 40,000 tokens, besides
`embedding_batch_size`. For the vector of a question the server has 45 seconds;
then `search_code` in `auto` mode and `explore_code` go by keywords and say why
(#272).

#### Which fields invalidate an existing index

Vectors are only comparable when they were produced by the same embedder, so an
index records the embedder it was built with (its **fingerprint**) and query
paths resolve the matching embedder from that record. Changing a field that
shapes the stored vectors makes the old vectors incomparable — the index must be
rebuilt with a full analysis (`myc analyze`) before the change takes effect.

**Fields in the fingerprint — a change invalidates the index:**

| Field | Why it invalidates |
|-------|--------------------|
| `provider` | A different backend produces a different vector space |
| `model` | Different weights → different vectors, even at the same dimension |
| `dim` | Different vector length; the stored table is physically rebuilt |
| `base_url` (host-normalized) | The same model name behind a different endpoint can be a different model. Cosmetic differences — trailing slash, host case, an explicit default port (`:80`/`:443`) — are folded and do **not** invalidate |
| `query_prefix` / `passage_prefix` | E5-style prefixes change the text sent to the model, so they change the vectors |
| `chunking` | Chunk vectors exist only in a chunked index, and their parameters (window, overlap, most chunks per symbol) are recorded and fingerprinted; an index without chunking keeps the fingerprint it had before chunking existed |
| _embedding-text version_ (not a config field) | Each symbol is embedded from a document built by a versioned template — version 1: kind, name, decorators, signature, return type, superclasses, then content cut to the model's token budget; version 2 (#157): language, kind and `file::qualified.name`, the name split into words, the signature, the doc comment, then the normalised body. The version is recorded in the index; a release that changes the default template makes the next analysis you ask for embed every symbol again. An index never mixes two. |

**Fields *not* in the fingerprint — a change does not invalidate the index:**

| Field | Why it is safe |
|-------|----------------|
| `api_key_env` | Only the environment-variable *name* is stored, never the key. Rotating the key — or renaming the variable that holds it — does not change the model or its output |
| `reranker` | Reranking only reorders query results at search time; it never shapes the stored vectors |

**Another embedder.** An analysis uses the configured embedder and takes over
only the vectors that the same one made: vectors of two embedders in one index
would silently corrupt search. Because every symbol is embedded again then, which
can take hours or cost money, a change of `[embedding]` waits until you run
`analyze`. Until then, answers say that a file changed.

**Metadata versioning.** Each index records a `meta_version`. When a release
changes which fields shape stored vectors (or how the fingerprint is computed),
this version is bumped, and no vectors are taken over from an index that an older
release wrote. Records written before `meta_version` existed read back as
version `1`.

### Example: Minimal

```toml
[project]
name = "my-app"
```

### Example: Python Project

```toml
[project]
name = "ml-pipeline"
languages = ["python"]

[analysis]
include = ["src/**", "lib/**"]
exclude = [
    "node_modules/**",
    ".git/**",
    "__pycache__/**",
    ".venv/**",
    "venv/**",
    "data/**",
    "notebooks/**",
]
max_file_size_kb = 1024

[community]
min_community_size = 5
resolution = 1.2
```

### Example: TypeScript Monorepo

```toml
[project]
name = "acme-monorepo"
languages = ["typescript", "javascript"]

[analysis]
include = ["packages/**", "apps/**"]
exclude = [
    "node_modules/**",
    ".git/**",
    "dist/**",
    "build/**",
    "coverage/**",
    "*.test.ts",
    "*.spec.ts",
]
max_file_size_kb = 256
skip_patterns = ["min.js", "bundle.js", "chunk.js", "map"]
embedding_batch_size = 128

[community]
resolution = 0.8
```

### Example: Full Configuration

```toml
[project]
name = "my-project"
languages = ["rust", "python", "typescript"]

[analysis]
include = ["src/**", "crates/**"]
exclude = [
    "node_modules/**",
    ".git/**",
    "target/**",
    "dist/**",
    "build/**",
    "__pycache__/**",
    ".venv/**",
    "venv/**",
]
max_file_size_kb = 1024
parse_timeout_secs = 30
max_line_length_bytes = 5120
skip_patterns = ["min.js", "min.css", "bundle.js", "map"]
scip = ["index.scip"]
use_dsl = false
embedding_batch_size = 256

[process]
entry_points = ["main", "handleRequest", "app"]

[community]
enabled = true
time_budget_secs = 60
max_iterations = 100
min_community_size = 3
resolution = 1.0
```

---

## Global Configuration

**File:** `~/.myceliums/config.toml`

Managed with `myc configure`. Provides user-wide defaults that apply across all repositories. Created automatically on first use.

### `[defaults]`

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `max_results` | integer | `20` | Default maximum search results |
| `log_level` | string | `"warn"` | Log verbosity. Valid values: `trace`, `debug`, `info`, `warn`, `error` |

### `[analysis]`

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `default_exclude` | list of strings | see below | Default exclude patterns applied when no project config exists |
| `max_file_size_kb` | integer | `500` | Default maximum file size in KB |

**Default `default_exclude`:**

```toml
default_exclude = ["node_modules", "__pycache__", ".git", "dist", "build", "target"]
```

### `[llm]`

Configuration for optional LLM-based features (semantic mentions extraction).

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `provider` | string | `"ollama"` | LLM provider. Valid values: `"ollama"`, `"openai"` |
| `model` | string | `"qwen2.5:7b"` | Model name (e.g., `"qwen2.5:7b"` for Ollama, `"gpt-3.5-turbo"` for OpenAI) |
| `base_url` | string | `"http://localhost:11434"` | Base URL for the provider API |
| `api_key` | string | none | Optional API key (used by OpenAI-compatible providers) |
| `enable_mentions` | bool | `false` | Enable LLM-based semantic mentions extraction. Disabled by default for cost control |
| `mentions_max_content_chars` | integer | `4000` | Maximum content length sent to the LLM for mentions extraction |
| `mentions_max_symbols` | integer | `100` | Maximum symbols included in the mention extraction registry |
| `mentions_min_confidence` | float | `0.7` | Minimum confidence threshold for LLM mentions (0.0 to 1.0) |

### `[setup]`

Preferences saved by the setup wizard. These are typically set automatically, not manually.

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `completed` | bool | `false` | Whether the setup wizard has been completed at least once |
| `instructions_enabled` | bool | `false` | Whether AI instructions are enabled in editor configs |
| `analysis_mode` | string | `"session-start"` | Analysis mode preference: `"session-start"`, `"watch"`, or `"manual"` |
| `configured_editors` | list of strings | `[]` | List of editor names that were configured during setup |

### `[mcp]`

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `toolsets` | list of strings | `["core"]` | Tool groups `myc mcp` exposes when `--toolsets` is not given: `core` (always on), `graph`, `review`, `architecture`, `knowledge`, `email`, `cross_repo`, `admin`, `deprecated`, or `all`. See [Toolsets](mcp-tools.md#toolsets) |
| `graph_cache_max_repos` | integer | `8` | Most repositories whose graph tables (symbols, relationships, files, communities, processes) `myc mcp` keeps in memory. When a call reads one more, the least recently used repository is dropped and read from disk again when next needed. At least `1` |
| `graph_cache_max_mb` | integer | `1024` | Upper bound, in MiB, on the estimated size of all cached graphs (row structs plus their strings; allocator overhead not counted). Least recently used repositories are dropped first; the repository a call is reading always stays, even if it alone is larger. `0` disables the size bound |

The server also drops a cached repository as soon as it is no longer in the registry (deleted by `myc delete` or another process), and re-reads a repository's tables when its index changes on disk. Each tool call reads all its graph tables, and the results of its vector search, from one index generation; if a re-analysis replaces the index in the middle of a call (including a read that fails because the swap removed its files), the call fails with `isError` and a `Next: retry the call` step instead of mixing old and new data. A repository that alone exceeds `graph_cache_max_mb` is logged once as a warning.

### Configurable Keys via CLI

The `myc configure --set` command supports these dot-separated keys:

| Key | Type | Description |
|-----|------|-------------|
| `defaults.max_results` | integer | Default maximum search results |
| `defaults.log_level` | string | Log level (`trace`, `debug`, `info`, `warn`, `error`) |
| `analysis.max_file_size_kb` | integer | Default maximum file size |
| `analysis.default_exclude` | comma-separated list | Default exclude patterns |
| `llm.provider` | string | `"ollama"` or `"openai"` |
| `llm.model` | string | Model name |
| `llm.base_url` | string | Provider API base URL |
| `llm.api_key` | string | API key (empty string to clear) |
| `llm.enable_mentions` | bool | `true` or `false` |
| `llm.mentions_max_content_chars` | integer | Max content length for mentions |
| `llm.mentions_max_symbols` | integer | Max symbols for mentions |
| `llm.mentions_min_confidence` | float | 0.0 to 1.0 |
| `mcp.toolsets` | comma-separated list | Toolsets for `myc mcp` (names are checked; empty resets to `core`) |
| `mcp.graph_cache_max_repos` | integer | Repositories `myc mcp` keeps cached (at least 1) |
| `mcp.graph_cache_max_mb` | integer | Size bound of the graph cache in MiB (`0` = no size bound) |

```bash
# Examples
myc configure --set defaults.max_results=50
myc configure --set defaults.log_level=info
myc configure --set llm.provider=openai
myc configure --set llm.model=gpt-4o-mini
myc configure --set llm.api_key=sk-...
myc configure --set llm.enable_mentions=true
myc configure --set analysis.default_exclude="node_modules,dist,build,.git"
myc configure --set mcp.toolsets=core,architecture
myc configure --set mcp.graph_cache_max_repos=4
```

### Example: Full Global Configuration

```toml
[defaults]
max_results = 30
log_level = "info"

[analysis]
default_exclude = ["node_modules", "__pycache__", ".git", "dist", "build", "target"]
max_file_size_kb = 500

[llm]
provider = "ollama"
model = "qwen2.5:7b"
base_url = "http://localhost:11434"
enable_mentions = false
mentions_max_content_chars = 4000
mentions_max_symbols = 100
mentions_min_confidence = 0.7

[setup]
completed = true
instructions_enabled = true
analysis_mode = "session-start"
configured_editors = ["claude", "vscode", "zed"]

[mcp]
toolsets = ["core", "architecture"]
graph_cache_max_repos = 8
graph_cache_max_mb = 1024
```

### Precedence

When both project and global configurations exist, project-level settings take precedence over global defaults for overlapping fields (e.g., `max_file_size_kb`, exclude patterns).
