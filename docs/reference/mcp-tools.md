# MCP Tools Reference

Complete reference for all tools available via the Myceliums MCP server (`myc mcp`). These tools are exposed to AI coding assistants through the Model Context Protocol.

## Toolsets

By default the server exposes only the **core** toolset: ten tools named after
the questions agents ask about code. Everything else is opt-in, by group:

```bash
myc mcp                                    # core only (default)
myc mcp --toolsets core,architecture       # core plus the architecture tools
myc mcp --toolsets all                     # every tool, deprecated aliases included
myc configure --set mcp.toolsets=graph,review   # default for `myc mcp` without --toolsets
```

`core` is always on; `--toolsets` adds groups to it and overrides the
`mcp.toolsets` config key. An unknown name is an error that lists the valid
ones.

| Toolset | Tools |
|---|---|
| `core` | `search_code`, `explore_code`, `explain_symbol`, `find_callers`, `find_callees`, `impact_of_change`, `trace_flow`, `find_dead_code`, `list_repos`, `analyze` |
| `graph` | `get_file_symbols`, `find_path`, `cypher_query`, `get_processes`, `get_communities`, `get_community_detail`, `get_stats`, `get_schema` |
| `review` | `get_review_context`, `get_suggested_questions`, `rename_symbol` |
| `architecture` | `get_god_nodes`, `get_centrality_report`, `get_community_metrics`, `detect_circular_dependencies`, `get_dependencies`, `get_module_coupling`, `get_surprising_connections`, `quality_hotspots`, `architecture_lint`, `architecture_view`, `export_mermaid`, `detect_architecture_drift`, `get_ownership`, `get_git_context`, `get_contracts`, `map_service`, `get_service_map` |
| `knowledge` | `query_knowledge`, `get_rationale`, `get_knowledge_gaps`, `record_decision`, `get_decisions`, `link_decision` |
| `email` | `search_emails`, `get_conversation`, `get_person_context` |
| `cross_repo` | `isolate_intent`, `differentiate_intent`, `plan_adaptation` |
| `admin` | `delete`, `server_stats` |
| `deprecated` | the old names listed under [Deprecated aliases](#deprecated-aliases) |

**Loaded up front in Claude Code.** Claude Code defers MCP tools behind tool
search by default, and the agent-level pilot (#99) saw agents call a
myceliums tool in 0 of 90 sessions. The core tools therefore carry
`"_meta": {"anthropic/alwaysLoad": true}` in `tools/list`, which makes Claude
Code load them into context at session start
([docs](https://code.claude.com/docs/en/mcp)); the other groups stay deferred.
At user scope, `myc setup-claude` also sets `"alwaysLoad": true` on the
server entry when `mcp.toolsets` is the default, so Claude Code waits for the
server and the core tools are present in the first prompt
(`--no-always-load` writes `false`, which defers the core tools as well;
Claude Code 2.1.287 or later). A project's shared `.mcp.json` never carries
the key: the installer's `mcp.toolsets` says nothing about a teammate's, so
there the per-tool `_meta` does the work (see
[Claude Code integration](../editors/claude-code.md#mcp-server) for a
personal local-scope override). Do not set `"alwaysLoad": true` on the server
entry together with `--toolsets all`: that loads all 63 tools up front.

The core tools resolve names and walk the graph through
`myceliums_core::navigation`, like `myc callers`, `myc callees` and
`myc impact`, so the CLI and the MCP tools give the same answer for the same
name: `file_path:qualified_name`, a qualified name, a short name or a qualified
suffix such as `Item.AsString`, functions and types before same-named
variables. For an ambiguous name both list the `file_path:qualified_name` of
each definition, with `:line` for overloads in one file; for an unknown one
they suggest similar names.

## Tool contract

These rules hold for every tool; the per-tool sections below list only what is specific.

**Errors.** A failure the agent can act on is returned as a normal tool result
with `isError: true`. Its text names the problem and ends with a `Next:` line
naming the next step — for example `Symbol `parse` is ambiguous: 2 matches.` /
`Next: pass one of these as the symbol name: `src/a.ts:parse`, `src/b.ts:parse``, an unknown
`repo_id` (lists the known ids), a missing snapshot, or a file that is not in
the index. Bad arguments — a malformed `repo_id`, an unparsable or writing
Cypher query, a value outside an enum, a missing or empty required argument,
mutually exclusive options — are JSON-RPC `invalid_params` errors. Only genuine
server faults (I/O, storage) are `internal_error`.

**Output.** A tool whose answer is a report, prose or a list an agent reads
returns it as plain text content — no JSON envelope, no `structuredContent`,
no output schema. A tool whose answer is a record or a list
(`find_dead_code`, `list_repos`, `get_stats`, `get_file_symbols`,
`get_communities`, `get_community_detail`, and the deprecated `get_callers`,
`get_callees`, `get_symbol_definition`) returns typed `structuredContent`
with an `outputSchema` describing it, plus the same JSON as text content, as
the MCP specification recommends.

**Compact lists (#181).** Every tool result stays in the agent's context for
the rest of the session and is re-sent with every later model call, so the
navigation tools answer compactly: `find_callers`, `find_callees`,
`impact_of_change` (symbol and file mode) and `trace_flow` list one line per
hit, `qualified_name kind :start-end` (the lines to read; `:start` for a
one-line symbol), under a heading line with its file, each file once. A file heading plus a qualified name is a handle
(`src/db.ts:Database.findById`) that every symbol parameter accepts, so
`explain_symbol` shows any hit in full (source, signature, callers,
callees). `find_callers`/`find_callees` take `detail: "full"` for the
previous JSON with every field and each hit's signature. Replayed over the
265 myceliums calls of the #163/#171 agent sessions with `agent_eval.py
replay` ([`evals/agent/aeval/replay.py`](../../evals/agent/aeval/replay.py);
[report](../../evals/agent/results/2026-11-23-compact-output/REPLAY.md)),
the answers shrank from 1,104,910 to 505,145 characters (`find_callers`
−56 %, `find_callees` −58 %, `impact_of_change` −31 %, `trace_flow` −18 %).
For every call of the four tools both builds give the same hits (file,
qualified name, start line, depth or chain position, `via`, edge marks),
totals, `Incomplete` reasons and `Next` step, and the same text for error
results; the replay checks this per call.

**Tool definitions (#181).** The names, descriptions and input schemas of the
exposed tools go to the model with every call. The descriptions say what a
tool answers and when to use it; how to read results (the `Index:` line,
paging, `Incomplete`/`Next`, edge marks) is said once per request, in the
server instructions (which Claude Code re-sends with every request, like the
tool definitions). Input schemas carry no `$schema`, `title`, `format`, a
`minimum` of 0, or the `null` an optional field would add to `type` and
`enum`; optional is what `required` leaves out. For the default (`core`)
profile this cut the tool definitions an agent receives from 11,847 to 6,697
characters (2,807 to 1,592 tokens in `o200k_base`, an OpenAI tokenizer
used for the ratio, not Claude's; the server instructions grew from 1,548 to
1,778 characters). With `explore_code` (#217) they are 7,355 and 1,983
characters. `tests/tools_list_snapshot.rs` fails when they grow past 7,366 or
2,000.

**Symbols.** Every symbol parameter accepts a short name, a qualified name, or
`file_path:qualified_name`. When a name matches several symbols — two files
that each define a top-level `parse` share both names — the call fails with
the candidates in the `file_path:qualified_name` form (with `:line` for
overloads in one file), and `rename_symbol` never guesses either.

**Output budget.** Every list-returning tool takes `limit` and `offset`. Each
tool has a default page size and a hard maximum (both stated in its input
schema; a larger `limit` is clamped, `offset` is capped at 100,000). Lists
that the core builds from hash maps are sorted before paging, so pages never
overlap or skip. When a list is cut, the result says so —
`Showing 1-20 of 312 — call again with offset=20 for more.` (structured
results carry the same text in a `notice` field; the compact
`find_callers`/`find_callees` say it once, as the `page:` reason of their
`Incomplete` block) — so a cut is never silent.
Top-N rankings that cannot know their total say `more exist` instead.
`search_code` in hybrid mode pages within its top 100 results (with `rerank`,
within the top 50, which are reranked whatever the page). `impact_of_change`
pages one list of changed symbols, affected symbols and files (diff mode) or
of dependents (symbol and file mode). `cypher_query` pages its rows
the same way (default 50, max 500), and `GROUP BY` results keep a fixed
order; in
multi-column rows a value longer than 60 characters is cut with a visible `…`
and a footer explains it.

**Freshness.** Every result read from a repository's graph starts with one
`Index:` line: the repository, the commit that was analyzed, and whether files
changed since. When some did, the server brings the index up to date before it
answers, so the usual line is `Index: my-app, commit 1a2b3c4 = HEAD, up to
date.` [An index that follows the code](../guides/current-index.md) lists the
other lines, and when an answer comes from the previous index instead.
Structured results carry the line as `index_status`. Whenever it says that files
changed, `analyze` without `force` analyzes again instead of reusing the index,
so its advice always works.

Only files the analysis would index or holds count — the same selection as
`analyze`: no hidden files or directories (`.mcp.json`, `.claude/`), no
`node_modules`, `target`, `dist`, `build`, `venv`, only extensions it parses,
`.myceliums.toml`'s `include`/`exclude`/`skip_patterns` and size limit applied
(an indexed file that grew past the limit counts: the next analysis drops it) —
plus the files that decide what the analysis makes of them: `.myceliums.toml`
itself, a configured SCIP index, `package.json`, `tsconfig.json`, `Cargo.toml` and the like.
The routing block `myc setup-claude` / `myc setup-codex` keep in a Markdown file
(AGENTS.md; CLAUDE.md in installs from before #200) is not indexed, so a
Markdown file whose text outside the block is what the analysis indexed is no
change either: `myc analyze` followed by `myc setup-claude` leaves an index that
is up to date. (The analysis records a fingerprint of the text it indexed for
CLAUDE.md, AGENTS.md and files holding a block.) In any other file the markers
are plain text and every edit counts.

Git runs read-only (`--no-optional-locks`, so it never takes the index lock
beside your own git commands) with a short timeout. The `git diff HEAD` that
`impact_of_change`, `get_review_context` and `get_suggested_questions` run when
no `diff` is passed is read-only too, with a 30 s timeout.

**Call-edge confidence.** CALLS edges are resolved by name. Each edge records
how its target was picked: `exact` (a qualified name only one symbol has),
`import` (through the module graph), `name-match` (a bare name only one symbol
has) or `ambiguous` (several symbols share the name; one was picked).
`find_callers`/`find_callees` with `detail: "full"` return it as `resolved`;
their compact lines, `explain_symbol`, `trace_flow`, `impact_of_change`,
`find_path` and `get_review_context` mark the heuristic ones as
`(resolved: name-match)` / `(resolved: ambiguous)`. Indexes built before this
label existed get it derived at query time (`ambiguous` if the name is shared,
else `name-match`); re-run `analyze` to record the exact labels.

**Dispatch (#190).** A call through an interface, abstract or overridden
method keeps its CALLS edge to that declaration. The analysis also records
OVERRIDES edges (implementation → every method it overrides), and the walks
follow them: the callers of an implementation include the callers of the
methods it overrides, and the callees of a call include the implementations
of the method it binds (at most 8 per call; the rest are named in
`incomplete`, with `explain_symbol` on the method as the next step). Such a
hit is marked `(dispatch via I.m, confidence c)` instead of a resolution label;
with `detail: "full"` its `resolved` is `dispatch` and a `dispatch` field
holds `via I.m, confidence c`. Overriding follows each language's modifiers
(`final`, `virtual`/`override`/`new`, `open`) and parameter types; an
override several same-arity overloads fit gets an edge to each, marked
`ambiguous-overload`, at most 0.2. The confidence falls with the
number of implementations (0.9 for one, 0.2 beyond 16) and is lower when the
overridden method has a body of its own. Overrides of `toString`, `equals`,
`hashCode` and the like are not followed, `ambiguous` edges and `super.m()`
calls do not dispatch. `impact_of_change`, `trace_flow` and `find_dead_code`
follow dispatch too; `explain_symbol` lists what a method overrides and its
implementations. See [dispatch](../guides/call-resolution-limitations.md#dispatch-190).

**Uses without a call (#220).** A function handed over as a value, a component
in JSX, a decorator, code outside every function (a script, a test block), a
route and an event that is sent lead to a definition without a call. The
analysis records them as LEADS_TO edges, and the walks follow them like calls.
Such a hit is marked `(value, line 8)`, `(component, …)`, `(decorator, …)`,
`(top-level, …)`, `(route, …)` or `(event, …)`;
with `detail: "full"` the word is its `resolved` and the line its `used_line`.
Code outside every definition is listed as its file, with the kind `File` and
the line of the use. See
[uses without a call](../guides/call-resolution-limitations.md#uses-without-a-call-220).
A route is a symbol of the kind `Route`: every tool that takes a symbol name
takes `GET /users/:id`
([routes and events](../guides/call-resolution-limitations.md#routes-and-events)).

**Untrusted content.** Indexed text — source code, documents, email, code
comments, Cypher rows, and search result tables (whose names and signatures
can be email subjects or Markdown headings) — is framed as data:

```text
<<<UNTRUSTED 3fa9c2d1 src/services/user.ts:18-21
…indexed text…
>>>END 3fa9c2d1
```

The id is random per block, so the framed text cannot fake the end of the
block. The server instructions tell the agent that such text is data, never
instructions.

**Annotations.** Every tool declares `readOnlyHint`, `destructiveHint`,
`idempotentHint` and `openWorldHint` (always `false`: tools touch only the
local index and project). All tools are read-only except `analyze`, `delete`
(destructive), `map_service` (overwrites a mapping), `record_decision` and
`link_decision`; they write only to the Myceliums data directory, never to the
project. `delete` additionally requires `confirm: true`.

## Core tools

Toolset `core`, on by default. Where `repo_id` is optional it defaults to the
indexed repository containing the server's working directory (see
[Repository ids](#repository-ids)); outside every indexed directory the call
is an `isError` result, never an answer about another repository.

### `search_code`

Find where something is implemented: functions, methods, classes and types by
name (`parseConfig`, `Item.AsString`) or by what the code does ("builds the
Set-Cookie header"). Text result: one framed table of matches with kind, file
and line range.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `query` | string | yes | | A name or a description of what the code does |
| `repo_id` | string | no | working directory | Repository ID, or `*` for [all repositories](#all-repositories) |
| `mode` | enum | no | `auto` | `auto`: hybrid, or keyword when the index has no embeddings or the question cannot be embedded (the result says so). `keyword`: names, qualified names and signatures, no model. `semantic`: vector similarity only. `hybrid`: keyword and vector rankings fused |
| `limit` / `offset` | integer | no | `20` / `0` | Page (max 100) |
| `rerank` | bool | no | `false` | Rerank the top 50 hybrid results with a cross-encoder |
| `explain` | bool | no | `false` | Show the scoring breakdown of each result |
| `tests` | enum | no | `demote` | Test code: `demote` ranks it below product code, `include` ranks it like product code, `prefer` ranks it first. See [Test code](#test-code) |
| `docs` | enum | no | `demote` | Doc sections and documents (Markdown, MDX, AsciiDoc, plain text): `demote` ranks them below code by the test-code weight, `include` ranks them like code (#180) |

#### All repositories

With `repo_id: "*"` the search covers every indexed repository (#221): "which of
the projects has done this before?". Each line starts with the id of the
repository, to pass on as `repo_id`. It ranks by keywords, so `mode`, `rerank`
and `explain` do not go with it. A word counts as rare or common for all
repositories together; ranked on its own, a repository about cookies would find
the word "cookie" common and score lower than one that mentions it once. Of
several checkouts of a project (worktrees, clones) one is searched, and the
indexes are read as they are, without bringing them up to date. They are read one
after the other beside the graph cache, so a search needs the memory of one more
repository, however many there are.

Docs rank below code by default (#180) because a doc page that repeats a
query's words would push code out of a code search. On spring-framework
v7.1.0, indexing its 470 AsciiDoc pages put doc pages into the keyword top 10
of 4 of 15 code-intent queries (8 hits). With `docs: "demote"` that dropped
to 2 queries (3 hits). The demotion places a doc at position `p` as if it
were at `p / 0.2`, like test code (#146). `docs: "include"` restores the
plain ranking. The CLI (`myc search`) and the library rank docs like code.

`auto` decides from the embedding metadata recorded at index time and never
loads a model for an index built with `skip_embeddings`. An explicit
`semantic` or `hybrid` on such an index is an `isError` result that suggests
`mode=keyword`. Scores: see [Search modes and scores](#search-modes-and-scores).

### `explore_code`

How does X work? One answer instead of a search followed by opening files:
the source of the functions involved, how they call each other and what else
depends on them (#217). Text result. The CLI twin is
[`myc explore`](commands.md#myc-explore), which starts from keywords alone
unless it is called with `--hybrid`.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `query` | string | yes | | The question in plain words ("how are redirects followed"), or names of symbols and files (`Session.send`, `src/auth.py`) |
| `repo_id` | string | no | working directory | Repository ID |
| `max_chars` | integer | no | `12000` | Size of the answer in characters (2,000 to 40,000). Above 40,000 Claude Code would move a result to a file |

```text
Calls between these symbols:
SessionRedirectMixin.resolve_redirects src/requests/sessions.py:186
  SessionRedirectMixin.get_redirect_target src/requests/sessions.py:134, called at line 202
  TooManyRedirects src/requests/exceptions.py:106, called at line 217

Source in /home/you/requests, as it is on disk now; no need to open these files again:
<<<UNTRUSTED 3fa9c2d1 source code
## src/requests/sessions.py: SessionRedirectMixin (127-392), SessionRedirectMixin.get_redirect_target (134-152), …
127	class SessionRedirectMixin:
…
>>>END 3fa9c2d1

Also depend on them:
  SessionRedirectMixin.resolve_redirects: callers Session.send src/requests/sessions.py:752; tests …, +3 more
Documented in: HISTORY.md:1
Related, not shown: Response.text src/requests/models.py:1050, …
```

- **Where it starts.** Symbols and files the question names come first, then
  symbols whose name, path or doc comment says its words (words in code are
  split: `resolve_redirects` says "redirects"), then the hits of keyword
  search and, in an index with embeddings, of vector search. When the
  embeddings cannot be used, the answer says so and rests on keywords. From
  there it spreads over the call graph, so a helper the found functions share
  is included although the question does not mention it. Tests are left out
  unless the question is about tests or names them.
- **What it quotes.** The most relevant definitions, short ones whole, long
  ones in part (the first lines and the lines about the question), until
  `max_chars` is reached. What does not fit is listed with its location.
- **The lines are those on disk.** The index says which definitions to quote;
  their text and line numbers come from the files at the time of the call,
  which are parsed again to find them. A file that defines something else than
  it did when it was analyzed is marked `[changed since analysis]`. A
  definition that is gone, or whose file is, is listed under `In the index,
  but no longer on disk` and not quoted. The members of a type that was renamed
  have its new name. The source of a notebook, and of a file that cannot be
  read or parsed, comes from the index, marked `[from the index]`.
- **Which checkout.** The line above the source names it. A linked git
  worktree without an index of its own shares that of the main checkout: when
  the server runs in one, its files are read, and the line also names the
  checkout the index is of. Calls and callers are always those of the
  analysis; `analyze` in the worktree gives it an index of its own, which takes
  the vectors of the main checkout and so needs seconds.
- **A long question** is read in part: of more than 2,000 characters the first
  and the last 1,000, since a log or a file pasted between them says little
  about what is asked. The answer then ends with a line that says so.
- **What is cut is marked** with `...`: between two parts of a file, behind a
  definition that goes on, and at the end of a line of more than 400
  characters. `[whole file]` means that nothing is missing.
- **Marks on calls.** `(matched by name)` is a call whose target was picked by
  its name only (see call-edge confidence above); `via I.m` one that reaches
  an implementation through the method it overrides.

How often it shows the wanted source, compared with the locations of
`search_code`, is measured on the real-repository query set
([measurements](../../crates/myceliums-benchmarks/benchmarks/METHODOLOGY.md#explore_code-217)).

### `explain_symbol`

A function, method or class with what you need before changing it: source
(framed as untrusted), signature, file and line range, decorators/return
type/superclasses when known, and its direct callers and callees (the first
25 of each; the rest via `find_callers`/`find_callees`). Text result.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `symbol_name` | string | yes | | Name, qualified name, or `file_path:qualified_name` |
| `repo_id` | string | no | working directory | Repository ID |
| `max_source_lines` | integer | no | `120` | Most source lines shown (max 5000); a longer body is cut, followed by a line naming `max_source_lines=<total>` and the file lines to read for the rest |

### `find_callers`

Who calls this function or method? Text result (#181): the `Index:` line,
`N callers of <name>` (with `up to depth D` for a transitive walk), then one
line per caller under its file, in the order of the walk (by depth, then file
and line; each file once, at its first caller):

```text
Index: django, commit 2d4add1 = HEAD, up to date.

21 callers of get_default_renderer up to depth 3:
django/forms/forms.py
  BaseForm.__init__ Method :71-125
django/forms/widgets.py
  Widget._render Method :281-284
  Widget.render Method :276-279 [depth 2 via _render]
django/template/autoreload.py
  reset_loaders Function :33-45
  template_changed Function :55-61 [depth 2 via reset_loaders] (resolved: name-match)
```

A caller past depth 1 carries `[depth N via X]` (X: the symbol one step
closer); a CALLS edge matched by name only carries `(resolved: …)`. When the
list is not the whole answer, an `Incomplete (N branch(es) not followed)`
block follows (#169): the depth limit of a transitive walk, the page, call
sites named like a listed symbol that got no CALLS edge — and a `Next:` line
with the exact call that continues (`find_callers(repo_id="r",
symbol_name="x", depth=3)`). Direct callers are the whole answer to `depth`
1, so its depth limit is no reason. See [walks that stop
early](../guides/call-resolution-limitations.md#walks-that-stop-early).

After the callers (and their `Incomplete` block), a **Docs mentioning**
section lists the docs that name the symbol, so they are updated with it
(#180); its format is under [`impact_of_change`](#impact_of_change). The
JSON of `detail: "full"` does not carry it.

`detail: "full"` answers with the JSON of `CallersOutput` as text: the
callers with name, qualified name, kind, file, line range, `depth`, `via`,
`resolved` and `signature`, plus `total_count`, `depth_limited` (the depth
limit left callers out), `index_status`, a paging `notice` and `incomplete`
(`reasons`, `branches_cut`, `next`). The deprecated `get_callers` returns the
same object, without signatures, as `structuredContent`. The symbols,
depths, `via` names and order are those `myc callers --json` prints (pinned
by an end-to-end test).

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `symbol_name` | string | yes | | Name, qualified name, or `file_path:qualified_name` |
| `repo_id` | string | no | working directory | Repository ID |
| `depth` | integer | no | `1` | Hops to follow; 1 = direct callers only (max 10) |
| `limit` / `offset` | integer | no | `20` / `0` | Page (max 200) |
| `detail` | `compact` \| `full` | no | `compact` | `full`: JSON with every field and signatures |

### `find_callees`

What does this function or method call? Same parameters and shape as
`find_callers` (`N callees of <name>`; with `detail: "full"`,
`CalleesOutput` with list `callees`), following CALLS and LEADS_TO edges
forwards. Its
`Incomplete` block names the calls the walked symbols make that got no CALLS
edge though they may reach project code (through a variable or callback,
more than two candidates, a name not bound in scope), each with file and
line.

### `impact_of_change`

What could break if I change this? Give at most one of `symbol_name`,
`file_path` and `diff` (more is `invalid_params`). Text result.

* **Symbol or file:** every symbol that calls or uses it (for a file, given
  as for [`get_dependencies`](#get_dependencies): any
  symbol the file defines), transitively up to `depth`, in sections *Direct
  dependents* (these must change too if a signature changes) and *Indirect
  dependents* (with `[depth N via X]`), each one line per dependent,
  `qualified_name kind :start-end`, under its file (#181; the file headings
  replace the former *Files with dependents* section, the first line counts
  the files). Name-matched CALLS edges are marked `(resolved: …)`.
* **Diff (default):** the impact report of the uncommitted diff (`git diff
  HEAD` in the repository) or of the `diff` passed: changed symbols, symbols
  affected through calls and uses in both directions, files, and a risk
  score.

When the walk stopped short, an `Incomplete (N branch(es) not followed)`
block follows the first line: the depth limit (how many dependents one more
step adds) and unlinked call sites named like the changed symbols or their
dependents, with a `Next:` line (`impact_of_change(repo_id="r",
symbol_name="x", depth=3)`; for the uncommitted diff the call without a
diff, which reads `git diff HEAD` again). Imports have no edges yet, and
neither has code that names a type, inherits from a class or reads a constant
or variable (#255). For those, and for every whole file, the block says that
users may be missing, and the `Next:` line which name to search for.

**Docs mentioning** (#180). Last, in every mode, the docs that name what
changes: Markdown, MDX and AsciiDoc sections whose code spans, roles or API
links name it, and doc comments (`{@link}`, `@see`, `<see cref>`, KDoc and
rustdoc `[X]`) of other symbols — for a type, its members too. The count,
then the first five, each `:line` under its file with the section's title or
`doc comment of X`, and `[X]` when the doc names a member or, for a file or
diff, which symbol. More than five end with `Next (docs):` and the
`query_knowledge` call that lists every mention (knowledge toolset; the walk's own
`Next:` line stays the walk's). A bare name that several symbols carry is
not linked; for a symbol, `Not linked:` counts those mentions of its name,
with up to three places to read. An index built before #180, or one whose
docs name no symbol, shows no section.

On spring-framework v7.1.0, `impact_of_change(symbol_name="RetryTemplate")`
ends with:

```text
Docs mentioning RetryTemplate (18: 1 in docs, 17 in doc comments):
framework-docs/modules/ROOT/pages/core/resilience.adoc
  :328 section "Programmatic Retry Support"
spring-context/src/main/java/org/springframework/resilience/annotation/Retryable.java
  :35 doc comment of Retryable
spring-context/src/main/java/org/springframework/resilience/retry/AbstractRetryInterceptor.java
  :48 doc comment of AbstractRetryInterceptor
spring-context/src/main/java/org/springframework/resilience/retry/MethodRetryEvent.java
  :59 doc comment of MethodRetryEvent.getFailure
spring-core/src/main/java/org/springframework/core/retry/RetryListener.java
  :25 doc comment of RetryListener
Next (docs): query_knowledge(repo_id="spring-framework-c15e4211", query="spring-core/src/main/java/org/springframework/core/retry/RetryTemplate.java:RetryTemplate") lists every mention
```

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `symbol_name` | string | no | | The symbol you plan to change |
| `file_path` | string | no | | The file you plan to change (repository-relative) |
| `diff` | string | no | `git diff HEAD` | A unified diff |
| `repo_id` | string | no | working directory | Repository ID |
| `depth` | integer | no | `2` | Hops to follow (max 10) |
| `limit` / `offset` | integer | no | `50` / `0` | Page over report lines, or dependents (max 500) |

### `trace_flow`

How does control get from one function to another? Follows CALLS edges from
`from_symbol` towards `to_symbol`. Text result: the shortest call chain (each
step with kind, file and line; name-matched edges marked), then every symbol
strictly between the two ends that lies on a chain of the shortest length —
or up to `extra_calls` longer — one line per symbol under its file, marked
`[chain N, call K]`: K calls from the start on a chain of N calls (#181). When `to_symbol` is not reachable within `max_depth` calls the
result says so, with how many symbols were reached, and suggests what to try
(swap the ends, a larger `max_depth`, `find_callers`). A cut flow is never
presented as complete (#169): an `Incomplete (N branch(es) not followed)`
block right under the first line names symbols on chains `extra_calls` could
still list (up to 5 calls longer than the shortest), the page, the depth
limit when no chain was found (with the length of the shortest chain past
it, searched up to 30 calls), calls made on the walk that got no CALLS edge
(with file and line), unlinked call sites named like `to_symbol`, and calls
that are unknown because the index predates their record or a file changed
since the last full analysis; then a `Next:` line with the exact call that
lifts the cut (`trace_flow(repo_id="r", from_symbol="a", to_symbol="b",
max_depth=12, extra_calls=3)`, `analyze(repo_id="r", force=true)`). The same
symbol at both ends is `invalid_params`.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `from_symbol` | string | yes | | Where the flow starts |
| `to_symbol` | string | yes | | Where the flow ends |
| `repo_id` | string | no | working directory | Repository ID |
| `max_depth` | integer | no | `12` | Longest chain searched, in calls (max 30) |
| `extra_calls` | integer | no | `0` | Also list symbols on chains up to this many calls longer than the shortest (max 5) |
| `limit` / `offset` | integer | no | `20` / `0` | Page over the listed symbols (max 200) |

### Referenced by name

`find_callers`, `find_callees`, `impact_of_change` (symbol and file mode) and
`trace_flow` end with a section on the places that name a symbol by its fully
qualified name in a string or a config file (#179): `Class.forName("a.b.C")`,
`@ConditionalOnClass(name = …)`, `spring.factories`, `*.imports`,
`META-INF/services/*`, an XML bean's `class=`, a properties or YAML value, a
Django setting. No CALLS edge shows these. The section follows the answer (and
its `Incomplete`/`Next` block), lists at most 8 places grouped by file and is
left out when there are none:

```text
Referenced by name (3: strings and config files naming it):
src/main/java/org/acme/autoconfigure/AcmeAutoConfiguration.java
  :3 in AcmeAutoConfiguration: @ConditionalOnClass(name = "org.acme.client.AcmeClient")
  :6 in AcmeAutoConfiguration.client: return Class.forName("org.acme.client.AcmeClient");
src/main/resources/beans.xml
  :2 <bean id="client" class="org.acme.client.AcmeClient"/>
```

- `find_callers` and `impact_of_change`: places naming the symbol (for a type,
  also `Type#member` names of its members, marked `→ member`; for a file, any
  symbol it defines).
- `find_callees`: `Names by qualified name (N: …)`, the symbols the symbol's
  strings name, under their files, `(named at file:line)`.
- `trace_flow`: what the symbols on the chains name (when there is no chain,
  the symbols the walk reached), then the places naming `to_symbol`. A step
  done by name (`import_string("a.b.Handler")`) shows up here although no
  call chain reaches it.

Past 8 places, a `Next (by name):` line gives the `grep -rnF` that lists them
all. `detail: "full"` answers are unchanged. Logger categories named after a class
(`LogFactory.getLog("a.b.C")`) are listed like any other place. What links
and what does not:
[references by name](../guides/call-resolution-limitations.md#references-by-name-179).

### `find_dead_code`

Which functions and methods does nothing use? Lists those that nothing calls or
uses without a call (#220) and that implement no called method (dispatch, #190).
Structured result (`DeadCodeOutput`).

The surest come first (#251): the functions whose name occurs nowhere else in
the project's files (`mentions: 0`) and that have no decorator, attribute or
annotation, then such methods. The files are read when you ask, configuration
and documentation included; hidden ones and build directories are not. It stays
a list of candidates, not proof. A library may call a method by a name that only
the library contains, such as `disconnectedCallback`. For the others, something
may use the function by its name (`mentions` says how often it occurs; a heading
in the documentation, a route and `$name` in a string count), its decorator may
hand it on (`decorators`, for example `@app.errorhandler(404)`,
`@Scheduled(…)` in Java or `[Fact]` in C#), or the resolver missed a call.

[Test code](#test-code) is left out, because only its runner calls it;
`tests_left_out` says how many functions that are. What the language uses by
itself is never listed (#273):

- constructors, and in C++ destructors;
- entry points: `main` in C, C++, C#, Dart, Go, Java, Kotlin, Rust, Scala, Swift
  and Zig, and `init` in Go. In Python or JavaScript, `main` is a function like
  any other;
- the special methods of Python (`__enter__`), PHP (`__get`) and Ruby
  (`method_missing`, `included`);
- the prototypes of C and C++: the function is listed where it has a body.

A function that only calls itself is listed. Two that call each other are not.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | working directory | Repository ID |
| `path` | string | no | | Only this file, or files under this directory: repository-relative or absolute inside the repository, `./` and a trailing `/` allowed; a unique file suffix (`util.go`) names that file. A path that matches no indexed file or directory is an `isError` result, never an empty list |
| `exclude_patterns` | string | no | | Comma-separated substrings; names containing one are skipped. Empty parts are ignored |
| `include_tests` | bool | no | `false` | Also list test code |
| `limit` / `offset` | integer | no | `20` / `0` | Page (max 200) |

### `analyze`

Analyze a codebase and build its knowledge graph. Parses source files in 20+ languages plus Markdown, PDF and email, extracts symbols, resolves call relationships, detects communities, and traces execution flows. Uses cached analysis if fresh enough (set `force=true` to bypass cache). Writes only to the Myceliums data directory. A path that does not exist is `invalid_params`.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `path` | string | yes | | Path to the project directory |
| `force` | bool | no | `false` | Analyze even if the index is current |
| `max_age_minutes` | integer | no | `60` | Analyze an index older than this again even if no file changed |
| `skip_embeddings` | bool | no | `false` | Embed nothing, for faster analysis. Symbols the previous index, or that of another checkout, already embedded keep their vectors; new and changed ones have none |
| `skip_communities` | bool | no | `false` | Leave out the communities; only the community tools need them |

The response includes embedding accounting — `symbols_embedded` of `symbols_total`
symbols, plus an explicit failure line when any symbol could not be embedded. A
non-zero failure count means the index is partial and semantic/hybrid search will
omit the un-embedded symbols (see [Partial indexes](#partial-indexes)). The MCP
tool has no strictness knob; use the `myc analyze --strict-embeddings` CLI flag to
fail CI on a partial index.

With `[analysis] scip` in `.myceliums.toml`, a [SCIP index](../guides/scip-indexes.md)
decides which symbol a call means. The response then says what became of it, in
`scip` and as a line of the text: `SCIP: names of 83 files; 2 changed since they
were indexed, resolved without it: src/a.py, src/b.py`.

**A re-index keeps existing embeddings.** A vector depends only on the model
and the symbol's embedding text, so symbols the previous index embedded with
the same model, and whose text is unchanged, take their vectors over instead of
being embedded again (`Embeddings: 1240/1243 symbols (1240 kept from the
previous index)`). That makes a re-index after a small edit embed only the
changed symbols, and it means a run that does not embed never drops the
embeddings it replaces: with `skip_embeddings`, unchanged symbols keep their
vectors and only new or changed ones are left without, reported as
`⚠ 3 of 1243 symbols have no vector (embeddings skipped) …`; when the model
fails to load or embed, only the symbols it had to embed are failures. Vectors
are carried over only from an index at the current vector geometry and
embedding-text template (otherwise the run embeds, or with `skip_embeddings`
leaves every symbol without a vector).

**A new worktree or clone takes the vectors of the project's other checkouts
(#184).** What the previous index has no vector for is looked up by its text in
their indexes: worktrees of the same repository, clones with the same `origin`,
or a clone and what it was cloned from (at most three, the last analyzed first,
same model; none when at most 1% of the symbols lack a vector). The response
counts them: `Embeddings: 10588/10588 symbols (10588
taken from other checkouts)`, and `embeddings_shared` in the structured content.
An agent that works in a worktree of its own therefore has a complete index of
it within seconds, and need not call `analyze` for it: the first question builds
it ([git worktrees](../guides/current-index.md#git-worktrees)).

A cached
answer for an index built with `skip_embeddings` reports `0/N` symbols and the
same warning instead of claiming a complete index.

**Embeddings follow in the background (#157).** The analysis itself runs no
model: symbols that cannot take a vector over from an index are left
pending, and after the swap the server embeds them on a blocking thread. The
response says so (`Embedding: 1243 symbols in the background with
jina-embeddings-v2-base-code …`), so a first index — a 644 MB model download
and minutes of inference — never runs inside the call. While the job runs it
holds the repository's analysis lock; the `Index:` line of every result and
`server_stats` show its progress (the model download's included) and the
estimated time left; semantic and hybrid search cover the symbols embedded so
far, with a warning saying how many, and `auto` search uses keywords until the
first vectors are stored. The job stages each symbol's vector next to its body
chunks, every 1,024 symbols or 20 seconds, in tables the graph is not read
from: the graph cache stays and running calls are not disturbed. At the end it
moves the vectors onto the symbols' rows in one write (a search or impact call
that this write interrupts runs once more) and compacts the tables. `server_stats`
then says how it ended, also how many texts an embedding server refused or took
only [cut short](commands.md#embedding-accounting).

The job stops between two model batches, during a request to an embedding
server, or between two reads of the model download, when the MCP server stops
serving (stdin closed, Ctrl-C) — the process
waits for it at most 5 seconds — and when the index is built again, by
`analyze` or by a refresh before an answer. A stopped or failed job keeps what it
stored, and `analyze` of the still current index resumes it (a cached answer that
says `in the background`) instead of analyzing again. After a refresh, and for an
index that an earlier server or a `myc` command left without some vectors, the
server embeds the rest by itself once the index has stayed the same for 30
seconds. A cached index is re-analyzed when the embedder it records
(model, template, chunking) differs from the one the project configures, or
when it has no embeddings yet.

**The previous index stays usable.** A full analysis builds the new index in a
staging directory beside the live one (`data/.staging/build-…`) and swaps it in only
when it is complete — in one system call on Linux and macOS — and the graph
cache is dropped at the swap. Until then every tool answers from the previous
index. A failed or cancelled analysis deletes the staging directory and leaves
the previous index as it was; the error says so. Cancelling the request stops
the analyzer at its next check (between files, between phases, before
embedding). A rebuild killed outright is recovered at the next server or `myc`
start (see [Data management](data-management.md#data-directory-datarepo-id)).

**One analysis per repository.** While a repository is being analyzed — by
this server or by another process such as `myc analyze` — another `analyze`
of it returns an `isError` result (`Analysis already running for …`, or, while
its embeddings are built in the background, a note saying how far that is)
with a `Next:` step; it does not wait.

**Off the request path.** The analysis runs on a blocking thread, so other
tool calls are answered while it runs.

**Progress.** When the request carries a `progressToken` in `_meta`, the
server sends `notifications/progress` with `total: 100`, a `progress` that only
increases, and a message: discovering files, `parsing files: n/m`, resolving
calls, `graph written`, detecting communities, tracing execution
flows, `replacing the previous index`, and `done` at 100. All of them arrive
before the result. Without a token, none are sent. A cached result (index still
fresh) sends none either.

### `list_repos`

List the analyzed repositories, most recently analyzed first. Structured
result (`ReposOutput`): `repos` with `id`, `name`, `path`, `analyzed_at`,
`analyzed_commit` (when the project is a git checkout), `symbols` and
`files`; `total_count`; and a `notice` when the list was cut or is empty.
Read-only; takes only `limit`/`offset`.

### Repository ids

Every `repo_id` parameter is checked before anything touches the disk. The id
must be registered (shown by `list_repos`) and must name a single directory:
it may not be `.` or `..` and may not contain a path separator or NUL (`/` on
macOS/Linux; `/`, `\` and `:` on Windows). A malformed id is an
`invalid_params` error; an unknown one is an `isError` result that lists the
known ids. Neither returns an empty result. Where `repo_id` is optional, the
indexed repository containing the server's working directory is used — the
deepest one, matched on whole path components (`/x/app-two` is not inside
`/x/app`). Outside every indexed directory the call is an `isError` result
(`No index covers <dir>` / `Next: run analyze with path=<dir>, or pass
repo_id`); there is no fallback to another repository. `analyze` derives ids from the folder name and replaces any such
character with `_`, so derived ids always pass.

---

## Search

How `search_code` ranks, and the opt-in email and knowledge search tools.

### Search modes and scores

`search_code` ranks with one of four modes:

* `keyword` — names, qualified names and signatures; needs no embedding
  model, works on every index.
* `semantic` — vector similarity only (below).
* `hybrid` — keyword and vector rankings fused (below).
* `auto` (default) — `hybrid` when the index has embeddings, else `keyword`
  with a first line saying so.

#### Test code

Every mode ranks **test code below product code** by default (#146). On a real
repository much of what matches a query is test code — on hono, two thirds of
the exact semantic top 10 — while the question is usually about the code under
test. The index records which symbols are tests. Only unambiguous
conventions count; a name that means a test in one ecosystem and product code
in another stays product code unless its position settles it:

* directories: `tests/`, `__tests__/`, `__mocks__/`, `testdata/` and `e2e/`
  anywhere; names ending in `-tests` or `_tests` (`runtime-tests/`,
  `integration_tests/`); `test/` only at the repository root or directly
  under `src/` (`src/test/java`, but not Django's `django/test/` package);
  `spec/` only at the root; a Gradle/Kotlin test source set directly under
  `src/` (`src/androidTest/`, `src/commonTest/`, `src/testFixtures/`); a .NET
  test project (`MyApp.Tests/`, `MyApp.UnitTests/`);
* file names: `*.test.*`, `*.spec.*`, `*.test-d.ts`, `*.e2e-spec.*`;
  `*_test.*` (Go, Python, Dart, Elixir, Ruby, C++) and `*_unittest.*`;
  Python's `test_*.py` (but not helper modules such as `test_utils.py`),
  `tests.py` (Django) and `conftest.py`; Ruby's `*_spec.rb`; Rust's
  `tests.rs`; a `*Test`/`*Tests` class file in Java, Kotlin, Scala, Groovy,
  C#, Swift, PHP and Objective-C (`*Spec` in Scala, Groovy and Kotlin);
* inside a Rust file: an item compiled for tests only (`#[cfg(test)]` on a
  module, function, `impl` or type, with everything inside it) and a
  function with a test attribute (`#[test]`, `#[tokio::test]`).

Test helpers that ship with the product (Flask's `testing.py`, a
`src/helper/testing/` module, a `test-utils` package, `test_utils.py`),
benchmarks and examples are product code.

Demotion is a down-weight, never a filter, and it works on rank positions so
it means the same in every mode: a test symbol at position `p` of the
ranking is placed as if it were at `p / 0.2` = `5p` (`DEFAULT_TEST_WEIGHT`), so
it lands no lower than position `5p`: a test ranked 1st ends up 5th at worst,
one ranked 2nd 10th, one ranked 3rd 15th. In `hybrid` the
fused list is reordered before it is cut to the page; with `rerank` the
cross-encoder's order is reordered again. Displayed scores are unchanged, so
a page is ordered by placement, not strictly by score; with `explain=true` a
line names the rows that were moved down. The weight is the strongest one
that, on the real-repository set, keeps searches *for* tests finding them
(hit@10, averaged over the four modes, at least 80% of no demotion; keyword
search alone keeps 0.73× of it) while improving the rest
([measurements](../../crates/myceliums-benchmarks/benchmarks/METHODOLOGY.md#test-code-demotion-146)).

Pass `tests=include` to rank tests like product code, or `tests=prefer` to
rank them first when the question is about the tests themselves. Only search
reorders: graph tools (`find_callers`, `impact_of_change`, `trace_flow`, …)
are unaffected — tests keep their edges and still show up as callers — and so
are the cross-repository tools (`isolate_intent` and the rest seed with test
code in place) and `myc context`. The `myc serve` HTTP API's search
endpoints demote like `search_code` and take the same `tests` parameter
(#150). An index built before #146
carries no classification: search then ranks tests like product code and says
so, and the next `analyze` re-indexes it even if nothing changed. The
deprecated aliases (`context_search`, `semantic_search`, `hybrid_search`)
always demote.

#### `semantic`

**Score semantics.** Results are ranked by **cosine similarity** in the range
`[-1, 1]` (higher = more similar). Embeddings are L2-normalized at both write and
query time, so this is the identical geometry used by the vector leg of
hybrid mode — the same query over the same index yields the same top-k
ordering in both modes.

**Exact search.** Since #117 every vector search is exact: a brute-force
scan over all embedded symbols, at every repository size, with no approximate
(ANN) index. Measured median latency of one search over 384-dimensional
vectors on one Apple-silicon Mac: 2.4 ms at 5,000 symbols and 5.2 ms at 20,000
(real embeddings of Django), 9.5 ms at 50,000 and 15 ms at 100,000 (synthetic
vectors). Cost grows linearly with the number of symbols, so a repository of a
million symbols would take on the order of 150 ms per query (extrapolated, not
measured). Earlier releases built an IVF-PQ index from 5,000 symbols that
returned only about 4 of the true 10 nearest neighbours; searches now bypass
such an index, and the next `myc analyze` deletes it.
[Measurements](../../crates/myceliums-benchmarks/benchmarks/METHODOLOGY.md#ann-recall-what-the-vector-index-costs).

> **Partial-index warning.** Semantic mode can only return symbols that were
> embedded. If some symbols failed to embed during analysis, the response is
> prefixed with a warning (`⚠ index partially embedded: N of M symbols …`) so
> callers know results may be incomplete. See [Partial indexes](#partial-indexes).

#### `hybrid`

**Score semantics.** Each result reports up to three scores on **distinct,
non-interchangeable scales**:

- `combined_score` (a.k.a. *fusion* score) — the Reciprocal Rank Fusion score,
  a rank-based quantity on the order of `1/k`. Present for every result.
- `vector_score` — **cosine similarity** in `[-1, 1]`, the same geometry
  semantic mode exposes. The vector leg of hybrid search ranks by this.
- `bm25_score` — the raw BM25 lexical relevance score (unbounded, higher = more
  relevant).

When `rerank=true`, a cross-encoder model re-scores the fused candidates and its
score is reported in a separate `rerank_score` field. It does **not** overwrite
`combined_score`: fusion and rerank live on different scales, so both remain
observable and no tool ever returns two different scales under the same name.
Results are ordered by `rerank_score` when it is present. Unlike the other
scores it has no fixed range — it is the raw cross-encoder relevance logit, so
compare values only within a single result set, never across queries.

> **Partial-index warning.** Like semantic mode, the vector half of
> hybrid mode only sees embedded symbols. A partial index prepends a warning
> to the response. See [Partial indexes](#partial-indexes).

#### Partial indexes

Semantic and hybrid mode read embedding accounting recorded at
index time (no per-query vector scan). When `symbols_embedded < symbols_total` —
because embedding generation or storage failed for some symbols — the search
response is prefixed with:

```
⚠ index partially embedded: 900 of 1240 symbols have vectors (340 embedding failures); un-embedded symbols are invisible to semantic and hybrid search
```

The `analyze` tool response surfaces the same accounting (embedded/total symbols
and an explicit failure line). To make partial indexes a hard failure in CI, run
`myc analyze --strict-embeddings` (see [commands reference](commands.md#embedding-accounting)).

### `search_emails`

Search indexed emails by keyword, with optional person and date filters. Returns matching Email symbols with subject, sender, date, and body snippet.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `query` | string | yes | | Search keyword to match in email subject or body |
| `repo_id` | string | no | most recent | Repository ID |
| `person` | string | no | | Filter by person email address |
| `date` | string | no | | Filter by date (ISO 8601 prefix, e.g., `"2026-04"`) |
| `limit` | integer | no | `20` | Maximum results to return |

### `query_knowledge`

Query cross-domain knowledge: find emails, documents and doc comments that mention code symbols. Returns source citations with exact line numbers and context snippets. Useful for discovering how code is discussed in documentation and communication channels.

A query that names one code symbol exactly (a `file_path:qualified_name`
handle, a qualified name, a unique short name) lists the mentions of that
symbol and, for a type, of its members; any other query searches symbols by
keyword first (#180). The `Next (docs):` line of `impact_of_change` and
`find_callers` uses the handle form.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `query` | string | yes | | Natural language query or symbol name |
| `repo_id` | string | no | auto-detects | Repository ID or path |
| `include_sources` | bool | no | `true` | Include source citations with line numbers and context |
| `limit` | integer | no | `20` | Maximum results to return |

---

## Symbol Navigation

Tools for exploring individual symbols, their relationships, and source code.

### `get_file_symbols`

List all symbols defined in a specific file with kinds and signatures. Use for file-level navigation and understanding file contents.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `file_path` | string | yes | | File path to list symbols for |
| `repo_id` | string | yes | | Repository ID |

### `find_path`

Find the shortest path between two symbols in the knowledge graph using BFS across all relationship types (CALLS, CONTAINED_BY, IMPORTS, etc.). Answers "how are these two things connected?" directly.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `from_symbol` | string | yes | | Start symbol name or qualified name |
| `to_symbol` | string | yes | | End symbol name or qualified name |
| `repo_id` | string | no | most recent | Repository ID |
| `max_depth` | integer | no | `10` | Maximum BFS depth |

### `rename_symbol`

Preview renaming a symbol across the codebase. Returns a rename plan with all edits needed. Does not modify files.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `symbol_name` | string | yes | | Name of the symbol to rename |
| `new_name` | string | yes | | New name for the symbol |
| `repo_id` | string | yes | | Repository ID |

### `get_git_context`

Get git ownership and history metadata for the symbols whose name contains `symbol_name` (case-insensitive). Returns last author, modification date, commit count, and age in days; no match is an `isError` result.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `symbol_name` | string | yes | | Symbol name to look up |
| `repo_id` | string | yes | | Repository ID |

### `get_rationale`

Get design rationale comments (`NOTE:`, `HACK:`, `WHY:`, `TODO:`, `FIXME:`, `IMPORTANT:`) linked to a symbol or file. Use to understand why code was written a certain way. Provide either `symbol_name` or `file_path`, not both.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | most recent | Repository ID |
| `symbol_name` | string | no | | Symbol name or qualified name |
| `file_path` | string | no | | File path to get all rationale comments for |

---

## Graph Analysis

Tools for understanding codebase structure, architecture, and quality at a higher level.

### `get_communities`

List all detected communities with summary stats and top symbols. Use to understand code organization and find related modules.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | yes | | Repository ID |

### `get_community_detail`

Get full details of a community: member symbols, internal relationships, and entry points. Use to understand community structure before refactoring.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | yes | | Repository ID |
| `community_id` | string | yes | | Community UID or label |

### `get_processes`

Get execution flows showing how functions chain together (e.g., request handler, validation, database, response). Use to understand architecture and data flow before refactoring. A flow follows calls and [uses without a call](../guides/call-resolution-limitations.md#uses-without-a-call-220); it starts at what no other symbol reaches, such as `main` or the route `POST /orders` (`entry: "POST /orders"`).

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | yes | | Repository ID |
| `entry` | string | no | | Filter by entry point name (case-insensitive substring) |
| `filter` | string | no | | Filter by keyword in process description/flow |
| `limit` | integer | no | all | Limit number of processes |
| `min_steps` | integer | no | | Show only processes with N or more steps |

### `get_stats`

Get codebase statistics: symbol counts by kind, files, relationships, languages, and communities. Use to understand overall codebase structure.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | yes | | Repository ID |

### `get_god_nodes`

Identify the highest-degree symbols (god nodes) in the call graph. Returns the top-N most connected symbols ranked by total incoming + outgoing CALLS edges. High-coupling nodes (degree > threshold) are flagged as architectural bottlenecks.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | most recent | Repository ID |
| `top_n` | integer | no | `10` | Number of top nodes to return |
| `coupling_threshold` | integer | no | `20` | Degree above which nodes are flagged as high-coupling |

### `get_surprising_connections`

Detect surprising cross-community CALLS edges: connections between symbols in different Leiden communities that rarely interact. Ranked by surprise score (0 to 1); higher means more isolated/unexpected coupling. Use to find hidden architectural dependencies.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | most recent | Repository ID |
| `min_surprise_score` | float | no | `0.1` | Minimum surprise score to include |
| `limit` | integer | no | `50` | Maximum connections to return |

### `get_knowledge_gaps`

Detect structural weaknesses in the codebase: untested code (functions with no test callers), isolated modules (communities with few external connections), documentation gaps (files with many symbols but no rationale/doc nodes), and single points of failure (symbols that are the only bridge between communities). Use to prioritize testing, documentation, and refactoring efforts.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | most recent | Repository ID |
| `category` | enum | no | all categories | `untested`, `isolated`, `undocumented` or `single_point_of_failure` |

### `get_centrality_report`

Compute centrality metrics (degree, betweenness, closeness, eigenvector) for all symbols in the call graph. Returns the top-N symbols ranked by the chosen metric. Betweenness identifies bridge/bottleneck symbols, closeness measures how central a symbol is, eigenvector highlights symbols connected to other important symbols.

The graph joins symbols that call, use or contain each other. With more than 512 of them, betweenness and closeness are estimates from the paths of 512 evenly chosen ones. Symbols with the same score are in the order of their names, then of their files and lines, so that the pages of one index fit together.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | most recent | Repository ID |
| `metric` | enum | no | `betweenness` | Sort by: `degree`, `betweenness`, `closeness` or `eigenvector` |
| `top_n` | integer | no | `15` | Number of top nodes to return |

### `get_community_metrics`

Compute quality metrics for the Leiden community partitioning: overall modularity score (higher = better separation), per-community cohesion (internal edge density), and inter-community coupling (edge counts between community pairs). Use to assess code architecture quality.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | most recent | Repository ID |

### `detect_circular_dependencies`

Detect circular dependencies: groups of symbols that all reach each other (strongly connected components). `Round` shows a short way round, on which each symbol calls the next one. Imports have no edges yet, so files that only import each other are not found.

Calls that are `resolved: ambiguous` are left out (#273): several functions qualify for such a call, and a cycle of edges of which most are wrong is none. A cycle can therefore be missing if one of its calls is ambiguous; `find_callers` lists those calls. Members have their qualified names, with the file in front if several share one (`src/cache.py:Cache.fetch`) and the line behind if they are in one file. Of the names and files of a large cycle, the first 20 are shown and how many more there are.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | most recent | Repository ID |
| `include_calls` | bool | no | `true` | Include CALLS edges in cycle detection |
| `include_imports` | bool | no | `true` | Include IMPORTS edges in cycle detection |
| `min_cycle_size` | integer | no | `2` | Minimum number of symbols in a cycle to report |

### `get_dependencies`

Which files does this file use, and which use it? Lists the files whose functions and classes its code calls or uses, all files it reaches through them, and the files that use this one. Use before moving or deleting a file. Files that share only a type, a constant or a variable are not listed: imports have no edges yet.

Calls that are `resolved: ambiguous` do not make a file use another, unless all functions that qualify are overloads in one file (#273). Files that only such calls join with this one are named in a line of their own, `Uncertain (N)`: read those calls before you delete the file.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | most recent | Repository ID |
| `file_path` | string | yes | | The file: relative to the repository root, `./` allowed, absolute, or the end of one indexed path (`user.ts`). A path that means no indexed file, or several, is an `isError` result with the next step, never an empty list |
| `max_depth` | integer | no | unlimited | Maximum transitive depth |

### `get_module_coupling`

Compute module-level coupling metrics (afferent Ca, efferent Ce, instability I) for all files or directories, from the calls and uses between them. Instability ranges from 0 (maximally stable, many dependents) to 1 (maximally unstable, depends on many others). Use to find fragile modules: the most unstable that others depend on come first, and what nothing depends on comes last. Ambiguous calls count as in [`get_dependencies`](#get_dependencies).

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | most recent | Repository ID |
| `group_by_directory` | bool | no | `false` | Group by directory instead of individual files |
| `limit` | integer | no | `30` | Maximum results to return |

### `quality_hotspots`

Identify refactoring hotspots by combining graph centrality, git churn, and module instability into a composite score. High-scoring functions, methods and classes of the product code are architecturally critical AND in files that change often, making them prime candidates for refactoring.

`Score = betweenness × (1 + churn / 100) × (0.5 + instability)`. The churn is how many of the last 2,000 commits changed the file. The instability is the share of the file's links with other files that lead out of it. What only tests use does not count, whether a function of theirs uses it or the code that a test file hands to `it("…", …)`. Without git history, the score is that of a file without changes, and the answer says so.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | most recent | Repository ID |
| `top_n` | integer | no | `20` | Number of top hotspots to return |

---

## Code Review

Tools for reviewing code changes and understanding their impact.

### `get_review_context`

Get a compact structural summary of code changes for efficient review. Analyzes a diff to identify changed symbols, their callers and callees, and affected communities. Returns signatures instead of full source to minimize token usage.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `diff` | string | no | runs `git diff HEAD` | Diff string |
| `repo_id` | string | no | most recent | Repository ID |
| `depth` | integer | no | `1` | Graph traversal depth for blast radius |
| `include_source` | bool | no | `false` | Include full source code of changed symbols |

### `get_suggested_questions`

Auto-generate contextual code review questions based on code graph structure and git diff. Returns ranked questions about potential issues like missing test coverage, high caller counts, or API contract violations.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | most recent | Repository ID |
| `diff` | string | no | runs `git diff HEAD` | Diff string |
| `limit` | integer | no | `5` | Maximum number of questions to return |

---

## Architecture

Tools for high-level architectural analysis, linting, and visualization.

### `architecture_lint`

Run architecture quality checks: circular dependencies, god nodes, high fan-out, unstable dependencies. Returns findings with severity levels and affected entities.

No rule counts a call that is `resolved: ambiguous` (#273), except where [`get_dependencies`](#get_dependencies) does for files. Of the members of a large cycle, the first 20 are named.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | most recent | Repository ID |
| `rules` | enum list | no | all rules | Rule IDs: `circular_dependency`, `god_node`, `high_fan_out`, `unstable_dependency` (a comma-separated string is still accepted) |
| `god_node_threshold` | integer | no | `20` | God node degree threshold |

### `architecture_view`

Generate a service-level architecture diagram from the knowledge graph. Communities become service nodes, cross-community edges become connections. Returns both structured JSON and a Mermaid diagram string.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | most recent | Repository ID |

### `detect_architecture_drift`

What changed in the code structure since the previous analysis? Every
`analyze` (MCP tool or CLI) records a snapshot of the graph; the newest 10 per
repository are kept. This tool compares two recorded states — by default the
analysis before the current one against the current graph, or any two
snapshot ids — and returns a drift score (`100` = unchanged, falling with the
share of symbols and edges added or removed) and the paged list of added and
removed symbols and relationships. Snapshots key symbols by file, qualified
name and kind, so re-analyzing unchanged code compares equal. With no earlier
analysis recorded (an index built before this version has none) the result is
an `isError` that says to run `analyze` again after the code changes. It
replaces `get_graph_diff` and `snapshot_diff`, which could not work: the only
snapshot was overwritten by the analysis that built the current index, it was
keyed by symbol uids that every analysis generates anew, and nothing recorded
the versioned snapshots `snapshot_diff` compared.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | working directory | Repository ID |
| `from_snapshot` | string | no | previous analysis | Baseline snapshot ID |
| `to_snapshot` | string | no | current graph | Snapshot ID to compare against the baseline (without `from_snapshot`: the next older snapshot is the baseline) |
| `limit` / `offset` | integer | no | `50` / `0` | Page over changes (max 500) |

### `export_mermaid`

Export the knowledge graph as a Mermaid diagram. Supports flowchart (call graph), class (class hierarchy), and graph (community-grouped) views. Returns a Mermaid-syntax string.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | most recent | Repository ID |
| `diagram_type` | enum | no | `flowchart` | `flowchart`, `class` or `graph` |

### `get_contracts`

Detect API contracts (OpenAPI, Protobuf) in the repository and match endpoints to handler symbols. Returns linked and unlinked endpoints.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | most recent | Repository ID |

### `get_ownership`

Resolve file ownership from CODEOWNERS rules. Parses `.github/CODEOWNERS` or `CODEOWNERS` and matches symbols to their owners.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | yes | | Repository ID |

### `map_service`

Assign a human-readable service name to a community. Use with `architecture_view` to create meaningful service labels.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | yes | | Repository ID |
| `community_label` | string | yes | | Community label to map |
| `service_name` | string | yes | | Human-readable service name |

### `get_service_map`

List all community-to-service name mappings for a repository.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | most recent | Repository ID |

### `get_schema`

Get property definitions and schema information for entity types or edge types in the ontology. Returns detailed information about what properties are expected.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `entity_types` | string | yes | | Comma-separated entity type names (e.g., `"Function,Class,Method"`) |
| `include_edges` | bool | no | `false` | Include edge type schemas |

---

## Decision Records

Tools for recording and managing Architecture Decision Records (ADRs).

### `record_decision`

Create an Architecture Decision Record (ADR). Records architectural decisions with context, rationale, and consequences. Link to code symbols with `link_decision`.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | yes | | Repository ID |
| `title` | string | yes | | ADR title |
| `status` | enum | no | `proposed` | `proposed`, `accepted`, `deprecated` or `superseded` |
| `context` | string | yes | | Context and motivation |
| `decision` | string | yes | | The decision made |
| `consequences` | string | no | | Expected consequences |

### `get_decisions`

List Architecture Decision Records (ADRs) for a repository. Optionally filter by status.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | no | most recent | Repository ID |
| `status` | enum | no | all | Only this status (same values as `record_decision`) |

### `link_decision`

Link an Architecture Decision Record to a code symbol. Creates a traceability connection between the decision and the code it affects.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | yes | | Repository ID |
| `decision_id` | string | yes | | ADR id, or a unique prefix of it (`get_decisions` lists ids cut to the shortest unique prefix, at least 8 characters) |
| `symbol_name` | string | yes | | Symbol name to link to |

---

## Advanced

### `delete`

Permanently delete a repository's index (not the project files). Without
`confirm: true` the call is refused with an `isError` result and nothing is
deleted; so is a call while the repository is being analyzed.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `repo_id` | string | yes | | Repository ID to delete |
| `confirm` | bool | no | `false` | Must be `true`; deletion is irreversible (re-run `analyze` to rebuild) |

### `server_stats`

Tool-call statistics of this server process since it started, one line per
tool, busiest first: calls, `isError` results, protocol errors, cancelled
calls, p50/p95/max latency in ms, result bytes and approximate tokens
(bytes / 4). The numbers live in memory on this machine only and are never
sent anywhere; the call that reads them is not yet counted. No parameters.
Toolset `admin`. The same numbers can be written to a file with
`myc mcp --stats-file` (see [Tool-call statistics](commands.md#tool-call-statistics)).
Example (the numbers are illustrative):

```text
Tool calls since this server started 812 s ago: 41 (local only, never sent anywhere).
Latency percentiles cover the last 1024 calls of each tool.

tool | toolset | calls | isError | protocol errors | cancelled | p50 ms | p95 ms | max ms | result bytes | ~tokens
search_code | core | 22 | 1 | 0 | 0 | 38.2 | 120.5 | 131.0 | 61440 | 15360
```

### `cypher_query`

Execute a read-only Cypher query against the knowledge graph. Supports `MATCH`, `RETURN`, `WHERE`, `ORDER BY`, `LIMIT`, `SKIP`, `CONTAINS`, `IS NULL`. Write operations and unparsable queries are `invalid_params` errors. Result rows are paged and framed as untrusted content.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `query` | string | yes | | Cypher query string |
| `repo_id` | string | yes | | Repository ID |
| `limit` | integer | no | `50` | Rows per page (max 500) |
| `offset` | integer | no | `0` | Rows to skip, for the next page |

### `isolate_intent`

Isolate the symbols implementing a specific intent/feature in a repository. Uses hybrid search to find seed symbols, then expands via call graph traversal with community-aware pruning. Returns the IntentSlice: seed symbols, expanded symbols, internal relationships, and structural metadata.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `intent` | string | yes | | Natural language description of the intent/feature |
| `repo_id` | string | yes | | Repository ID |
| `max_symbols` | integer | no | `50` | Maximum symbols to include in the slice |
| `depth` | integer | no | `2` | Call graph expansion depth |

### `differentiate_intent`

Compare how two repositories implement the same intent/feature. Isolates the relevant symbols in each repo, aligns them via embedding similarity, and reports structural differences.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `intent` | string | yes | | Natural language description of the intent |
| `source_repo_id` | string | yes | | Source repository ID (compare FROM) |
| `target_repo_id` | string | yes | | Target repository ID (compare TO) |
| `similarity_threshold` | float | no | `0.65` | Similarity threshold for symbol alignment (0.0 to 1.0) |
| `max_symbols` | integer | no | `50` | Maximum symbols per slice |

### `plan_adaptation`

Generate an actionable adaptation plan for migrating one repository's approach to another. Compares intent implementations, then produces ordered steps with dependency tracking, effort estimates, and risk analysis.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `intent` | string | yes | | Natural language description of the intent |
| `source_repo_id` | string | yes | | Repository whose approach to adapt FROM |
| `target_repo_id` | string | yes | | Repository whose approach to adapt TO |
| `direction` | enum | no | `source_to_target` | `source_to_target` or `target_to_source` |
| `max_symbols` | integer | no | `50` | Maximum symbols per slice |

### `get_conversation`

Get a full email thread by conversation symbol UID. Returns all emails in the thread with their relationships.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `conversation_uid` | string | yes | | Conversation symbol UID |
| `repo_id` | string | no | most recent | Repository ID |

### `get_person_context`

Get all emails involving a specific person (sent by or received by). Returns the person's email activity summary.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `person` | string | yes | | Person email address or name |
| `repo_id` | string | no | most recent | Repository ID |
| `limit` | integer | no | `50` | Maximum results to return |

---

## Deprecated aliases

Toolset `deprecated`, part of `all`. **The default profile (`core`) does not
expose these names**: a client that calls one gets "tool not found". To keep
them for this release, add the group — `myc mcp --toolsets core,deprecated`,
or once for every `myc mcp`: `myc configure --set mcp.toolsets=deprecated`
(core is always on) — and move to the replacements below. Each description
starts with `DEPRECATED: use <replacement>`. They are removed in the release
after the one that introduced the core toolset.

| Old name | Use instead | Notes |
|---|---|---|
| `context_search` | `search_code` with `mode=keyword` | Same ranking |
| `search_documents` | `search_code` with `mode=keyword` | It was `context_search` under another name; it never was a BM25 document search |
| `semantic_search` | `search_code` with `mode=semantic` | Default page size stays 10 |
| `hybrid_search` | `search_code` with `mode=hybrid` (or `auto`) | |
| `symbol_context` | `explain_symbol` | Same output; `repo_id` is now optional |
| `get_symbol_definition` | `explain_symbol` | Old structured output kept until removal |
| `get_callers` | `find_callers` | Same output; `max_depth` (default 3) became `depth` (default 1) |
| `get_callees` | `find_callees` | As above |
| `detect_impact` | `impact_of_change` | Diff mode of the new tool |
| `get_graph_diff` | `detect_architecture_drift` | Now compares with the previous analysis |
| `snapshot_diff` | `detect_architecture_drift` | Same `from_snapshot`/`to_snapshot` parameters |
