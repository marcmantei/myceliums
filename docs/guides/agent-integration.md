# Integrating myceliums with coding agents

A code knowledge graph only helps an agent that uses it. The agent pilot
([#99](../../evals/agent/README.md), 12 November 2026) measured the weakest
integration, the MCP server attached and nothing else: Claude Code called a
myceliums tool in **0 of 90** sessions. Claude Code deferred the server's 54
tool schemas behind tool search, so the agent saw tool names and never loaded
one, and nothing in its context sent it from grep to the graph.

The variant matrix ([#125](../../evals/agent/README.md#variant-matrix-125),
20 November 2026, [report](../../evals/agent/results/2026-11-20-variants/REPORT.md))
measured three integrations on 20 harder multi-hop tasks (transitive callers,
blast radius, same-name symbols, tests that reach a function, call chains)
with `claude-sonnet-5-5` in Claude Code 2.1.329, 116 graded sessions:

| Variant | What the session has | Sessions with ≥ 1 myceliums call | First tool (most common) | Success / mean F1 | Input tokens, cost vs A |
|---|---|---:|---|---:|---:|
| A | MCP server only, 9 core tools loaded up front (layer 2) | 80 % (32 of 40) | `Grep` | 100 % / 0.985 | – |
| C | A + what `myc setup-claude --no-agent` installs: routing block, grep hook, SessionStart and result-format hooks (layers 1-3) | 100 % (38 of 38) | `find_callers` | 98 % / 0.983 | 0.96×, 0.98× |
| E | C + the `code-explorer` subagent (layer 4) | 97 % (37 of 38) | `find_callers` | 100 % / 0.989 | 0.96×, 0.93× |

> **What the numbers say, and what they do not.** With the core tools loaded
> up front the agent uses myceliums; the routing block and hooks push the rate
> from 80 % to 100 % (+20 pp [+5, +38], paired over tasks) and make a graph
> query the first step. On these tasks that did **not** change accuracy, tokens
> or cost measurably: all variants were at or near the ceiling (F1 differences
> within ±0.03), and the token and cost intervals span roughly ±25 %. The
> subagent was never called. The matrix had no deferred-tools control, so it
> does not show how much of the jump from 0 % to 80 % is layer 2's doing (the
> task set and Claude Code version also changed since the pilot), and it did
> not test routing without hooks (B) or hooks without up-front tools (D).

The outcome eval ([#153](../../evals/agent/README.md#outcome-eval-153),
21 November 2026, [report](../../evals/agent/results/2026-11-21-outcome/REPORT.md))
compared variant C with no myceliums at all on 11 multi-hop Django tasks
under a budget of three rounds of tool calls (`--max-turns 4`, stated in the
prompt), Claude Code 2.1.330, one repetition:

| Condition | Sessions with ≥ 1 myceliums call | Success / mean F1 | Cost per session | Wall time |
|---|---:|---:|---:|---:|
| none: built-in read and search tools only | 0 % | 36 % / 0.362 | 0.076 USD | 24.0 s |
| C (layers 1-3) | 100 % | 100 % / 0.988 | 0.049 USD (0.65× [0.54×, 0.76×]) | 12.6 s (0.52×) |

> **What the numbers say, and what they do not.** Success rose by 64 pp
> [+36, +91] (paired over 11 tasks): with C the agent answered each question
> with one `find_callers` call at `depth` 2 or 3, while without myceliums it
> ran past the budget, without an answer, on every transitive-caller and
> same-name task (7 discordant tasks, all in C's favour: exact sign test
> p = 0.016). The budget was chosen in calibration because the agent without
> myceliums failed at it; with up to seven rounds of tool calls (and an
> earlier, partly wrong budget text) it had solved 5 of 6 of these tasks. So
> the success gain is a budget effect, and the cost and time ratios hold under
> the budget only, where the failed sessions were cut off. Input tokens did not
> change measurably (0.93× [0.74×, 1.17×]). Neither condition had a shell
> (`Read`, `Grep`, `Glob`). A pilot: n = 11, one repository, one model, and
> static call-graph questions, whose rules a call graph computes by
> construction.

The outcome eval at scale ([#163](../../evals/agent/README.md#outcome-eval-at-scale-163),
22 November 2026, [report](../../evals/agent/results/2026-11-22-scale/REPORT.md))
measured the same comparison with `Bash` in both conditions, 30 tasks over
Django and Vue 3.5.46 (TypeScript) and three budgets, Claude Code 2.1.330,
one repetition, 180 graded sessions. The primary analysis leaves out the three
Django `tests` tasks: the reused Django index has no `tests/`, so myceliums had
no data for them. Primary analysis, 27 tasks:

| Budget | Success none → C (Δ [95 % CI], McNemar) | Mean F1 none → C (Δ [95 % CI]) | Cost C ÷ none | Wall time C ÷ none |
|---|---:|---:|---:|---:|
| 4 turns, stated | 22 % → 37 % (+15 pp [−4, +33], p = 0.29) | 0.222 → 0.485 (+0.263 [+0.078, +0.452]) | 1.27× [0.99×, 1.59×] | 0.96× [0.78×, 1.18×] |
| 10 turns, stated | 85 % → 81 % (−4 pp [−15, +7], p = 1) | 0.880 → 0.832 (−0.048 [−0.139, +0.017]) | 0.78× [0.63×, 0.93×] | 0.69× [0.55×, 0.83×] |
| 40 turns, not stated | 96 % → 89 % (−7 pp [−19, +0], p = 0.5) | 0.971 → 0.930 (−0.042 [−0.088, −0.008]) | 0.98× [0.83×, 1.13×] | 0.84× [0.71×, 0.97×] |

> **What the numbers say, and what they do not.** With a shell and 10 or more
> turns, the agent without myceliums solved 85-96 % of these tasks, and layers
> 1-3 did not raise success; at 40 turns success was slightly lower (−7 pp,
> not significant) and mean F1 0.042 lower [−0.088, −0.008]. Two of C's losses
> were answers taken from a `trace_flow` result that the agent had not checked
> against the source. At 4 turns the success gain is not significant; mean F1
> rose by 0.263. Sessions with 10 or more turns were faster in C. None of these
> intervals or p-values is corrected for the three budgets and several metrics.
> Over all 30 tasks the numbers are close (4 turns +17 pp, F1 +0.268; 40 turns
> −10 pp, F1 −0.049). The agent used the MCP tools (68 of 81 C sessions) and
> never the `myc` CLI from Bash, although the grep hook suggested it. myc's Vue
> graph misses the calls between the monorepo's packages, which is part of what
> was measured. One repetition, one model, labels derived by an agent and not
> yet reviewed by a person, 20 of the 30 tasks not calibrated, and again static
> call-graph questions for 26 of the 30 tasks.

A re-run of C after #169 ([#171](../../evals/agent/README.md#re-run-of-c-after-169-171),
22 November 2026, [report](../../evals/agent/results/2026-11-22-rerun-c/REPORT.md))
repeated condition C at 10 and 40 turns (60 sessions, one repetition) with
myc built from main after #169 and fresh indexes, and compared it, paired by
task, with the #163 sessions. The Django index again has no `tests/` (with
it, the analysis did not finish: #172), so the primary analysis is the same 27
tasks:

| Budget | Success none / C (#163) / C (#171) | C (#171) − none (95 % CI, McNemar) | C (#171) − C (#163) | Mean F1 none / C (#163) / C (#171) | Cost C (#171) ÷ none | Wall time C (#171) ÷ none |
|---|---:|---:|---:|---:|---:|---:|
| 10 turns, stated | 85 % / 81 % / 89 % | +4 pp [−7, +15], p = 1 | +7 pp [−7, +22], p = 0.63 | 0.880 / 0.832 / 0.927 | 0.88× [0.72×, 1.05×] | 0.74× [0.62×, 0.86×] |
| 40 turns, not stated | 96 % / 89 % / 89 % | −7 pp [−19, +0], p = 0.5 | +0 pp, no discordant task | 0.971 / 0.930 / 0.942 | 1.04× [0.88×, 1.21×] | 1.01× [0.77×, 1.30×] |

> At 10 turns the #163 shortfall did not recur (89 % against 85 % without
> myceliums, not significant). At 40 turns C still solved the same two tasks
> fewer than the agent without it; the mean F1 difference was −0.030 [−0.069,
> +0.003]. The `Incomplete` block reached the agent in 45 of 60 sessions, and a
> later call took one of the named `Next` steps for 39 of its 63 results; in the
> 10-turn Django call-chain loss the agent answered without the "read the
> source" step it was given. None of this is corrected for multiple
> comparisons, the arms ran about nine hours apart (time drift), there is one
> repetition, and the labels are not reviewed. The 4-turn budget was not
> re-run.

The Java eval ([#182](../../evals/agent/README.md#result-of-the-main-run-182),
23 November 2026, [report](../../evals/agent/results/182-spring/REPORT.md)) ran
30 questions about Spring Framework with Sonnet 5.5, 3 repetitions per arm:
grep only (A), myceliums next to grep as `setup-claude` installs it (C) and
myceliums only (D). Arm A solved 89 of 90 sessions, so the run cannot show a gain
in success. C was not measurably dearer or cheaper than A per solved task (tokens
1.02× [0.83×, 1.23×]); the agent called a myceliums tool in 13 of 90 sessions, all
on deep caller questions. Replacing grep (D) used 2.7× [1.7×, 4.2×] the tokens.
**C lacked the project's own instructions:** Spring has an `AGENTS.md`, and the
`CLAUDE.md` that `setup-claude` then wrote shadowed it (#200, fixed since: see
[Your own instruction files](#your-own-instruction-files-200)). With its 1,804 tokens added
to C's calls, C would be about 1.16× A in tokens (a point estimate).

This guide describes five ways to route an agent to myceliums, from soft to
hard, and what `myc setup-claude` installs for each.

## The five layers

| Layer | What | Measured (#125, Claude Code 2.1.329) | Cost | Status |
|---|---|---|---|---|
| 1. Instructions | Routing rules in `.claude/rules/myceliums.md` / AGENTS.md (CLAUDE.md when measured): structural questions (callers, impact, flows) go to myceliums, grep stays for literals, config and logs | together with layer 3 (variant C): myceliums used in 100 % of sessions instead of 80 %, first call a graph query; not measured alone | +348 tokens per request | `myc setup-claude`, `myc setup-codex` |
| 2. Tool surface | 10 task-named core tools (9 when measured, without `explore_code`), loaded up front instead of deferred; the others opt-in by group | variant A: myceliums used in 80 % of sessions (pilot with 54 deferred tools: 0 %; not a controlled comparison) | the schemas are in every request (A's first prompt: 10,162 tokens) | `myc mcp` default; `myc setup-claude` (`alwaysLoad`) |
| 3. Hooks | A PreToolUse hook spots a grep for a known symbol and adds the matching `myc` call to the agent's context. On request, a UserPromptSubmit hook adds the source a prompt asks about | ran on 175 Grep calls in C, hint added to 120 (69 %); the SessionStart status line was then a `systemMessage` the model did not see. Since #152 it adds a context line: in #153 it reached the model in 11 of 11 C sessions, and the grep hook added a hint to 14 of 17 Grep calls; in #163 (with Bash) the context line reached 90 of 90 C sessions and the hook added a hint to 205 of 341 Grep or Bash `grep` calls, but the agent never ran the suggested `myc` command; in the #171 re-run: 60 of 60 sessions, hints on 172 of 266 calls, again no `myc` run from Bash. The prompt hook (#218): half the tool calls, 31 % fewer input tokens, the same cost | a few ms per Grep (400 ms cap) | `myc setup-claude` |
| 4. Subagent | A `code-explorer` agent with only the myceliums tools, Read and ToolSearch; the main agent delegates structural questions | never called (0 of 38 sessions): with the tools in the main context the agent queries them itself | about 1,860 tokens per request more than C (Agent tool and its agent list) | `myc setup-claude` |
| 5. Custom harness | Your own agent loop prefetches a context pack (`myc context --json`) and injects it before the model call | not measured | you maintain it | [`examples/agent-sdk-prefetch/`](../../examples/agent-sdk-prefetch/) |

Layers 1, 3 and 4 work through the same one-shot CLI commands, which any
agent with a shell can call:

| Question | Command |
|---|---|
| Who calls X? | `myc callers X` (`--depth 3` for transitive callers) |
| What does X call? | `myc callees X` |
| What breaks if X or a file changes? | `myc impact X`, `myc impact src/file.rs` |
| How does something work? | `myc explore how are sessions refreshed` (with the source) |
| Where is something implemented? | `myc context how are sessions refreshed` (locations and signatures) |

They print compact text (or `--json`), keep the text within `--budget`
estimated tokens (default 2000, `myc explore` 3000; one token is estimated as four characters;
`--json` returns the same items, which are larger because of the field
names), and end
with the state of the index (`index: commit abc1234 = HEAD, up to date`). Files
that changed since the last analysis, committed or not, are read before the
answer ([An Index that Follows the Code](current-index.md)). An ambiguous name lists its definitions, each by a
name to run the command with again (`src/auth.py:login`), and exits with code
2; an unknown name suggests similar ones and exits with code 1. They read the index that covers the working directory
and never fall back to another repository.

## Agents in git worktrees

If the project has an index, a worktree of it gets one of its own with the first
question an agent asks there, next to the project or inside it
(`.claude/worktrees/feature`). That takes seconds, also with vectors, because it
takes them from the other checkouts (#184). From then on the index follows the
files of the worktree: the agent's own edits, and the commits of others once
they are merged. A setup step is not needed. The files of a worktree inside the
project are not in the index of the project.

The index of a project that takes longer than 30 seconds to analyze is not
created that way, nor with `auto_refresh = false`. Run `myc analyze` in the
worktree then. Until you do, the index of the main checkout answers in a
worktree inside the project: `explore_code` reads the source from the worktree,
but calls and callers are those of the main checkout. In a worktree next to the
project, the tools say that there is no index.

The rules are in [An Index that Follows the Code](current-index.md).

## `myc setup-claude`

```bash
cd your-project
myc analyze .
myc setup-claude                  # project scope: files to commit for the team
myc setup-claude --scope user     # or: every project, for you only
```

The files `setup-claude` writes after the analysis (`.mcp.json`, `.claude/`) do
not make the index stale: freshness counts only files the analysis indexes, and
a routing block in an indexed Markdown file is left out of the index. An edit
outside the block is a change, as for any indexed Markdown file.
Before #151 the MCP `analyze` tool counted them as edits and re-indexed (in
the #125 matrix once into the 300 s tool timeout, and once, called with
`skip_embeddings`, into an index without embeddings); a re-index now also
keeps the vectors of unchanged symbols.

What each layer writes:

| Layer | Project scope (default) | User scope | Opt out |
|---|---|---|---|
| MCP server (2. core tools loaded up front) | `.mcp.json` (core tools through their `_meta`) | `claude mcp add-json -s user` (fallback: `~/.claude.json`), with `alwaysLoad` | `--no-always-load` (user scope) |
| SessionStart hook: refresh the index, one context line for the model, a status line for you | `.claude/settings.json` | `~/.claude/settings.json` | – |
| PostToolUse hook: format myceliums tool results | `.claude/settings.json` | `~/.claude/settings.json` | – |
| 1. Routing block | `.claude/rules/myceliums.md` | `~/.claude/CLAUDE.md` | `--no-routing` |
| 3. Grep redirect hook (PreToolUse) | `.claude/settings.json` | `~/.claude/settings.json` | `--no-redirect-hook` |
| 3. Prompt hook (UserPromptSubmit): the source a prompt asks about; **only with `--prompt-hook`** | `.claude/settings.json` | `~/.claude/settings.json` | `--no-prompt-hook` |
| 4. `code-explorer` subagent | `.claude/agents/code-explorer.md` | `~/.claude/agents/code-explorer.md` | `--no-agent` |

- **Re-running** is safe: every file ends up as if installed once, and an
  opt-out flag removes a layer that an earlier run installed. The prompt hook
  stays as it is until `--prompt-hook` or `--no-prompt-hook`.
- **Uninstall** with `myc setup-claude --uninstall` (add `--scope user` for
  the user install). It removes the `myceliums` MCP entry, the hook handlers
  that run `myc session`, `myc hook-prompt`, `myc format-hook` or
  `myc hook-grep`, the routing block and the subagent file, and nothing else.
  At project scope, files that only held myceliums content are deleted.
- **Project scope** names `myc` by its name when `myc` is on `PATH`, so the
  files work on every machine that has it installed. Claude Code asks each
  user once to approve a project's MCP server; to pre-approve it for yourself,
  add `"enabledMcpjsonServers": ["myceliums"]` to `.claude/settings.local.json`.
- Earlier releases' `myc setup-claude` installed at user scope. If both are
  installed, the hooks run twice; remove one with
  `myc setup-claude --scope user --uninstall`.
- `myc setup` (the wizard) installs at user scope.

### Your own instruction files (#200)

Some instruction files make an agent skip others, so a file that a tool creates
can hide the project's own. Claude Code reads `AGENTS.md` files only while no
`CLAUDE.md`, `.claude/CLAUDE.md` or `CLAUDE.local.md` is in the working
directory or above it; `.claude/rules/` and `~/.claude/CLAUDE.md` do not count
([Claude Code docs](https://code.claude.com/docs/en/memory#agents-md)). So the
routing block goes into `.claude/rules/myceliums.md`, which Claude Code loads at
session start besides whatever else the project has. Setup creates no
`CLAUDE.md`.

What this relies on:

- Reading `AGENTS.md` at all needs Claude Code 2.1.277 or later and the default
  *Project instructions* setting (`claude-md-or-agents-md`), or
  `claude-md-and-agents-md`. With `claude-md` it reads no `AGENTS.md`, with
  `managed-only` neither that nor project rules.
- Project rules need Claude Code 2.0.64 or later.
- The built-in Explore, Plan and web-fetch subagents start without `CLAUDE.md`,
  `AGENTS.md` and project rules
  ([docs](https://code.claude.com/docs/en/sub-agents#what-loads-at-startup)), so
  they do not get the routing block; they did not get it from `CLAUDE.md` either.

Earlier versions wrote the block into `CLAUDE.md`. Where that file did not exist
before, it hid every `AGENTS.md`, those in subdirectories included. What reaches
the model, from the requests Claude Code 2.1.331 sent to a mock API
(`evals/agent/probe_instructions.py`, with the debug build of `myc`; the routing
block arrived once in every run of the last two columns):

| The project has | Without myceliums | Block in `CLAUDE.md` (before) | Block in `.claude/rules/` (now) |
|---|---|---|---|
| no instruction file | – | – | – |
| `AGENTS.md` | `AGENTS.md` | **nothing** | `AGENTS.md` |
| `CLAUDE.md` | `CLAUDE.md` | `CLAUDE.md` | `CLAUDE.md` |
| both | `CLAUDE.md` | `CLAUDE.md` | `CLAUDE.md` |
| both, `CLAUDE.md` imports `@AGENTS.md` | both | both | both |
| one as a link to the other | the one file | the one file | the one file |
| `.claude/CLAUDE.md`, with or without `AGENTS.md` | `.claude/CLAUDE.md` | `.claude/CLAUDE.md` | `.claude/CLAUDE.md` |
| `AGENTS.md` and `CLAUDE.local.md` | `CLAUDE.local.md` | `CLAUDE.local.md` | `CLAUDE.local.md` |
| `.claude/AGENTS.md` | `.claude/AGENTS.md` | **nothing** | `.claude/AGENTS.md` |
| `AGENTS.md` in a subdirectory | it, once a file there is read | **nothing** | it, once a file there is read |
| `AGENTS.md` in the root and a subdirectory | both | **nothing** | both |
| `AGENTS.md` above the project | it | **nothing** | it |

A `CLAUDE.md` that imports `@AGENTS.md` would not have been enough: in the same
probe it brought back the one file it names, but not `.claude/AGENTS.md` nor
those in subdirectories or above the project. A `CLAUDE.md` that the project
wrote itself still replaces its `AGENTS.md`; that is Claude Code's default and
the project's choice.

**What setup changes in your files.** One case is automatic, the plain one:
`CLAUDE.md` is a regular file of the project with one name, not ignored by git,
holds one routing block byte for byte as some version of `myc` wrote it, and no
other instruction file links to it or imports it. Then `myc setup-claude`
removes the block with the line break before it, writes
`.claude/rules/myceliums.md`, and deletes a `CLAUDE.md` that held nothing else
(commit the deletion if the file was committed). `--uninstall` and
`--no-routing` remove the block too. Text outside the block stays; an older
version that met a file without a final line break added one, which cannot be
told from yours and stays.

In every other case no instruction file is changed, the block stays where it is
(Claude Code reads it there), and the message gives file, reason and what to do
by hand: delete from the start marker to the end marker, both included, or, where
the text is not as `myc` wrote it, compare it and remove what is not yours. Line
numbers in the messages only say where to look. These are: a symbolic link in either direction, also to or from
`GEMINI.md`, `.claude/CLAUDE.md`, files in subdirectories, in the home
directory, in other worktrees or in other indexed projects; several hard links;
another instruction file that imports it; a block that was edited or
reformatted, several blocks, or markers that do not match; a read-only or
git-ignored file; a git query that failed or took more than 5 s; a project
outside git that has another instruction file.

Uninstalling (`myc setup-claude --uninstall`, `myc setup-codex --uninstall`)
lists the routing blocks that are still in the project, each with file and
what removes it; a file with several names is listed once. `myc doctor` lists them for the current project.

**Existing installations.** `myc doctor` reports files that hide others in the
current project, above it, in the repository's other worktrees and in every
indexed project, with the command or the steps by hand for each. `myc doctor
--fix` repairs the plain case in the current project only, and only files that
hide something; `--fix --all-projects` does so in every project it reports.
Running `myc setup-claude` again moves a block that hides nothing too.

At user scope the uninstall removes the block from `~/.claude/CLAUDE.md` and
leaves the file, which is then empty if it held nothing else: setup cannot tell
whether it created it. An empty file there hides nothing; delete it if you like.

**Limits.** A symbolic link to `CLAUDE.md` is not seen when it lies in a
directory that git ignores as a whole, in a nested repository that is no
worktree of this one, or in a project that is not indexed. Hard links are not
seen on Windows. Links and imports are looked for under the names listed in
`myc/src/commands/instructions.rs`; a file that Claude Code reaches through some
other file's import is not. Codex's fallback names are read from
`~/.codex/config.toml` only (not `CODEX_HOME`, not a project's
`.codex/config.toml`).

**Other agents.** Codex reads one file per directory, `AGENTS.md` before the
names in its `project_doc_fallback_filenames`
([docs](https://developers.openai.com/codex/guides/agents-md)); Zed reads the
first file of a list with `AGENTS.md` before `CLAUDE.md` and `GEMINI.md`
([docs](https://zed.dev/docs/ai/instructions)); OpenCode reads a directory's
`CLAUDE.md` only without an `AGENTS.md`
([docs](https://opencode.ai/docs/rules/)). `myc setup-codex` therefore writes
its block into an `AGENTS.md` that has text of its own, or creates one where it
hides nothing. In a project that has only a `CLAUDE.md` (or `GEMINI.md`) it
writes none, and deletes one that an older version created and that holds only
the block (plain case, as above). An `AGENTS.md` that is a link, or that another
instruction file links to, is left alone; the message has the block's text to
add by hand. **Codex then reads no instructions in that project**, as before
setup; its myceliums MCP tools work. The choice is yours:

| You want | Do |
|---|---|
| every agent to read `CLAUDE.md`, without a routing block for Codex | `ln -s CLAUDE.md AGENTS.md` |
| separate instructions for Codex, with the block, which Zed and OpenCode then read instead of `CLAUDE.md` | create `AGENTS.md` with your text, then `myc setup-codex` |
| Codex to read `CLAUDE.md`, only on your machine | `project_doc_fallback_filenames = ["CLAUDE.md"]` in `~/.codex/config.toml` |
| no instructions for Codex | nothing |

The setup of every other editor writes MCP configuration only.

With both `myc setup-claude` and `myc setup-codex` in a project that has an
`AGENTS.md` and no `CLAUDE.md`, Claude Code reads the routing block twice: from
`.claude/rules/myceliums.md` and in `AGENTS.md`. `myc setup-claude --no-routing`
avoids that.

### SessionStart hook

`myc session . --yes --timeout 300 2>/dev/null; exit 0` runs when a session
starts, resumes, or restarts after `/clear` or compaction. It prints one JSON
object on stdout in the shape the
[hooks reference](https://code.claude.com/docs/en/hooks#sessionstart)
documents:

```json
{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"myceliums code graph of repo flask-3735c01f (index: commit 22d9247 = HEAD, up to date). MCP tools for code questions: explore_code, find_callers, impact_of_change, search_code."},"systemMessage":"[myceliums] flask ready | 93 files · 1592 symbols"}
```

- `additionalContext` goes into the model's context before the first prompt:
  the repository id, the index state and the core tools. It is one line of at
  most 280 characters (about 60 tokens), because every session pays for it.
  The index state is one of:
  - the freshness (`index: commit 22d9247 = HEAD, up to date`, or how many
    files changed since);
  - `stale, re-indexing in the background; results may lag until done`;
  - `no index of repo … yet, building in the background; … without
    embeddings until a full myc analyze` (the embeddings note is left out
    with `--strict-embeddings`);
  - `… already running`, when another process holds the analysis lock.

  The tools sentence is left out when you declined AI instructions in the
  `myc setup` wizard.
- `systemMessage` is the status line Claude Code shows you, not the model.
  The same line goes to stderr for a run by hand.
- On a skip (no git repository, home directory, no supported files) or an
  error, the hook adds no context, only the status line. It always exits 0;
  `; exit 0` covers a crash or an older `myc`.

**Runtime.** Claude Code waits for SessionStart hooks before the first model
response, so the hook never analyzes in the foreground. It reads the
registry, runs the cache check and `git rev-parse HEAD` (bounded to 1.5 s),
then returns: 0.05 to 0.11 s on flask with a debug build, whatever the index
state. A missing or stale index is rebuilt by a detached `myc analyze .
--automatic` (with `--strict-embeddings`, when the hook got it, by `myc analyze .
--force --strict-embeddings`). It runs in its own session (`setsid`), so it is not tied to the hook's process
group or terminal, and appends its output to
`<data dir>/logs/session-<repo id>.log` (cut at 1 MB). It takes the analysis
lock that MCP `analyze` and `myc analyze` share. If the lock is already held,
the hook starts nothing and reports the run in progress. A second session
racing the first loses at the lock and exits. The re-index has no time limit:
on flask it took 26 s with a debug build. Until it finishes, the graph tools
answer from the previous index, or fail if there is none. `--timeout` is
ignored since #152; installed hooks still pass it, which bounds an older
`myc`. The handler carries `"timeout": 15`, so Claude Code stops a hook that
hangs anyway.

### 1. Routing block

A block of under 15 lines between `<!-- BEGIN myceliums -->` and
`<!-- END myceliums -->`. It is loaded on every turn, so it is short: it
names the commands above, the MCP tools and the subagent as the place for
structural questions, and grep/rg as the place for string literals, config
values, log messages and non-code files. One line says graph answers are
heuristic: when completeness matters, or a result says `Incomplete` or lists
calls without an edge, read the source before answering (#169, after the
#163 sessions that answered from one partial `trace_flow` result; the MCP
server instructions and the `code-explorer` subagent say the same). In the
#171 re-run the same 10-turn Django call-chain question was again answered
from `trace_flow` alone, without the "read the source" step its `Incomplete`
block named, with the #163 answer (F1 0.48). The
block is versioned (`v4` in its first comment line; v4 only changes that line).
On re-run an unedited block is replaced; a block whose text was edited is left
alone with a message. Text outside the markers is never touched. Put your own
rules outside the markers.

`myc setup-codex` writes the same block, without the subagent line, into the
project's `AGENTS.md` (when run inside a git repository; `--no-routing` skips
it; see [Your own instruction files](#your-own-instruction-files-200) for when
it creates none).

### 3. Grep redirect hook

`myc hook-grep` runs before a `Grep` tool call and before a `Bash` call that
runs `grep`, `rg` or `git grep` (the hook's `if` filter keeps it off other
Bash calls). When the search pattern looks like an identifier
(`parse_query`, `parseQuery`, `fn parse_query`, `\.AsString\(`,
`Item.AsString`) and the project's index defines it as a function, method or
type, the hook adds one or two sentences to the agent's context, for example:

```text
`parseAccept` is a Function defined at src/utils/accept.ts:211 in the myceliums index.
`myc callers parseAccept` lists its 4 direct callers with file:line, `myc callees parseAccept`
what it calls, `myc impact parseAccept` the files that depend on it.
```

It is silent for everything else: plain words (`error`), phrases, regexes
with character classes or quantifiers, searches restricted to config or prose
files (`*.json`, `*.yaml`, `*.md`, ...), names the index does not define, and
directories without an index. It never blocks or approves the tool call (it
sets no permission decision), exits 0 on any failure, and gives up silently
if the index lookup takes longer than 400 ms (`MYC_HOOK_DEADLINE_MS` changes
the limit; `MYC_HOOK_DEBUG=1` prints why the hook stayed silent on stderr).
The installed command is `myc hook-grep 2>/dev/null || true`: a PreToolUse
hook that exits with code 2 blocks the tool call, and an older `myc` without
`hook-grep` (say, on a teammate's machine) would exit 2 on the unknown
subcommand. The hook's input and output
follow the [Claude Code hooks reference](https://code.claude.com/docs/en/hooks).

### 3. Prompt hook

`myc setup-claude --prompt-hook` installs a hook that saves the agent the first
search. `myc hook-prompt` runs with every prompt (Claude Code's `UserPromptSubmit`
event), before the model sees it. When the prompt asks about code that the
project's index has, the agent gets what
[`myc explore`](../reference/commands.md#myc-explore) answers together with it:
the source of the functions involved, as it is on disk, the calls between them
and what else depends on them. So it starts with the code instead of a search
for it. The text stays below 10,000 characters; Claude Code would move a longer
one into a file.

**It saves steps, not cost**, so it is installed only on request. In a
[measurement registered beforehand](../../evals/agent/README.md#questions-about-code-and-the-prompt-hook-218),
with Sonnet 5.6 on four small repositories, the hook answered 8 of 25 questions
with source. On these the agent needed half the tool calls (0.52×), 31 % fewer
input tokens and 11 % less time than without the hook, and named 100 % of the
right places instead of 95 %. The cost stayed the same (1.03×, 95 % interval
0.89 to 1.23): the saved steps mostly read from the prompt cache, which is
cheap, while the added source is new to it. The rule asked for at most 1.00× to
install the hook by default.

The index decides, not the tone of the prompt. A prompt gets source when

- it names a symbol or a file of the project the way code is written: with
  `_`, `.`, `::` or a capital inside the name, or in backticks, or
- one symbol says several of its words in its name, path and doc comment, and
  these are so rare together that chance does not explain it for a prompt of
  this length in an index of this size, or
- one symbol says at least 40 % of its words (rare words count more) and at
  least two of them, and more than half of the symbols that fit as well are in
  one file. One word is enough for "how does X work" and "explain X" when a
  symbol is called X.

German prompts are read through a glossary of programming words (`speichern` is
also `save` and `store`). Everything else gets nothing: "go on", "commit this",
slash commands, questions about something the project does not have, texts above
2,000 characters. Pasted text, code fences, quotes and messages of other agents
are not read as part of the question.

The hook is built to stay silent when in doubt, because text that is added to a
prompt is read again with every later step of the session. On 192 labelled
prompts that were not used to choose the rule, half of them German, 22 got
source, 19 of these rightly. The 112 prompts about something else got source 5
times in 672 tries over six indexes with 801 to 43,218 functions and types
([method](../../crates/myceliums-benchmarks/benchmarks/METHODOLOGY.md#which-prompts-get-source-218)).

The price is that most questions about code get nothing either: 19 of the 80
did. For the others the agent still has `explore_code`. What helps is a short
question in the words of the code (15 of 39 got source); a description in
several sentences that names no function rarely gets any (4 of 41), and to name
one is enough. What a project has several times, in copies or in several
languages, is found less often, because no one file has most of it.

A prompt that gets nothing waits 0.02 s in a small repository, 0.06 s in one
with 19,500 symbols and 0.18 s in one with 55,600; one that gets source, 0.03 s,
0.08 s and 0.23 s (Mac mini M4).

The hook never blocks a prompt. It exits 0 on any failure and gives up silently
after 1.5 s (`MYC_HOOK_DEADLINE_MS` changes the limit; `MYC_HOOK_DEBUG=1` prints
why the hook stayed silent on stderr). The installed command is
`myc hook-prompt 2>/dev/null || true`, because exit code 2 rejects the prompt,
and an older `myc` exits with 2 on a subcommand it does not know. The hook reads
the prompt from stdin; it stores nothing and sends nothing.

### 4. `code-explorer` subagent

`.claude/agents/code-explorer.md` defines a subagent whose description asks
the main agent to delegate structural questions ("who calls", "what breaks",
"where is X implemented") to it. Its tools are the whole myceliums MCP server
(`mcp__myceliums__*`), `Read` to confirm results, and `ToolSearch` in case the
session defers MCP tool schemas (the non-core groups). Its instructions name
the core tools; they default to the repository of the working directory, and
`list_repos` lists the others. It has no Bash: the subagent
format can give or withhold a tool, but cannot limit Bash to `myc` commands.

The file carries a marker comment in its frontmatter. Delete that line to make
the file yours: `myc setup-claude` then neither overwrites nor removes it.

## 2. Core toolset

`myc mcp` exposes ten tools by default, each named after a question agents
ask: `search_code` (where is X implemented), `explore_code` (how does X work,
answered with the source), `explain_symbol` (X with its source, callers and
callees), `find_callers`, `find_callees`,
`impact_of_change` (what breaks if this symbol, file or diff changes),
`trace_flow` (how control gets from A to B), `find_dead_code`, `list_repos`
and `analyze`. They answer through the same `myceliums_core::navigation`
functions as `myc callers`, `myc callees` and `myc impact`, and `explore_code`
answers like `myc explore`, so the CLI, the
grep hook's hints and the MCP tools agree. The other 51 tools are opt-in by
group (`myc mcp --toolsets core,architecture`, or the `mcp.toolsets` config
key; `all` for everything); see [Toolsets](../reference/mcp-tools.md#toolsets).

Two settings put the core tools in front of the model instead of behind tool
search ([Claude Code docs](https://code.claude.com/docs/en/mcp)):

- Each core tool carries `"_meta": {"anthropic/alwaysLoad": true}` in
  `tools/list`, so it loads up front whatever the client configuration says,
  unless the server entry sets `"alwaysLoad": false`.
- At user scope, `myc setup-claude` sets `"alwaysLoad": true` on the
  `myceliums` server entry when the server serves the core toolset only (the
  default). Then Claude Code also waits for the server (at most 5 s) before
  it builds the first prompt, so the tools are there from the first turn.
  With extra groups configured it leaves the key out, so they do not all load
  into every request; `--no-always-load` writes `false` and keeps every
  myceliums tool deferred. A project's `.mcp.json` never gets the key (see
  Team mode).

In the #125 matrix all nine tools of that time were sent with their full
schemas in every session (none deferred), and the agent called a myceliums tool in 80 % of the
sessions that had only the server; `find_callers`, `find_callees` and
`trace_flow` took most of the calls.

## 5. Custom harness: prefetch a context pack

If you run your own agent loop (for example with the Claude Agent SDK), you
can skip tool discovery: build a context pack before the model call and put it
in the prompt.

```bash
myc context --json --budget 1500 "Why does the login redirect loop?"
```

The JSON holds `query`, `budget_tokens`, `estimated_tokens`, `truncated`,
`symbols` (each with `name`, `qualified_name`, `kind`, `file`, `line`,
`end_line`, `signature`, `reason`, up to five `callers` and `callees` with
their totals), `files`, `repo` and `freshness`. Symbols the text names
(`parse_query`, `Item.AsString`) come first, then lexical search hits.
`--hybrid` adds vector search when the index has embeddings; it loads the
embedding model, which takes seconds.

[`examples/agent-sdk-prefetch/`](../../examples/agent-sdk-prefetch/) shows the
whole loop in a short Python script.

## Team mode

Commit the project-scope files from `myc setup-claude` so every clone gets
the same MCP entry, routing block, hooks and subagent; each developer needs
`myc` on `PATH`. The CLI commands and the grep hook read a local index: the
SessionStart hook builds and refreshes it, or point `MYCELIUMS_DATA_DIR` at an
index built elsewhere (the CLI, the hooks and `myc mcp` all honour it). A
central index built in CI can also be served with
`myc mcp --http <addr> --allow-remote`, which requires a bearer token
(`MYC_MCP_TOKEN`); that serves the MCP tools only, not the CLI commands.

The committed `.mcp.json` carries no `"alwaysLoad"`: a server-level
`true` loads every tool the server lists, and each teammate's `myc mcp` lists
what their own `mcp.toolsets` says (or 55 tools on an older `myc`). The core
tools load up front anyway, through their own `_meta`. Whoever also wants
Claude Code to wait for the server before the first prompt adds a personal
local-scope entry, which replaces the project entry for them (Claude Code
uses one scope's whole entry, local before project before user, and does not
merge fields):

```bash
claude mcp add-json -s local myceliums '{"type":"stdio","command":"myc","args":["mcp"],"alwaysLoad":true}'
```

A tool call without `repo_id` uses the index that covers the server's working
directory. Outside every indexed directory it fails with a hint to run
`analyze` there or to pass a `repo_id`; it never answers from another
repository's index, and every result's `Index:` line names the repository it
read.
