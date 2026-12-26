# How Token Savings Work

AI coding tools like Claude Code, Cursor, and Copilot typically send entire source files to the model for every query. A single file might cost 2,000-10,000 tokens. When the model needs context from multiple files, the token cost multiplies quickly.

Myceliums solves this by providing **structural summaries** instead of full source code.

## The Problem

When an AI agent needs to understand what a function does, it usually reads the entire file. For a 200-line file, that might look like:

- Full file read: ~4,000 tokens
- 3 related files for context: ~12,000 tokens
- Total per question: ~16,000 tokens

Most of those tokens are boilerplate, imports, and unrelated code that the model reads but does not need.

## The Solution: `get_review_context`

The key tool is `get_review_context`, available via MCP. Given a git diff (or the current uncommitted changes), it returns:

- Changed symbol signatures (function names, parameters, return types)
- Affected callers (what calls the changed code)
- Affected callees (what the changed code calls)
- Touched communities (which architectural clusters are involved)

A typical response looks something like this:

```
Changed symbols:
  - authenticate(username: str, password: str) -> Token  [Function, auth/login.py]
  - validate_credentials(creds: Credentials) -> bool     [Function, auth/validators.py]

Callers affected:
  - handle_login_request  [api/routes.py:45]
  - refresh_token          [api/routes.py:82]

Callees affected:
  - hash_password          [auth/crypto.py:12]
  - create_session         [auth/session.py:30]

Communities touched:
  - auth-core (5 members)
```

This is shorter than the files it summarises, because it leaves out bodies, imports and unrelated code. How much shorter depends on the files involved. Each response ends with a `Token estimate` line that sets the size of the summary against the size of the indexed symbols in the affected files (characters divided by four for both). That line is a size estimate, not a measured token saving: there is no measurement yet of how many tokens an agent spends on a review with and without myceliums, or of whether it reaches the same conclusion from the summary alone.

What has been measured is the agent side for code-understanding questions (callers, callees, impact, where something is implemented, dead code, call chains): the [agent benchmark](../../evals/agent/README.md) ran a headless Claude Code agent on 30 such tasks with and without the myceliums MCP server. On 12 November 2026 (myc 0.3.2, `claude-sonnet-5-5`) the sessions with the server used 25 % more input tokens per session (95 % CI +17 % to +34 %) and reached the same accuracy; the agent called a myceliums tool in 0 of 90 sessions. Numbers, intervals and limits: [report](../../evals/agent/results/2026-11-12-pilot/REPORT.md).

## Token Savings Are Not Automatic

This is an important point: myceliums does not intercept or modify the AI agent's behavior. The agent must **choose** to call myceliums tools instead of reading files directly. If the agent reads the file anyway, you get no savings.

## How to Encourage the AI to Use Myceliums

### Step 1: Run the Setup Wizard

```bash
myc setup
```

In Step 2 of the wizard, enable AI instructions (declining them removes the tool names from the SessionStart context line).

### Step 2: Verify the Hook Is Active

After setup, start a new session. You should see a message from myceliums in the session initialization indicating the knowledge graph is available. That status line is a `systemMessage` that Claude Code shows to you; since #152 the hook also adds one line (repository id, index freshness, core tools, about 60 tokens) to the model's context. The runs below predate that line. In the [variant matrix](../../evals/agent/README.md#variant-matrix-125) (Claude Code 2.1.329) the agent called a myceliums tool in 80 % of sessions with the MCP server alone (the core tools load up front) and in 100 % with the routing block and hooks `myc setup-claude` installs; in the earlier pilot, with 54 deferred tools, it did so in 0 of 90 sessions. Neither run measured a token saving.

### Step 3: For Cursor Users

Cursor uses a rules system instead of hooks. Consider adding a rule file in `~/.cursor/rules/` or in your project's `.cursor/rules/` directory that instructs the AI to use myceliums MCP tools for code understanding tasks.

## What Works Without Embeddings

Not all features require the embedding model (a one-time download of a few hundred MB). Here is what works out of the box:

**No embeddings needed:**
- BM25 text search (keyword matching)
- `explore_code` / `myc explore` (how something works, with the source of the functions involved)
- Cypher graph queries
- `get_review_context` (structural summaries)
- Community detection
- Process tracing
- Impact analysis

**Embeddings required:**
- Semantic search (meaning-based similarity)
- Hybrid search (BM25 + vector ranking)

If you want to minimize setup overhead, run `myc analyze --skip-embeddings`. You get the full knowledge graph, structural summaries, and keyword search. Add embeddings later if you need semantic search.

## Summary

| Approach | What the model receives | Setup needed |
|----------|-------------------------|--------------|
| Raw file reads | Whole files: bodies, imports and unrelated code included | None |
| Myceliums structural summary | Signatures, callers, callees and touched communities | `myc setup` + analysis |

There is no measured figure for the saving yet. The `Token estimate` line tells you roughly how much smaller one summary is than the source behind it; it cannot tell you how many tokens an agent would have spent otherwise, because that depends on what the agent would have read instead.
