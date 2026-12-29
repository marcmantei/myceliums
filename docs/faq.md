# Frequently Asked Questions

## Installation and Setup

### 1. `myc analyze` takes very long on first run

The first analysis downloads the embedding model: about 644 MB for the default, `jina-embeddings-v2-base-code` (sizes per model are in the README's model table). This is a one-time cost. The model is cached for all future runs, in `~/.myceliums/models` (or `FASTEMBED_CACHE_DIR`, else `HF_HOME`, when set).

The first analysis also embeds every symbol, and that takes the longest. Later runs reuse the vectors of unchanged symbols, and so does the first run in another git worktree or clone of the project. `myc analyze` says this before it starts and shows embedding progress. The graph is ready to use before that, and you can interrupt the embedding: the next `myc analyze` goes on from there. The MCP `analyze` tool answers once the graph is built and embeds in the background; the Index line of every result shows how far it is. For a first index about 4.4× faster, with multilingual queries but lower search quality on English code, use the fast option in `.myceliums.toml`:

```toml
[embedding]
model = "multilingual-e5-small"
chunking = false
```

If you want to skip embedding generation entirely (faster, but disables semantic search), run:

```bash
myc analyze ./my-project --skip-embeddings
```

### 2. Can I use myceliums without a git repository?

Yes. Pass the `--no-git-check` flag:

```bash
myc analyze ./my-project --no-git-check
```

The index follows your edits as in a git project: the file system says which files changed. Answers name no commit then.

### 3. How do I set up myceliums for CI/CD?

Use `--skip-embeddings` for speed:

```bash
myc analyze ./repo --skip-embeddings
```

This gives you the full knowledge graph (symbols, dependencies, communities) without the overhead of generating vector embeddings. No single file can hold the job up: [`parse_timeout_secs`](reference/config.md) limits how long one is parsed.

---

## Configuration

### 4. How do I exclude files or directories?

Add exclude patterns to your `.myceliums.toml` in the project root:

```toml
[analysis]
exclude = [
  "vendor/**",
  "generated/**",
  "**/*.min.js",
]
```

Common directories like `node_modules/`, `.git/`, and `target/` are excluded by default. So are other worktrees of its git repository inside the project, such as `worktrees/feature`: they hold the same code once more. Analyze a worktree by its own path.

### 5. What is the difference between `min_community_size` and `resolution`?

These are two separate knobs for community detection:

- **`min_community_size`** filters out communities below a certain number of symbols. Set it higher to hide small, noisy clusters.
- **`resolution`** controls the granularity of the community algorithm. Higher values produce more (smaller) communities. Lower values merge symbols into fewer (larger) groups.

Configure both in `.myceliums.toml`:

```toml
[communities]
min_community_size = 3
resolution = 1.5
```

---

## Usage

### 6. What is the difference between `search`, `semantic-search`, and `hybrid`?

Each search mode uses a different strategy:

| Command | Method | Best for |
|---------|--------|----------|
| `myc search` | BM25 keyword matching | Exact names, known identifiers |
| `myc semantic-search` | Vector embeddings | Natural language queries, fuzzy concepts |
| `myc search --hybrid` | Both combined via RRF | Queries that mix exact identifiers with natural language |

Example:

```bash
myc search "validateUserInput"
myc semantic-search "where does authentication happen"
myc search --hybrid "rate limiting middleware"
```

On the [fixture benchmark](../crates/myceliums-benchmarks/benchmarks/METHODOLOGY.md#recorded-results) semantic search alone had the highest recall@10 (0.842, against 0.810 for hybrid and 0.698 for BM25), and on MRR@10 semantic and hybrid with reranking were close (0.803 and 0.811, against 0.771 for hybrid and 0.641 for BM25). Hybrid did not beat semantic search alone. The set is small and synthetic, so treat this as a hint, not a ranking for every repository.

### 7. How do I query the knowledge graph with Cypher?

Use the `query` subcommand with a Cypher string:

```bash
myc query 'MATCH (s:CodeSymbol) WHERE s.name = "login" RETURN s'
```

More examples:

```bash
# Find all functions with a specific name
myc query 'MATCH (s:CodeSymbol) WHERE s.name = "validateInput" RETURN s.name, s.file_path'

# Find callers of a function via relationships
myc query 'MATCH (caller:CodeSymbol)-[:CALLS]->(target:CodeSymbol) WHERE target.name = "processOrder" RETURN caller.name'

# Find all code symbols in a specific file
myc query 'MATCH (f:File) WHERE f.path = "src/auth.rs" RETURN f'
```

**Supported Labels:**
- `CodeSymbol` — Functions, structs, types, and other code entities
- `File` — Source files

**Note:** Inline property maps in MATCH patterns are not supported (e.g., `MATCH (s {name: "x"})` will fail). Use WHERE clauses to filter by properties instead: `MATCH (s:CodeSymbol) WHERE s.name = "x" RETURN s`

See [docs/reference/cypher-queries.md](reference/cypher-queries.md) for the full schema and more query patterns.

### 8. Does myceliums save tokens automatically?

No. The AI assistant must actively call myceliums tools (like `search_code` or `find_callers`) instead of reading files with grep and cat. Myceliums returns structured results with exact locations, types, and relationships in a single call; whether that saves tokens in practice depends on whether the agent uses it. In the [agent benchmark](../evals/agent/README.md) (12 November 2026, Claude Code with `claude-sonnet-5-5`, 30 code-understanding tasks), the agent called a myceliums tool in 0 of 90 sessions that had the server, and those sessions used 25 % more input tokens than the ones without it — see the [report](../evals/agent/results/2026-11-12-pilot/REPORT.md).

The setup wizard can add instructions to your editor configuration that guide the AI to prefer myceliums tools. See [docs/guides/token-savings.md](guides/token-savings.md) for details on how this works.

---

## Performance and Storage

### 9. How much disk space does myceliums use?

Roughly 5 to 200 MB depending on codebase size and whether embeddings are enabled. Check your current usage with:

```bash
myc status
```

### 10. Analysis is slow on a large codebase

Three things to try:

1. **Skip embeddings** if you only need the graph, not semantic search:
   ```bash
   myc analyze ./my-project --skip-embeddings
   ```

2. **Exclude irrelevant directories** in `.myceliums.toml`:
   ```toml
   [analysis]
   exclude = ["docs/**", "test/fixtures/**", "**/*.generated.*"]
   ```

3. **Lower the max file size** to skip large vendored or generated files:
   ```toml
   [analysis]
   max_file_size_kb = 256
   ```

### 11. How do I remove old repository data?

```bash
# Remove data for a specific repo
myc clean my-old-project

# Remove orphaned data (repos that no longer exist on disk)
myc clean --orphans

# Remove everything and start fresh
myc clean --all
```

---

## Integration

### 12. Which editors are supported?

Myceliums supports 14 editors through MCP integration:

Claude Code, Cursor, VS Code, Windsurf, Zed, JetBrains IDEs, Continue, Gemini CLI, Codex, GitHub Copilot, Aider, Kiro, Spacebot, and OpenClaw.

Run `myc setup` to auto-detect which ones are installed and configure them all at once.

### 13. What is the SessionStart hook?

This is a Claude Code-specific feature. When enabled, Claude Code runs `myc session` automatically when the editor starts. So the index is current when the session begins. During the session, it [follows your edits](guides/current-index.md) by itself.

It adds one line to the model's context (repository id, state of the index, the core tools to use) and shows you a status line. The hook returns in a fraction of a second: an index that is missing or behind is built in the background, and the context line says so until it is done.

You can enable it during `myc setup` or add it manually to your Claude Code hooks configuration.

### 14. Can I use myceliums with multiple projects?

Yes. Each project gets its own entry in `~/.myceliums/repos.json`. Just navigate to a project directory and run `myc analyze .` there. Myceliums tracks each project independently.

Switch between projects by navigating to the project directory. The CLI and MCP tools automatically use the data for the current working directory.

---

## Troubleshooting

### 15. `myc doctor` reports issues

Run the suggestions that `myc doctor` outputs. The most common fixes are:

- **Stale or orphaned data:** Run `myc clean --orphans` to remove entries for repos that no longer exist on disk.
- **Permission errors:** Check that `~/.myceliums/` is writable by your user.
- **Outdated index:** Re-run `myc analyze .` in the affected project to rebuild the knowledge graph.

If `myc doctor` passes but you still see unexpected behavior, try a full reset:

```bash
myc clean --all
myc analyze ./my-project
```
