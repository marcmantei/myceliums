# SCIP Indexes: Let a Compiler Resolve the Calls

Myceliums links a call to its target by scopes, imports and declared types ([how, and how far to trust it](call-resolution-limitations.md)). Overloads, generics and inferred types need a type checker. For many languages an indexer built on the compiler has already looked, and writes down in a [SCIP](https://github.com/scip-code/scip) file which definition each name means. Give `myc analyze` that file, and the compiler decides the calls it covers.

It is optional, and Myceliums never runs an indexer, a compiler or a build itself.

## What it gives

Four repositories, analyzed without and with an index:

| Repository | Indexer | Files | Call edges without | Removed by the index | Left open | Added |
|---|---|---:|---:|---:|---:|---:|
| gin (Go) | scip-go 0.2.10 | 92 | 2,243 | 23 | 0 | 173 |
| hono (TypeScript) | scip-typescript 0.6.2 | 326 | 1,152 | 41 | 60 | 48 |
| flask (Python) | scip-python 0.6.8 | 80 | 1,315 | 11 | 403 | 8 |
| requests (Python) | scip-python 0.6.8 | 36 | 931 | 7 | 30 | 8 |

- **Removed** edges led to a project symbol where the compiler sees another one, mostly a library's: `headers.get(…)` is no call of the project's only `get`. All 82 were read by hand. 62 were wrong; the other 20 lead to functions that gin compiles only with a build tag.
- **Added** edges are calls through an interface (`binding.Bind(…)`), on a value whose type is inferred, or of a generic function. A random sample of 40 was read by hand, and all were right.
- **Left open** are calls about which the index says nothing, as on an untyped parameter. They keep the edge they had.

So where types are declared, the index changes little. It pays off in Go, in code with many overloads or interfaces, and where a wrong edge is expensive.

## 1. Make an index

Install the project's dependencies first, and for Python the project itself (`pip install -e .`): what the indexer cannot find, it leaves out. Then run the indexer in the project. Each writes `index.scip`.

| Language | Command | Remarks |
|---|---|---|
| TypeScript, JavaScript | `npx @sourcegraph/scip-typescript index` | `--pnpm-workspaces`, `--npm-workspaces` or `--yarn-workspaces` in a monorepo, `--infer-tsconfig` for JavaScript |
| Python | `npx @sourcegraph/scip-python index . --project-name=my-app` | |
| Go | `scip-go index` | `go install github.com/scip-code/scip-go/cmd/scip-go@latest` |
| Java, Kotlin, Scala | `scip-java index` | runs the project's build |
| Rust | `rust-analyzer scip .` | runs build scripts and macros, even where its settings turn them off |
| C, C++ | `scip-clang --compdb-path=compile_commands.json` | |

The first three are tested with the versions above. The others write the same format, as do [more indexers](https://github.com/scip-code/scip#tools-using-scip); they have not been tried yet.

An indexer that builds a project runs its code: index only what you trust.

## 2. Use it

For one analysis:

```bash
myc analyze . --scip index.scip
```

For every analysis, also those the MCP server and the session hook start, in `.myceliums.toml`:

```toml
[analysis]
scip = ["index.scip"]
```

Several indexes are possible, for several languages or packages; the first one that has a file explains it. The paths are relative to the project and stay inside it, so a repository from somewhere else cannot make `myc` read other files. An index that is newer than the analysis makes the next `myc analyze` run again.

The summary says what became of the indexes:

```
  SCIP:          names of 83 files; 2 changed since they were indexed, resolved without it: src/a.py, src/b.py
```

Keep `index.scip` out of git and make it in CI or before a larger piece of work: it takes seconds, not minutes, for the repositories above.

## What happens to a call

| The index says | The call gets |
|---|---|
| a function, method or class of the project | that edge, labelled `exact` |
| two of them, as for a union type | both, labelled `ambiguous`; for more than two, none |
| something of a library | no edge, whatever project symbol has the same name |
| a variable | the edge of the function the file sets it to, if it does |
| nothing, or something Myceliums has no symbol for | the edge the [resolver](call-resolution-limitations.md) finds |

A monorepo with an index of only some packages works: a package that an import of the project reaches is the project's, whether an index covers it or not.

## When files change

SCIP does not say which version of a file it describes. So every file is compared: it counts as unchanged only if a whole word stands wherever the index has a name. A changed file is resolved without the index, and the summary names it.

An edit that moves no name goes unnoticed, and does no harm: a name counts only if it is still the one its symbol has. In 43,257 random edits of the files above (lines added, removed or swapped, names replaced), the index was read at a wrong word in one.

## Limits

- An index describes one configuration. With Go build tags or `#[cfg]`, code outside it is not covered, and its functions get no calls from code that is.
- A call through an interface leads to the interface's method. The implementations follow by [dispatch](call-resolution-limitations.md#dispatch-190), which Go does not have yet.
- Functions passed as values are not linked yet (#220).
- scip-python gives functions of the same name inside two functions one symbol. Myceliums takes the one in scope.
