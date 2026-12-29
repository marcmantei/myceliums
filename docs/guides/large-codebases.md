# Working with Large Codebases

Myceliums scales from small scripts to large monorepos, but bigger projects need some tuning. This guide covers strategies for keeping analysis fast and memory usage reasonable.

## Skip Embeddings for Faster Analysis

Embedding generation is the most resource-intensive step. If you only need graph queries, BM25 search, or review context, skip it entirely:

```bash
myc analyze ./project --skip-embeddings
```

Everything except semantic search and hybrid search will still work:

- BM25 text search
- Cypher graph queries
- `get_review_context` (structural summaries)
- Community detection
- Process tracing
- Impact analysis

You can always generate embeddings later with `myc analyze --force` when you need semantic search.

## Community detection has a budget

Community detection runs after parsing and call resolution, on one thread.
It stops after `[community] time_budget_secs` (default 60 s) and keeps the
best partition found by then; `analyze` then reports `Communities: N
(partial)` with the reason, and the community tools say the same. To give it
more time, or none at all:

```toml
[community]
time_budget_secs = 300   # 0 = no limit
# enabled = false        # skip it: same as `myc analyze --skip-communities`
```

The `Phases:` line of the analyze summary shows how long each phase took.

## Session start does not wait for the analysis

The Claude Code hook, `myc session . --yes`, returns at once. A missing or
stale index is rebuilt by a detached `myc analyze` that has no time limit and
writes its output to `~/.myceliums/logs/session-<repo id>.log`; until it
finishes, the session is told the index is being rebuilt. For a very large
repository, run `myc analyze .` once by hand so the first session already has
an index. (`--timeout` is ignored since #152.)

## Updates without a wait

Before it answers, Myceliums analyzes the project again if files changed. How long the last analysis took, without the time of the embedding model, decides what happens:

| Last analysis | A question after an edit |
|---------------|--------------------------|
| up to 10 s | waits for the new index |
| 10 to 30 s | is answered from the previous index at once; the MCP server analyzes in the background |
| more than 30 s | is answered from the previous index, which says how many files changed; run `myc analyze` when it matters |

[An Index that Follows the Code](current-index.md) describes the rules and what they cost.

## Configure Exclusions

Create a `.myceliums.toml` file in the project root to exclude directories and files that should not be indexed:

```toml
[analysis]
exclude = [
  "node_modules/**",
  "vendor/**",
  "*.min.js",
  "dist/**",
  "build/**",
  ".next/**",
  "coverage/**",
  "__pycache__/**",
  "*.generated.*"
]
max_file_size_kb = 256
```

The `max_file_size_kb` setting leaves out files larger than the specified size (default: 1024 KB). This is useful for avoiding auto-generated files, bundled assets, or large data files that would bloat the graph without adding useful structure. `myc analyze` and `myc scope` name the files that are left out, so that a large file somebody wrote by hand is not missed: raise the limit for it.

## Typical Resource Usage

Full analyses of four repositories without vectors (`--skip-embeddings`), on a Mac mini with an M4 and 32 GB of memory. The best of three runs:

| Repository | Files | Symbols | Time | Peak memory | Index on disk |
|------------|------:|--------:|-----:|------------:|--------------:|
| gin (Go) | 108 | 2,161 | 0.1 s | 93 MB | 3 MB |
| hono (TypeScript) | 447 | 10,588 | 0.3 s | 162 MB | 7 MB |
| a private repository (several languages) | 4,032 | 55,584 | 3.9 s | 1.2 GB | 127 MB |
| spring-framework (Java) | 10,158 | 145,670 | 8.4 s | 3.2 GB | 269 MB |

The first index with vectors takes far longer, because a model reads every symbol: about 8 minutes for hono with the default model. Later runs embed only the symbols whose text changed; without a change, hono takes 0.5 s. The first index of another git worktree or clone takes the vectors from the indexes the project already has: 0.4 s for hono.

Memory grows with the number of symbols. To need less of it, exclude generated and vendored code (see above) or analyze parts of the repository on their own (see below).

## Monorepo Tip

If your repository is very large (10,000+ files) and contains multiple independent sub-projects, consider analyzing them separately:

```bash
# Instead of analyzing the entire monorepo
myc analyze ./monorepo

# Analyze each sub-project independently
myc analyze ./monorepo/services/api
myc analyze ./monorepo/services/worker
myc analyze ./monorepo/packages/shared
```

Each sub-project gets its own graph, keeping analysis fast and memory usage predictable. Cross-project relationships will not be captured, but within each project the graph is complete.

## Quick Reference

| Goal | Command |
|------|---------|
| Fast analysis (no vectors) | `myc analyze . --skip-embeddings` |
| Re-generate everything | `myc analyze . --force` |
| Exclude paths | Add `exclude` to `.myceliums.toml` |
| Reduce memory | `exclude` generated and vendored code, or analyze parts of the repository |
