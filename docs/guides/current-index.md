# An Index that Follows the Code

You analyze a project once. After that, the index follows the files: when a question comes and files have changed, Myceliums brings the index up to date first and then answers. This holds for the MCP tools and for the `myc` commands that read the graph (`myc callers`, `myc impact`, `myc explore`, `myc query`, …). An edit does not have to be saved in a commit to count.

This page says when that happens, what it costs, how it works, and why it works that way.

## What you see

Every answer of an MCP tool starts with a line about its index, and `myc callers`, `myc context` and `myc explore` end with one:

| Line | Meaning |
|------|---------|
| `Index: app-1f2e3d4c, commit 1a2b3c4 = HEAD, up to date.` | The answer shows the files as they are, uncommitted edits included. |
| `…, commit 1a2b3c4, HEAD is now 9f8e7d6 with the same files, up to date.` | You committed what the index had seen already. |
| `…, but 3 files changed since indexing — a refresh is running (4 s so far), ask again for the current state.` | The answer comes from the previous index, because the new one takes too long to wait for. |
| `…, but 3 files changed since indexing — another process is working on the index, ask again later.` | For example, the server of another agent runs the model for a first index. |
| `…, but 3 files changed since indexing — run analyze to refresh.` | Nothing is running. See the next section for the reasons. |
| `…, but 1 file changed since indexing — the refresh failed (…), run analyze.` | For example, because `.myceliums.toml` cannot be read. The previous index answers. |

## When the index is not brought up to date

- **It takes too long.** An answer waits for at most 10 seconds. When the last analysis took longer than that, the MCP server answers at once from the previous index and refreshes in the background; when it took longer than 30 seconds, it leaves the refresh to `analyze`. A `myc` command does not start one that takes longer than 10 seconds.
- **You turned it off**, with `auto_refresh = false` in the `[analysis]` section of `.myceliums.toml`.
- **It would lose the vectors.** After a change of `[embedding]` in `.myceliums.toml`, and after an update of Myceliums that makes vectors in another way, every symbol has to be embedded again, which can take hours or cost money. That waits until you, or your agent, run `analyze`.
- **The command only looks**: the hooks (`myc hook-prompt`, `myc hook-grep`), `myc list`, `myc status`, `myc diff` and the web dashboard read the index as it is. For the dashboard, `myc analyze . --watch` updates the index after every save.
- **The index is not of a project directory**: e-mail is updated by its own synchronization.

## Git worktrees

Each worktree has an index of its own, so an agent in one worktree never sees the edits of an agent in another. A worktree without an index gets one with the first question asked in it, if another checkout of the repository has one, and built the same way. That works for worktrees next to the project and for those inside it (`.claude/worktrees/feature`).

What another agent committed is in your answers as soon as your worktree has it: after a merge, a rebase or a checkout, the next question finds changed files.

The index of a worktree that is gone is deleted when the next worktree gets one. This applies only to an index that a question created, not to one you asked for with `analyze`.

## Vectors

Search by meaning needs a vector for every symbol, and the model that makes them is slow. A refresh does not wait for it: the symbols whose text did not change keep their vectors, and those of a new worktree come from the other checkouts. The few that are new or changed are found by name and keywords at once. The MCP server embeds them once the index has stayed the same for 30 seconds; after `myc` commands, the next session of the server or the next `myc analyze` does.

The model is unloaded when nobody has used it for a minute or two. The default one takes 1.4 GB of memory, and every agent has a server of its own.

With an embedding provider on another machine (`provider = "openai-compatible"`), this sends the text of changed symbols there without being asked. `auto_refresh = false` prevents that too.

## What it costs

Measured on a Mac mini with an M4 and 32 GB of memory, with `find_callers` over MCP, from the question to the answer:

| | hono (TypeScript) | spring-framework (Java) |
|---|---:|---:|
| Files, symbols | 447, 10,588 | 10,158, 145,670 |
| Nothing has changed | 7 ms | 0.12 s |
| A file has changed | 0.4 s | 9.4 s |
| First question in a new worktree | 0.4 s | 9.8 s |
| Memory of the server, before and after the first refresh | 61 MB, 67 MB | 0.4 GB, 0.5 GB |
| Size of an index with vectors | 42 MB | 616 MB |

The indexes have vectors: those of hono from the default model with 768 numbers, those of spring-framework from a stand-in with 384 numbers, because the default model would have needed an estimated two hours for the first index.

To see what real work costs, the index of spring-framework was brought up to date after each of 30 successive commits, which changed between 1 and 20 files each. Every update took between 9 and 12 seconds. All 30 together left 351 symbols for the model, of 145,670.

## How it works

**What counts as a change.** The file system knows when each file got its content or its place (`ctime`). A file that the analysis would read and that is younger than the last analysis is a change. So is one that came with a directory you moved, and one the analysis read that is gone. Git is asked only for the commit to name in the answer. So a switch of branches counts by the files it replaces, a commit of files the index has seen is no change, and a project without git is judged the same way. An edit during an analysis counts, because the time that matters is when the analysis began.

**One answer, one state.** An index is the result of one complete analysis. A refresh builds the next one beside it and puts it in place when it is complete. A question reads one index from start to end; if that one is replaced while it reads, the question is run once more on the new one. The index of a failed or cancelled analysis is deleted.

**A process of its own.** The MCP server has the analysis done by a separate `myc analyze`, whose output goes to `~/.myceliums/logs/refresh-<repo id>.log`. The memory it needs, 3 GB for spring-framework, is free again a few seconds later, and if a file crashes a parser, the agent keeps its tools. `myc` commands analyze in their own process.

**Several agents.** Per index, one process analyzes at a time. Questions that come during a refresh wait for the same refresh. A process that waited for another one checks the files again before it starts, so agents that share a checkout do not repeat each other's work.

**Data model.** Each checkout has a complete index. The only thing taken from another checkout is a vector, by the text it was made from, and it is copied. So an index can be deleted at any time without harm to another.

## Why every update is a full analysis

A refresh reads all files again, not only the changed ones. The alternative is an overlay: an index of the changed files, laid over that of another checkout. It was left out because it would gain little and could go wrong:

- **Reading files is the small part.** On spring-framework it takes 2 of 9 seconds. The rest depends on the whole project: a call is matched by name with all definitions, so one new function changes calls in files nobody touched, and communities and processes follow from all calls.
- **Every question would have to merge two indexes**, in every tool and in the vector search. A mistake there would not show as an error but as a wrong answer.
- **A complete analysis has no history.** The index of today is the same as one built from nothing.
- **What an overlay would save most is the model's work, and that is saved anyway**: vectors are taken over by the text they were made from.

The price is disk space, a complete index per worktree, and the seconds in the table above. If your project is so large that they disturb, [leave out generated and vendored code](large-codebases.md#configure-exclusions) first.
