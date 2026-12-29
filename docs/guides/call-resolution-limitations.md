# Call Resolution: How It Works, How Far to Trust It

Myceliums builds a call graph from what the code declares: every call site is linked to the function, method or class it calls, by the language's own scoping rules and the types the code spells out. It does no type inference; where that matters, a compiler's [SCIP index](scip-indexes.md) can decide instead. This guide says what the resolver does, what each edge's resolution label means, how accurate it measured, and where it is blind.

## How call resolution works

The parsers report each call with its line, the callee's name, how the call names it (a bare `f()`, a call on a receiver `x.f()` / `X::f()` / `pkg.F()`, a constructor `new X()`, `super(...)`) and the receiver's expression. For Python, TypeScript/JavaScript, Go, Rust and Java they also report every import, and every parameter, local variable and field with its declared type or the expression that initialised it.

**The caller** is found by position: the innermost function or method in the call's file whose lines contain the call site. Calls inside closures, lambdas and nested blocks belong to the enclosing named function. A call outside every function (module-level code) has no caller and no CALLS edge; it gets a [LEADS_TO edge](#uses-without-a-call-220) from its file, or from the class whose body it is in.

**The callee** is looked up only among symbols of the caller's [language family](#language-families), nearest scope first:

1. **Bare call `f()`.** A parameter or local named `f` shadows everything: the call goes through a function value and gets no edge (unless the name holds a class, as `cls` does in a Python classmethod). Then, in Java, the methods of the enclosing classes and their base classes; then the caller's own file; then what the file imports; then (Go) the other files of the package. In these five languages nothing else is in scope, so a name found nowhere there — a built-in like `print` or `len`, a library function — gets no edge. A bare call never reaches a method in Python, TypeScript, Go or Rust.
2. **Call on a receiver `x.f()`.** The receiver's type is worked out from declarations in view, without inference:
   - `self`, `this`, `super`, Rust's `Self` → the enclosing class (its base class);
   - a class or module name → `Config.load()`, `Validator::new()`, `config.parse()`;
   - a constructor or literal → `new Config(...).get()`, `User(...).save()`, `&model.User{...}`, `"x".join(...)`;
   - a parameter, variable or field with a declared type (`repo: Repository`, `Repository<User> repo`, `repo *store.Repo[*User]`, a struct field), or initialised from one of the above (`user = User(...)`);
   - a module-level value with a declared type, also imported (`from .globals import current_app` where `current_app: Flask = ...`);
   - a call's declared return type (`load(text): Config`, `-> Self`, `func Load(...) (*Config, error)`).

   On a typed receiver the call goes to that class's method, or the nearest base class's (Go: embedded struct's); on a module, to its top-level function; on a library type (a string, a `Map`, `strings`, `std::`), nowhere. Once a receiver is typed, a member its class does not declare — here or in a project base class — comes from a library base class (gin's `c.Writer.Header()`: `Header` is `http.ResponseWriter`'s), so the rest of the chain is a library value and is never matched by name. Two exceptions treat the receiver as untyped instead: a class with a base the resolver cannot pin down (a parameter, as in Django's related managers built by `create_forward_many_to_many_manager(superclass, …)`; a call result; a name two classes share), and a Rust type when a project trait declares a method of that name (the type may implement the trait elsewhere; `impl Trait for Type` is recorded as a base, so a trait's default method is found `exact`). Only a receiver whose type is not known — an untyped parameter, a field assigned from one, the result of a function without a declared return type — falls back to the method name: any *method* of that name in the language family, never a free function, and nothing for [the name of a library method](#the-name-of-a-library-method-258).
3. **Constructor call `new X()`** (and Python's `X()`) → the class `X` in scope. **`super(...)`** → the base class's constructor.
4. **Languages whose extractor does not record call forms or bindings** (C, C++, C#, Ruby, Kotlin, Swift, PHP, Lua, Zig, PowerShell, Elixir, Scala, Objective-C, Dart): by name, any callable kind, nearest scope first — the caller's file, its imports, its directory, the whole language family.

**Imports** are resolved to project files per language: Python modules and packages (absolute from a source root — a module inside a package, a directory with an `__init__.py`, is never a top-level module, so `from io import BytesIO` stays the standard library's even next to Django's `django/contrib/gis/geos/io.py` — or relative; `import a.b` binds `a`), relative TypeScript paths, the repository's own [workspace packages and tsconfig `paths`](#monorepos-workspace-packages-and-tsconfig-paths) (and `@/`, `~/` aliases), Go import paths to the package directory, Rust paths along the module tree and into the repository's own [crates](#cargo-workspaces-the-repositorys-own-crates), Java classes and static imports. An import binds what the file declares under the name: a symbol, a module-level value, a submodule, or a re-export — followed up to three deep, also through `from m import *`, TypeScript `export { x } from './m'`, `export * from`, `export { x as y }` and barrels that import and re-export; a library name a project module re-exports stays a library name. A specifier that names no project file is a library: a call through it gets no edge. A name a project file exports without a declaration the resolver can see is *unknown*, not a library: method calls on it fall back to the method name.

**Several candidates.** Where more than one symbol qualifies — a method name shared by two classes on an untyped receiver, two build-tag variants of a Go function — the call is linked to each candidate, labelled `ambiguous`, up to `MAX_AMBIGUOUS_TARGETS` (2). With three or more candidates the name says too little and the call gets no edge. Java overloads are first narrowed by argument count.

**Product code calls no tests.** A call in product code that only its name leads to [test code](../reference/mcp-tools.md#test-code) gets no edge (#246). `rows.filter_by(…)` on an untyped `rows` means the database library's, also when the project's only method of that name is a stand-in in a test. The stand-in still counts as a candidate: next to `Feed.fetch_page` and a test's `StubFeed.fetch_page`, `x.fetch_page()` is linked to the first and labelled `ambiguous`. A test calls no stand-in of another test file either (#258): a class in `test_billing.py` is there for the tests in that file. What `conftest.py` or a helper in `tests/` defines is there for all, and the test files of a Go package, which are compiled together, share theirs. Code outside every function of a test file, such as a test block or a table of cases, is test code as well (#274). What an import or a known type proves keeps its edge. So does a call by name alone (C, Ruby, …) to the only plain function of that name: `run_self_test()` is a function of the C program, even in a file called `self_test.c`.

Every CALLS edge records how its target was found in its metadata (`line:<n>;resolved:<label>`); the MCP tools that list callers and callees show it.

**Calls that get no edge are counted.** Each analysis records how many call sites were linked and why the others were not — more than two candidates, the name of a library method, a library target, a call through a variable, nothing in scope, outside any function. `myc analyze` and the MCP `analyze` tool print the counts (on Django 5.1.4: 59,850 call sites linked; 97,651 not: 5,314 with more than two candidates, 4,174 by the name of a library method, 68,032 into libraries, 2,006 through variables, 17,878 with nothing in scope, 247 outside any function). Unlinked call sites whose name a project function, method or class of the same language has are also counted per name, and each caller's own unlinked calls that may reach project code — more than two candidates, a project name nothing in scope binds, a call through a variable, parameter or callback — are recorded with their line (#169; library calls are not). The walks report both as places they could not follow ([below](#walks-that-stop-early)); the names of library methods only where they count callers, since nearly every function maps, copies or joins something. Incremental re-indexing (`analyze_files`) keeps the last full run's record, so its lines can be stale for files changed since.

### The name of a library method (#258)

`payload.items()` on a value of unknown type may be the project's only `items`. More often it is a dict's. A name that the language's own types have a method of is therefore no evidence, and the call gets no edge:

- **Python**: strings, lists, dicts, sets, files, regular expressions, paths, dates, threads and locks, loggers, futures, processes and queues (`items`, `replace`, `read_text`, `info`);
- **JavaScript, TypeScript**: the built-in objects, and `Request`, `Response`, `Headers`, `URLSearchParams` and streams (`map`, `toString`, `json`);
- **Rust**: the common types and traits of the standard library (`clone`, `map`, `collect`, `lock`).

[`library_methods.rs`](../../crates/myceliums-core/src/resolver/library_methods.rs) has the names. What is called on a type (`datetime.now()`) is not among them: `clock.now()` is the project's. A receiver of known type and an import decide as before, and `find_callers` says how many call sites of the name have no edge.

The edges that this rule and the one on stand-ins in other tests remove, judged by a [compiler](#against-a-compiler-219) and, where it says nothing, by reading the call:

| repository | call edges | removed | wrong | right | edges a compiler contradicts, before → after |
|---|---:|---:|---:|---:|---:|
| Myceliums (Rust) | 12,626 | 1,397 | 1,354 | 43 | 12.3 → 2.4 % |
| celery (Python) | 7,673 | 379 | 355 | 24 | 2.8 → 1.7 % |
| flask (Python) | 1,315 | 36 | 26 | 10 | 1.1 → 0.5 % |
| hono (TypeScript) | 1,202 | 77 | 64 | 13 | 2.2 → 0.5 % |
| requests (Python) | 928 | 12 | 11 | 1 | 0.3 → 0.1 % |

The right ones that are lost: `self.replace(…)` in a celery task, `client.open(…)` on a fixture of flask's tests, `child.toString()` in hono's JSX.

### Walks that stop early

`trace_flow`, `find_callers`/`find_callees` (and `myc callers`/`myc callees`) with a depth, and `impact_of_change` (and `myc impact`) never present a cut walk as complete (#169). When they stopped short they add an `Incomplete (N branch(es) not followed)` block — in `find_callers`/`find_callees` after the list, and with `detail: "full"` as the `incomplete` object (`reasons`, `branches_cut`, `next`); elsewhere right under the first line, with one reason per cut and a `Next:` step that is the exact call to continue:

| reason | when | next step |
|---|---|---|
| depth limit | a transitive walk (`depth` > 1, `impact_of_change`, `trace_flow` without a chain) stopped with edges leading further: how many symbols one more step adds, and through which | the same call with `depth`/`max_depth` raised |
| longer chains | `trace_flow` found a chain, and more symbols lie on chains it could still list — up to 5 calls longer than the shortest, within `max_depth` — than `extra_calls` lists | the same call with the `extra_calls` that lists them all; longer chains are outside what `trace_flow` lists (its header names the window), so they are no cut |
| a chain past `max_depth` | `trace_flow` found no chain within `max_depth`, and the depth limit cut the search: it searches on to 30 calls and names the length of the shortest chain there, or says there is none | the same call with exactly that `max_depth` |
| page | the list is paged | the same call with `offset` |
| calls made here got no CALLS edge | a walked symbol makes calls the resolver could not link that may reach project code (callbacks, more than two candidates, unbound names): each with file and line | read those lines |
| call sites named like a symbol here got no CALLS edge | callers the graph may be missing | grep for the name |
| unlinked calls unknown | the index predates the per-call record | `analyze` with `force=true` |
| unlinked call sites unknown | on the callers side (`find_callers`, `impact_of_change`, `trace_flow`'s target): the index predates the record | `analyze` with `force=true` |

Every `Next` call names the repository (`repo_id=…`, `--repo …`). Direct callers (`depth` 1) are the whole answer to "who calls X", so their depth limit is not a reason; their unlinked call sites are. An index built before the per-call record (call record version 0 in the registry) is re-analyzed by the next `myc analyze`, `analyze` or SessionStart hook instead of being reused. On vuejs/core the record adds 122 KB to the index's statistics. Nothing is said when nothing was cut — which still does not make a graph answer complete: it is a heuristic, and for completeness-critical questions the agent guidance (server instructions, the routing block, the `code-explorer` subagent) says to read the source.

### Monorepos: workspace packages and tsconfig paths

A bare specifier is a library unless the repository declares it (#169). Before that, every import of a sibling package — `import { isArray } from '@vue/shared'` in vuejs/core — was a library import, and the calls through it had no edge. The analyzer now reads, besides the source files:

- **workspaces**: `package.json` `workspaces` (an array or `{ "packages": [...] }`), `pnpm-workspace.yaml` `packages` (with `!` excludes), `lerna.json` `packages` (default `packages/*`), at any depth (a workspace root need not be the repository root). Each member's `package.json` `name` is a package of the repository. Its entry is looked for among the indexed files: a declared entry (`source`, `exports["."]` with its conditions in a fixed order — `source`, `import`, `module`, `browser`, `node`, `require`, `development`, `production`, `types`, any other, `default` last —, `module`, `main`, `browser`, `types`) under a build directory (`dist/index.js`, `lib/…`, `esm/…`) stands for the same path under `src/`, since build output is not indexed; then `src/index.*`; then the declared entries as written (a root `index.js` that loads `dist/` comes after `src/index`); then the package's own `index.*`. A subpath (`@acme/store/memory`) goes through `exports` the way Node matches it — an exact key, else the `*` pattern with the longest prefix — then `src/<subpath>`, then `<subpath>`. Of two members with one name, the one sharing more leading directories with the importer wins, then the one outside an `examples`/`fixtures`/`test`-like directory; a remaining tie leaves the name unresolved (the analysis logs such names). Nx and other tools that only use tsconfig `paths` are covered by the next point.
- **tsconfig/jsconfig**: `compilerOptions.paths` and `baseUrl` of every `tsconfig*.json`/`jsconfig*.json` (comments and trailing commas allowed), following `extends` (a relative path, with or without `.json`, or a file of a workspace package such as `@repo/typescript-config/base.json`; never `node_modules`; an array of bases, later ones winning). `paths` targets are relative to `baseUrl`, else to the file that declares `paths`. The aliases apply to the files under the config's directory: the nearest directory with a `tsconfig*.json`/`jsconfig*.json` decides, and a config there that sets no `paths`/`baseUrl` (and extends no file that does) gives its files none — it does not fall back to an ancestor's. An exact pattern beats a wildcard, a longer wildcard prefix a shorter one, and a pattern whose targets name no indexed file falls through. A path that climbs above the repository root, a symlink and a file outside the repository are never read or resolved to.

A bare specifier is tried against the importer's `paths`, then its `baseUrl`, then the workspace packages, then the `@/x`/`~/x` source-root convention; whatever names no indexed file stays a library. A call through such an import is labelled `import`, like any other import. `export *` and `export { … } from` chains are followed across packages as within one (up to three deep).

Editing one of these files makes the index outdated like editing a source file: the check before every answer, `myc analyze` and the SessionStart hook count `package.json`, `pnpm-workspace.yaml`, `lerna.json`, `tsconfig*.json` and `jsconfig*.json` (outside skipped directories) and the `extends` bases the analysis read under other names, which the index records (`index_meta` key `resolution_config_files`).

Measured (#169):

| | before | after |
|---|---:|---:|
| graph-eval monorepo set (`ts-monorepo/`, 25 gold edges, 14 cross-package, 5 through `paths`): recall | 8 / 25 = 0.32 (0.17–0.52) | **25 / 25 = 1.00 (0.87–1.00)** |
| … precision | 8 / 8 | **25 / 25** |
| vuejs/core v3.5.46 (the #163 checkout and index excludes): call sites linked | 3,682 | 5,481 |
| … into libraries | 5,984 | 3,723 |
| … CALLS edges | 2,670 | 3,692 |
| … CALLS edges between two `packages/*` | 138 | 948 |
| … of those, the TypeScript checker resolves a call in the caller's lines to the target (`evals/agent/groundtruth/vue_edges.js`) | 11 | 808 |
| … checker-resolved cross-package call sites inside a function that have an edge (of 1,811) | 9 | 1,162 |

The other five gold sets and the held-out set are unchanged. Of the 810 Vue cross-package edges the change adds, 789 are `import` edges; 797 of the 810 match a checker-resolved call at the edge's line. Of the 13 that do not, 2 are right (`new EffectScope(…)` → the class, where the checker names the constructor) and 11 wrong: 9 are the name fallback for receivers of unknown type, which now reaches values typed by interfaces of another package (`exp.children.forEach(…)` → a test file's `Collection.forEach`), one is `this._app.unmount()` linked `ambiguous` to two wrong methods, and one follows a barrel that imports a name without re-exporting it. A sample of 10 added edges (seed 169) was checked against the source: all 10 right (e.g. `createRoot` imported from `@vue/compiler-dom`, which re-exports `@vue/compiler-core`). The other 127 cross-package edges the checker does not confirm (140 after, of 948) were there before, of 138 (`name-match` and `ambiguous` edges on untyped receivers).

### Cargo workspaces: the repository's own crates

`use store_core::open_store;` names a crate, and only a `Cargo.toml` says which directory that is. Before #262 every crate was a library's: a call into another crate of the same repository had no edge, and no answer said so. The analyzer now reads every `Cargo.toml`, in a workspace or not:

- **Which names count.** The name of a crate means a directory of the repository in the code of a package that depends on it: by `path`, by `store.workspace = true` and `[workspace.dependencies]`, or by `[patch.…]`. A package's own programs, examples, benchmarks and integration tests name its library too. Next to a package that happens to be called `log`, `log::info!` stays the library's.
- **The name in code** is `[lib] name`, else `[package] name` with `_` for `-`, or the name before the `=` of the dependency: `shelf = { package = "store-core", path = "../store" }`.
- **The root file** is `[lib] path`, else `src/lib.rs`. Programs, tests and the like start crates of their own, at the usual places or at the `path` of a `[[bin]]`, `[[test]]` and so on.

From the root files the analyzer builds the module tree as the compiler does: `mod index;` with the file it means (`#[path]` too), `mod tests { … }` as a scope of its own, and in every module what `use`, `pub use`, `extern crate` and glob imports bring. A path is followed in it name by name, however long it is (`a::b::deep()`, #238), through re-exports and any number of preludes (`use shop::prelude::*;`):

- A name in the module comes before a glob import, a variable or an item inside of the function before both. Modules and types, values, and macros are kept apart, so in `symbol::parse(symbol)` the first `symbol` is the module.
- A glob import brings what its module shows to the importer: `pub` and `pub(crate)` items, and private ones to the modules below.
- `crate` is the root of the crate the file is part of, `super` one module up. In edition 2015 a `use` path starts at the root.
- An `impl` block is of the type its name means where it is written, not of a namesake elsewhere, and its methods are found from everywhere.
- Where `#[cfg]` decides between two modules, types, imports or fields of one name, a call leads to each of them, `ambiguous`. Next to a library's alternative the repository's own counts.
- A macro is found in its file and its crate, and through a path, a `use` or `#[macro_use] extern crate`.
- A name that a module of the repository does not visibly declare, such as one that a macro writes, is unknown, not a library's: the walks count the call as one without an edge.

Which method `store.open()` means depends on what `store` is:

- `Arc<Store>`, `Rc`, `Box`, `Cow`, `Pin` and the guards of locks act as the `Store` in them. `store.clone()`, `Arc::new(store)` and `Store::default()` have the type too.
- A `dyn Store + Send`, an `impl Store` and a value of the type parameter `S: Store` have the methods of their traits, also as the field of a `Server<S>`. In an `impl Server<Disk>` the type of that field is unknown.
- A variable begins after its value: in `let line = line.trim();` the second `line` is the one before.

A type also says what is in a value, and the resolver follows how it comes out (#280):

| The type says | It comes out by |
|---|---|
| `Result<Store, E>`, `Option<Store>` | `?`, `unwrap()`, `expect(…)`, `unwrap_or…(…)`, and the patterns `Some(store)`, `Ok(store)` and `Err(error)`, also after `as_ref()`, `ok()`, `map_err(…)` or `context(…)` |
| `Mutex<Store>`, `RwLock`, `RefCell`, `OnceLock`, `Weak` | `lock()`, `read()`, `borrow()`, `get_or_init(…)`, `upgrade()`, with or without an `unwrap()` |
| `Vec<Store>`, `[Store]`, `HashSet`, `impl Iterator<Item = Store>` | a loop, an index, `first()`, `get(…)`, `pop()`, `next()`, also after `iter()`, `filter(…)`, `rev()` or `enumerate()` |
| `HashMap<Key, Store>`, `BTreeMap` | the same, `values()`, `keys()`, `entry(…).or_default()` |
| `(Key, Store)`, `struct Shelf(Store)`, `enum Screen { List(Store) }` | `pair.1`, `shelf.0`, and the patterns `(_, store)`, `Shelf(store)`, `Screen::List(store)` |

Where the type does not say it, as with a `Receiver<Store>`, `Self::Item` or what `map(…)` makes of a value, the value is unknown, not a library's. A call on it goes by the name of the method, or the walks count it as one without an edge.

Editing a `Cargo.toml` makes the index outdated, as editing a `package.json` does.

Measured with rust-analyzer's [index](#against-a-compiler-219). A pair is a function and one that it calls:

| Project | Pairs the compiler knows | … with an edge, before | after | Edges it contradicts, before | after | … labelled `exact`, after |
|---|---:|---:|---:|---:|---:|---:|
| Myceliums | 12,952 | 67.6 % | **98.6 %** | 2.4 % | 1.1 % | 0 of 6,677 |
| ripgrep (`496a9db`) | 5,775 | 59.9 % | **98.6 %** | 4.3 % | 2.0 % | 3 of 4,399 |
| clap (`275db34`) | 12,848 | 22.8 % | **94.2 %** | 14.1 % | 2.3 % | 14 of 9,677 |
| axum (`c53176c`) | 3,492 | 25.6 % | **91.3 %** | 4.1 % | 3.0 % | 4 of 2,698 |
| tokio (`c7f8285`) | 14,339 | 29.3 % | **74.1 %** | 13.9 % | 4.8 % | 31 of 6,152 |
| alacritty (`407c398`) | 3,219 | 69.0 % | **96.8 %** | 4.1 % | 2.2 % | 1 of 2,412 |
| helix (`ffcec2e`) | 8,877 | 48.0 % | **90.7 %** | 8.6 % | 4.1 % | 9 of 4,769 |
| rayon (`599425d`) | 3,787 | 34.4 % | **72.2 %** | 4.4 % | 1.9 % | 5 of 1,780 |
| zellij (`f9f665b`) | 80,542 | 57.1 % | **96.2 %** | 4.5 % | 1.7 % | 17 of 46,816 |
| starship (`93b5897`) | 7,464 | 81.5 % | **96.2 %** | 2.3 % | 1.8 % | 1 of 4,890 |
| typst (`172df91`) | 16,088 | 41.5 % | **80.3 %** | 6.6 % | 4.9 % | 9 of 8,634 |

The rules were made with the first nine: measuring projects that nobody had looked at showed each time what was missing. starship and typst were measured afterwards and changed none of them. helix is measured without the grammars that its build script fetches into the checkout. tokio writes most of its modules and `use` declarations inside of macro calls (`cfg_sync! { pub mod sync; }`), which the analysis does not read, and rayon gives the types of the standard library methods of its own (`numbers.par_iter()`).

The numbers include smaller corrections that the comparison led to: a method with the name of a field (`tester.line_number(false)`), `use { … }` without a path before the braces, and calls in macro arguments whose receiver or path plain names spell out (`assert_eq!(store.count(), 1)`). About half of what is missing in zellij and in Myceliums is called on the parameter of a closure (`stores.iter().map(|store| store.load())`).

## Language families

A call is never resolved to a symbol of another family. A family is a group of languages that call each other directly, with no binding layer:

| family | extensions |
|---|---|
| `js` | `ts`, `tsx`, `mts`, `cts`, `js`, `jsx`, `mjs`, `cjs`, `vue`, `svelte` |
| `c` | `c`, `h`, `cpp`, `cc`, `cxx`, `hpp`, `hh`, `hxx`, `m`, `mm` |
| `jvm` | `java`, `kt`, `kts`, `scala` |
| `python` | `py`, `pyi`, `ipynb` |
| `csharp` | `cs` |
| `elixir` | `ex`, `exs` |
| `powershell` | `ps1` |

Every other extension is a family of its own (`rs`, `go`, `rb`, `swift`, `php`, `lua`, `zig`, `dart`, ...). Calls across any other boundary — FFI, generated bindings, HTTP — are not resolved. (`myceliums_core::language_family` is the table.)

## Resolution labels

| label | meaning | gold set (all languages) |
|---|---|---:|
| `exact` | Determined by the call's syntax and the declarations in view: a method on a typed receiver (`self`/`this`/`super`, `Self`, a class, a variable, field or parameter whose type is declared or constructed in view, a declared return type), a class's static member, a constructor call, an unqualified call to the enclosing class's method (Java). | 172 / 172, precision 1.00 (0.98–1.00) |
| `import` | Bound by an import: an imported name, or a member of an imported module or package (also a workspace package or `paths` alias). | 56 / 56, 1.00 (0.94–1.00) |
| `name-match` | Found by name in the nearest scope where exactly one symbol qualifies: the caller's file, its package (Go) — or, for a call on a receiver of unknown type, the only method of that name in the language family; for languages without call forms, any scope up to the family. | 45 / 45, 1.00 (0.92–1.00) |
| `ambiguous` | Two symbols qualify; the call is linked to both, or in product code to the one that is not test code. | none produced (see below) |

Intervals are 95% Wilson intervals. On the gold set every `ambiguous` case was resolved by receiver typing; the evidence for the label and for the cap of 2 comes from the same fixtures resolved *without* receiver typing (the step-3 row below): there, two-candidate edges were right 33 of 64 times (0.52) and edges among three or more candidates 21 of 104 times (0.20). That is why three or more candidates get no edge. Treat an `ambiguous` edge as "one of these two".

## Measured accuracy

### The gold set

Issue #94 added a gold set: small fixture projects in Python, TypeScript, Go, Rust and Java (`tests/fixtures/graph-accuracy/`) with every symbol and every static call labelled by hand, each edge with a one-line rationale, and every label cross-checked against the language's own toolchain. `cargo run -p myceliums-benchmarks --bin graph-eval` scores the production analyzer against it; the labelling rules are in `crates/myceliums-benchmarks/graph-gold/README.md`.

**Read these numbers with four caveats.**

- **The resolver rules were written while reading these fixtures** (#139). They implement general language rules — scoping, imports, declared types — not fixture-specific cases, but a gold set the rules were developed against measures the rules' coverage of its own constructs, not accuracy on unseen code. See [real repositories](#real-repositories) for an outside check.
- The labels were written by an agent and **have not been reviewed by a human yet**.
- The fixtures are a **stress test**: they deliberately reuse names (`parse`, `get`, `add`, `save`, `render`, `validate`, `map`) across modules, classes and languages, and declare most types.
- The sets are small (43–59 edges per language, 25 in the monorepo set, 274 in all). The intervals below say how little a perfect score on 45 edges proves.

Recorded baseline (`crates/myceliums-benchmarks/graph-gold/baseline.json`), each fixture analyzed as its own repository (`isolated`); with all six fixtures in one index (`polyglot`) every number is identical:

| language | gold edges | extracted | correct | call precision | call recall |
|---|---:|---:|---:|---:|---:|
| Go | 45 | 45 | 45 | 1.00 (0.92–1.00) | 1.00 (0.92–1.00) |
| Java | 59 | 59 | 59 | 1.00 (0.94–1.00) | 1.00 (0.94–1.00) |
| Python | 43 | 42 | 42 | 1.00 (0.92–1.00) | 0.98 (0.88–1.00) |
| Rust | 52 | 52 | 52 | 1.00 (0.93–1.00) | 1.00 (0.93–1.00) |
| TypeScript | 50 | 50 | 50 | 1.00 (0.93–1.00) | 1.00 (0.93–1.00) |
| TypeScript monorepo (#169) | 25 | 25 | 25 | 1.00 (0.87–1.00) | 1.00 (0.87–1.00) |
| **all** | **274** | **273** | **273** | **1.00 (0.99–1.00)** | **0.996 (0.98–1.00)** |

Symbols: 359 of 359 gold symbols are found (Go and TypeScript interface methods are now extracted); the one extra symbol is a local arrow function in TypeScript (`index.ts::handler`), which the gold set leaves out of scope. The one missed edge is `cfg = config.Config.load(text); cfg.get(...)` in Python: `load` is a classmethod returning `cls(...)` with no return annotation, so `cfg`'s type is not declared anywhere.

How each step of #139 moved the numbers (all languages):

| step | isolated P | isolated R | polyglot P | polyglot R | cross-language false edges | wrong-caller false edges |
|---|---:|---:|---:|---:|---:|---:|
| before (#94 baseline) | 0.57 | 0.56 | 0.34 | 0.20 | 45 | 43 |
| 1. caller by position | 0.69 | 0.72 | 0.26 | 0.27 | 160 | 0 |
| 2. + language families | 0.69 | 0.72 | 0.69 | 0.69 | 0 | 0 |
| 3. + scopes, imports, call forms (cap 1 / 2 / 3) | 0.95 / 0.84 / 0.66 | 0.72 / 0.86 / 0.94 | same as isolated | | 0 | 0 |
| 4. + receiver typing (cap 2) | 1.00 | 0.996 | 1.00 | 0.996 | 0 | 0 |

Step 1 alone raised the cross-language count: once callers were attributed to their real language, more calls reached for other languages' symbols. "Cap" is `MAX_AMBIGUOUS_TARGETS`; after step 4, caps 1 and 2 give the same result and cap 3 adds 1 correct and 11 wrong edges (precision 0.96, recall 1.00).

### Real repositories

The gold fixtures cannot show how the rules generalise. Two checks on real code:

**The held-out set** (`crates/myceliums-benchmarks/graph-gold/held-out/`): 52 call sites drawn at random — by a seeded regex sampler, not from myceliums — from flask, requests, gin and hono at the pinned commits of the real-repository retrieval set (#95), 13 per repository, each traced to its target by reading the code; 22 of them call a project symbol, 30 a built-in, a library method or a value. The resolver was spot-checked against these four repositories during #139 (the bullets below), but the sites were drawn afterwards and scored without being looked at first. `graph-eval` reports the set next to the fixture gate whenever the checkouts are present (`real-repos/fetch.sh`); it is never gated. Scored per (caller, callee name) pair:

| | recall (pairs with a project target found) | precision (edges from those callers to symbols of that name) |
|---|---:|---:|
| before #139 (`origin/main`) | 10 / 22 = 0.45 (0.27–0.65) | 10 / 21 = 0.48 (0.28–0.68) |
| after | **21 / 22 = 0.95 (0.78–0.99)** | **21 / 22 = 0.95 (0.78–0.99)** |

The miss: Hono's `Context.redirect` calls `this.newResponse(...)`, and both are class fields holding arrow functions, which the TypeScript extractor does not extract as methods. The wrong edge: flask's `app.send_static_file(...)` on an untyped `app` fixture is linked to both `Flask.send_static_file` and `Blueprint.send_static_file` (`ambiguous`). These labels are an agent's, not yet reviewed; 22 positive pairs give wide intervals.

**Java** (#177, spring-framework v7.1.0, labels by an agent, not reviewed yet). Two sets, because the first one was used to develop the resolver:

- *The held-out set* (`held-out/java-spring-heldout.json`): 60 call sites drawn at random from the production sources (`sample_java_sites.py --heldout`, seed 4177) **after** the #177 resolver changes were frozen, traced by reading the code, scored once. These are the Java numbers to quote.
- *The dev set* (`held-out/java-spring-dev.json`, seed 177): 60 random sites plus 5 per hard Java case from targeted strata. The five binding fixes below were found by reading its misses, so its scores are development numbers, not an estimate for unseen code; earlier versions of #177 reported them as held-out, which they were not.

| set (random sites only) | recall | precision |
|---|---:|---:|
| **held-out, after #177** | **30 / 31 = 0.97 (0.84–0.99)** | **31 / 36 = 0.86 (0.71–0.94)** |
| dev, random stratum, after #177 | 32 / 33 = 0.97 (0.85–0.99) | 35 / 38 = 0.92 (0.79–0.97) |
| dev, targeted strata, after #177 | 24 / 28 = 0.86 (0.69–0.94) | 26 / 31 = 0.84 (0.67–0.93) |

On the held-out set, all six errors come from overloads with the same number of parameters (#186): five `ambiguous` edges to an overload the argument types rule out (`Assert.notNull(x, "msg")` → also `notNull(Object, Supplier)`; `ClassUtils.getUserClass(Object)` → also `getUserClass(Class)`), and one miss where three overloads take three arguments (`batchUpdate(String, List, int[])` next to `batchUpdate(String...)`), which gets no edge.

Before #177, `myc analyze` did not finish on spring-framework. Resolving `class X extends Outer.Base` looked up `Outer` among X's own members. That lookup resolved X's bases again, with the recursion depth reset to 0, until the stack overflowed 5 s in, after parsing. On the dev set's 100 counted pairs (all strata), fixing that alone gives recall 47/61 and precision 52/58. The five binding fixes raise that to 56/61 and 61/69:

- annotation elements are methods, so `ann.methodMode()` gets a target;
- a Java local or field does not hide a method of the same name (`int suspend = suspend(tx)`; `hints.reflection()` where the class also has a field `reflection`);
- `Outer.this.m()` is a call on the enclosing instance;
- a varargs overload takes any number of trailing arguments (`get("/")` was bound to `get(URI)` alone);
- a bodiless method whose annotations stand on their own line keeps its parameter count.

Per case on the dev set (all strata; development numbers). "Targets reached" counts every gold target: for a dispatch call, that is the interface or abstract method plus every implementation the call may run.

| case | pairs | recall | precision | targets reached |
|---|---:|---:|---:|---:|
| interface / abstract dispatch | 18 | 15 / 18 | 16 / 17 | **0.21** |
| overloads | 19 | 16 / 19 | 19 / 26 | 0.46 |
| generics | 7 | 1 / 5 | 1 / 2 | 0.06 |
| nested and anonymous classes | 27 | 14 / 17 | 16 / 16 | 0.38 |
| lambdas | 8 | 6 / 6 | 7 / 9 | 0.37 |
| static imports | 5 | 5 / 5 | 5 / 7 | 0.83 |
| Spring-injected fields | 5 | 4 / 4 | 4 / 4 | 0.31 |
| library base classes | 6 | 1 / 1 | 2 / 2 | 1.00 |
| none of these | 39 | 16 / 16 | 17 / 17 | 1.00 |
| method references (not counted) | 5 | 0 / 2 | — | 0.00 |

**Dispatch recall is per call, not per implementation.** A dispatch pair counts as found when an edge reaches any accepted target, and that target is almost always the interface or abstract method. Only 21% of dispatch targets get a CALLS edge on the dev set, and 27% on the held-out set (7 dispatch pairs). Dispatch (#190, [below](#dispatch-190)) reaches the implementations without adding CALLS edges. The dev set's other gaps: receivers typed through generics (`List<DataBuffer>.get(0).factory()`, `C extends AbstractMessageListenerContainer`; #187), overload sets of one arity (#186), and method references, which produce no edge (#188).

**Cost on spring-framework** (release build, embeddings off, one run on a shared machine): 9,688 files, 144,051 symbols, 158,733 CALLS edges (433,905 relationships), 181,592 call sites linked and 342,129 not (311,711 into libraries); discover 0.5 s, parse 5.0 s, resolve and store 18.4 s, communities 3.1 s, processes 0.9 s; 30.4 s wall, 3.06 GB peak RSS (sampled once a second: 0.94 GB after parsing, 1.34 GB while resolving, 1.87 GB for communities).

### Against a compiler (#219)

A [SCIP index](scip-indexes.md) says for every name which definition the compiler sees, so the edges found without it can be checked without labelling them by hand. In four repositories (gin, hono, flask, requests) the resolver finds 5,641 call edges in the files the index covers. The index says nothing about at least 493 of them; of the others it confirms 5,066 of 5,148, 98.4 %:

| label | edges | removed by the index |
|---|---:|---:|
| `exact` | 1,973 | 1 |
| `import` | 1,482 | 0 |
| `name-match` | 1,939 | 37 |
| `ambiguous` | 247 | 44 |

It has 237 more, 173 of them in gin, where many calls go through an interface. `graph-eval --held-out real-repos --scip <directory>` measures this again; `<directory>` holds one `<repository>.scip` per checkout.

### Dispatch (#190)

A call through an interface, abstract or overridden method keeps its CALLS edge to the declaration the receiver's static type binds. The analysis also records an **OVERRIDES** edge from every method to each base-class, interface or trait method it overrides, up the whole hierarchy. Go embedding does not override. Which methods may override which follows the language:

- everywhere: static and private methods and constructors neither override nor are overridden;
- Java: a `final` method is not overridden; interface `default` methods are (as methods with a body);
- Kotlin: a class's method only when it is `open`, `abstract` or a non-`final` `override`, and only by an `override` (interface methods are open);
- C#: a class's method only when it is `virtual`, `abstract` or a non-`sealed` `override`, and only by an `override`; a `new` method hides it and gets no edge; an interface's methods are implemented by any method of the name;
- Rust: a trait's methods by the methods of `impl Trait for Type`, not by a namesake in another type's `impl`; TypeScript: a class implements an interface only when it says `implements`, not by its shape.

Parameters must agree: the count wherever both signatures give it, and in Java, Kotlin, C# and TypeScript each parameter's type, compared without generic arguments, package or namespace qualifiers and nullability (`Map<String, Object>` is `Map`). A type parameter of the method or its class matches any type (`Converter<S, T>.convert(S)` is implemented by `convert(String)`), and so does a parameter whose type the signature does not give. When several same-arity overloads of a base class still fit (an override `handle(X)` with a type parameter `X`, next to `handle(String)` and `handle(Integer)`), the ones whose types agree exactly win. If that still leaves several, each gets an edge marked `ambiguous-overload`, with a confidence of at most 0.2. Dispatch is derived from CALLS and OVERRIDES when a tool walks the graph, never stored as CALLS:

- callers of an implementation (`find_callers`, `impact_of_change`, `myc callers`, `myc impact`) include the callers of every method it overrides;
- callees of a call (`find_callees`, `trace_flow`) include the implementations of the method it binds, at most 8 per call in a list (the rest are counted in `Incomplete`; `trace_flow` searches all of them);
- `explain_symbol` lists what a method overrides and its implementations; `find_dead_code` does not list an implementation of a called method.

Such a hit has the status `resolved: dispatch`, and its provenance goes in a field of its own (`dispatch: via I.m, confidence c`; in compact lines, `(dispatch via I.m, confidence c)`). The confidence is a fixed table, not a fitted probability:

| implementations of the overridden method | 1 | 2-3 | 4-8 | 9-16 | more |
|---|---:|---:|---:|---:|---:|
| interface or abstract method | 0.9 | 0.8 | 0.6 | 0.4 | 0.2 |
| method with a body of its own | 0.7 | 0.6 | 0.5 | 0.3 | 0.1 |

Not followed:
- overrides of the methods every object has (`toString`, `equals`, `hashCode`, `clone`, `finalize`; C# `ToString`, `Equals`, `GetHashCode`; JS `toString`, `valueOf`, `toJSON`; Python `__str__`, `__repr__`, `__eq__`, `__hash__`, ...). They are recorded, with `universal` in the edge metadata.
- `ambiguous` CALLS edges: two namesakes, or overloads the argument count does not tell apart. Following both on the dev set added 20 wrong targets for 7 right ones.
- `super.m()` calls from an override of `m`.

In languages whose extractor records no call forms (C#, Kotlin), a call matched by name to a method and its overrides links the method they override, which dispatch then follows; before, three or more such candidates got no edge.

**Dispatch reaches every override of the bound method, also those in classes that are not subtypes of the receiver's static type** (#194). When the receiver's class inherits the method, overrides in sibling classes are listed too.

Measured on spring-framework (graph-eval, never gated). "Targets reached" counts gold targets that a CALLS edge or dispatch reaches. "Dispatch targets" are the implementations dispatch adds to a pair's CALLS edges; one the gold does not list is wrong. Each row gives the labels as committed → the corrected labels (`held-out/label-corrections.json`, below):

| set | targets reached, CALLS only | with dispatch | dispatch precision |
|---|---:|---:|---:|
| dev, dispatch case (18 pairs; development numbers) | 0.21 → 0.21 | **0.64 → 0.64** | 33/33 → 33/33 |
| dev, all 100 counted pairs | 0.50 → 0.49 | 0.76 → 0.76 | 33/34 → 34/34 |
| **held-out, dispatch case (7 pairs only)** | 0.27 → 0.24 | **0.97 → 0.97** | 21/24 → 24/24 |
| **held-out, all 60 pairs** | 0.59 → 0.55 | **0.96 → 0.97** | **21/29 = 0.72 (0.54–0.85) → 25/29 = 0.86 (0.69–0.95)** |

CALLS precision and recall are the same in both arms, on both sets and on the fixtures (held-out 0.86 / 0.97). The held-out set has only 7 dispatch pairs, so its intervals are wide. It was first scored once with the code as frozen; the numbers above come from the version after review (modifier and parameter-type rules), which gives the same held-out and dev results. The held-out set is therefore no longer unseen.

All 4 wrong held-out targets on the corrected labels are sibling overrides (#194): `ClassEmitter.begin_method` called on a `BeanMapEmitter` reaches four transformer classes. On the five fixture languages, dispatch adds 9 targets (Java 3, TypeScript 3, Rust 2, Python 1), and the gold accepts all of them.

**Label corrections.** Reviewing the wrong dispatch targets found 4 gold targets the held-out labels missed under their own rule ("every override of it in the repository") and 1 on the dev set:
- three implementations of `MultiValueMap.add` in the JMH benchmark sources;
- an implicit-this call whose subclass override was left out, unlike two other pairs of the set;
- an override in test sources (dev set).

They live in `crates/myceliums-benchmarks/graph-gold/held-out/label-corrections.json`, each with its source lines and rationale; the sets themselves are unchanged. graph-eval reports both versions. Only omissions some tool hit were found this way; an omission that no edge reaches stays unseen.

What stays out:
- the 12 implementations of `Decoder.decode` behind an `ambiguous` edge on the dev set (two four-parameter overloads);
- implementations of library interfaces (no project declaration to link);
- dispatch restricted to the receiver's subtypes (#194).

**Cost.** On spring-framework (debug build, embeddings off, a shared machine) the analysis records 15,015 OVERRIDES edges next to 160,114 CALLS edges, and the override pass takes 0.8 s. Four analyses each, alternating with `origin/main` on a loaded machine: 105–108 s after, 92–104 s before, about +6% at the medians. Storing the extra edges is the rest. CALLS edges go from 158,733 to 160,114 through the Kotlin changes: member calls are named by the method, and calls to a method and its overrides link the method.

**Whole-repository changes** (CALLS edges, each repository analyzed on its own):

| repository | language | edges before | after | after: exact / import / name-match / ambiguous |
|---|---|---:|---:|---|
| flask | Python | 1,609 | 1,306 | 378 / 395 / 400 / 133 |
| requests | Python | 1,175 | 903 | 291 / 511 / 87 / 14 |
| gin | Go | 3,120 | 2,250 | 1,154 / 11 / 1,041 / 44 |
| hono | TypeScript | 1,333 | 1,220 | 152 / 557 / 447 / 64 |
| django 5.1.4 | Python | 65,808 | 44,641 | 19,693 / 18,513 / 4,733 / 1,702 |

Before #139, 41% of the edges in the first four were `ambiguous` and none `import`. Spot checks made during development (an agent reading the code): a uniform sample of 40 new edges had 38 correct, both wrong ones `ambiguous` fan-outs on untyped receivers; of 53 sampled dropped `name-match` edges, 35 were wrong before (the wrong caller, a call line outside the caller, a library method linked to a project one), 7 went through a parameter, loop variable or dynamically imported name, 1 moved to the interface method it statically binds to, and 10 were real misses, 9 of which were fixed (package re-exports, an absolute import matched to a test fixture's module of the same name, functions nested in methods, Go named slice types). An independent review of #144 (72 hand-traced pairs) found further general gaps, fixed in the same PR: module-level values and names a project module exports without a visible declaration were treated as libraries (flask's `current_app`), TypeScript `export … from` re-exports were not followed, `import a.b` bound `b`, and a chain on a typed receiver fell back to name matching after a library member (gin's `c.Writer.Header().Set()`). Its re-check found the opposite gap: a member a typed class does not declare counted as a library call even when the class has an unresolved project base, or (Rust) implements a project trait in another file — those calls now fall back to the name rules. Diffing whole-repository edges before and after that change exposed four more binding errors, also fixed: an absolute Python import matched a module inside a package (`import json` in flask bound `flask/json/__init__.py` itself; empty `__init__.py` files were not seen), `export { Hono as HonoBase }` was not followed, a library name re-exported by a project module was not a library name, and members of two same-named classes in one directory were mixed (gin's build-tag twins; Hono's `super(...)` linked the class's own constructor). On flask, requests, gin and hono the re-check removed 12 wrong edges, added 4 right ones and turned 3 `ambiguous` pairs into `exact` edges. On Django it adds name-matched edges from classes whose base is a parameter; as for any untyped receiver, some are wrong (`self.through(...)` → `ManyToManyDescriptor.through`).

The fallback for receivers of unknown type stays the weak spot: `ep.load()` on an entry point linked to the only project method named `load` is labelled `name-match` and wrong. Untyped code — most Python and JavaScript — relies on this fallback for its method calls.

**Cost.** Analyzing Django 5.1.4 (2,788 files, 41,842 symbols, ~157,000 call sites; debug build, embeddings off, two runs each): 51.6–54.1 s and 1,164–1,176 MiB peak RSS before (`origin/main`), 54.5–55.9 s and 1,098–1,129 MiB after (analysis time; a shared machine, so runs vary by a few seconds). Base classes and open hierarchies are memoised per class; without that the re-check's fallback cost Django 1–5 s more (the #139 commit message's "55–59 s vs 60 s": the memoised re-check head against the same head without memoisation, measured in another session than the before/after figures above, so the two pairs are not directly comparable).

### Uses without a call (#220)

Much of a program runs without a call in its source: `rows.map(parse)` runs `parse`, a framework renders `<UserCard />`, a test runner runs the body of `test("…", () => { … })`. The analysis records a **LEADS_TO** edge from the code that uses a definition to the definition, and every walk follows it like a call: `find_callers`, `find_callees`, `impact_of_change`, `trace_flow`, `explain_symbol`, `get_review_context`, `explore_code`, `myc callers`/`callees`/`impact`. CALLS edges stay exactly as they are, and a pair that has a CALLS edge gets no LEADS_TO edge.

An answer says how the code uses the target and in which line, `(value, line 8)`; with `detail: "full"` the word is in `resolved` and the line in `used_line`:

| word | the code | languages |
|---|---|---|
| `value` | hands the function over: an argument, the right side of an assignment, an element of a list or table, a returned value | TypeScript/JavaScript (`parse`, `this.save`, `save.bind(this)`), Python (`parse`, `self.save`), Go (`parse`, `s.save`, `pkg.Save`), Rust (`parse`, `Self::parse`), Java (`this::save`, `User::new`), Kotlin (`::save`), C# (`Select(Parse)`, `Click += OnClick`, `[MemberData(nameof(Cases))]`), C and C++ (`parse`, `&parse`), PHP (`save(...)`, `[$this, 'save']`, names given to `usort` and the like), Ruby (`method(:save)`, `before_action :auth`) |
| `component` | renders it: `<UserCard />` | TypeScript/JavaScript with JSX |
| `decorator` | is decorated with it: `@cached`, `@app.route("/")` | Python, TypeScript |
| `top-level` | calls it, but outside every function: in a script, a test block, the initializer of a field | all |
| `route` | answers requests with it: `app.get("/users/:id", showUser)`, `@GetMapping("/users/{id}")` | [see below](#routes-and-events) |
| `event` | sends an event that it listens to: `bus.emit("user.created")` | [see below](#routes-and-events) |

The edge starts at the function around the use, else at the class whose body it is in, else at the **file**. A file in a caller list has the kind `File`, and its line is that of the use: `board.test.ts File :4 (top-level, line 4)`. That is how the tests of a function show up in projects whose test blocks are no functions (Jest, Vitest, Mocha, RSpec).

**Precision first.** An edge needs exactly one definition by the scopes of the language or by a [SCIP index](scip-indexes.md). A parameter or variable of that name, a receiver of unknown type, or several candidates give no edge. An export (`export default save`, `module.exports = { save }`) hands nothing over and does not count, nor does the string of a C# `nameof(Save)` outside an attribute or `GetMethod(…)`. In C and C++ the file, or a header it includes, must declare the function. A call outside every function that has a receiver (`tasks.register(…)` in a Gradle file) counts only in Python, TypeScript/JavaScript, Go, Rust and Java, where the analysis knows the receiver.

**Measured** (precision only; what is missed is not counted). Two random samples of 110 edges with fixed seeds, drawn in turn from 22 public repositories so that no large one fills them, 198 different edges, each read in the source: 87 `value` in 19 repositories, 30 `component` in 2, 28 `decorator` in 1, 53 `top-level` in 18. All 198 lead to the right definition. (Earlier samples of about 260 edges found three wrong ones, whose causes are fixed: a C# `nameof` of a class linked to its constructor, and `tasks.register(…)` in two Gradle files linked to a function `register` of the project. The second sample was drawn after the last fix.) One edge starts at the file though the use is in a function: the C parser does not see that function. Spring Framework gets 3,802 such edges beside 160,114 calls; finding them takes 0.08 s of an analysis of 5.6 s.

#### Routes and events

**A route is a symbol** of the kind `Route`, named as the code registers it: `GET /users/:id`. It leads to everything that runs for it: middleware, the handler, and what a handler written in place calls. So `myc callees "GET /users/:id"` names the handler, `myc impact createUser` ends at the route, a traced process starts there, and a search for `POST /login` finds it.

| language | routes |
|---|---|
| TypeScript, JavaScript | a router or app of Express, Koa, Fastify (also `route({ … })`, as in hapi), Hono, Elysia, polka, restify; the decorators of NestJS; the files of Next.js (`route.ts`, `pages/api`) and SvelteKit (`+server.ts`) |
| Python | Flask and FastAPI decorators, `add_url_rule`, Django's `path`, `re_path` and `url`, the routers of Django REST framework, Starlette, aiohttp |
| Java, Kotlin | Spring MVC and WebFlux, JAX-RS, Micronaut; Ktor, Javalin, Spark |
| Go | `net/http`, gorilla/mux, gin, echo, chi, fiber, iris |
| Ruby | Rails (`resources` as `rails routes` lists them, `namespace`, `scope`, `member`, `collection`), Sinatra |
| PHP | Laravel, Slim, Symfony attributes |
| C# | ASP.NET Core controllers and `MapGet` with `MapGroup` |
| Rust | axum, actix-web, Rocket |

The name joins the prefixes that the file knows: `app.group("/v1")`, `Blueprint(url_prefix="/auth")`, `@Controller("articles")`, a nested `scope`. A prefix from another file (`app.use("/api", users)`, `include_router(users, prefix="/users")`) is missing in the name. Test files register no routes.

**An event** has no symbol: the code that sends it leads to the listeners registered for that name anywhere in the project, `bus.on("user.created", sendWelcome)`, `@OnEvent("user.created")`. The name is all that connects the two sides, so a name of one word (`data`, `close`, `change`) counts for nothing, nor does an event with more than 8 listeners; listeners in test files are left out. Spring's `publishEvent(new OrderPaid(…))` leads to the `@EventListener` methods that take an `OrderPaid`. In Electron, `ipcRenderer.send` leads to `ipcMain.on` and `webContents.send` to `ipcRenderer.on`, not to an emitter of the same name inside one process. A listener with an annotation is reached from its file, also when no code of the project sends the event.

**Measured.** 13 public applications implement the same API ([RealWorld](https://github.com/gothinkster/realworld)) with actix, ASP.NET Core, axum, Django, Express, FastAPI, Flask, gin, Laravel, NestJS, Rails, Slim and Spring: 239 of their 245 routes lead to a handler. In Discourse, 1,365 of 1,670 do. A handler written in place that calls nothing of the project leads nowhere: 86 of the 92 routes of the Ktor samples. Precision: 160 route edges drawn at random from 23 repositories and read in the source had one wrong one, a filter of WebFlux (`accept(…)`) taken for a handler, whose cause is fixed. Four repositories have 360 edges from code that sends an event, most of them MarkText, an Electron application; the 53 that were read are right. The analysis of spring-framework takes as long as before (8.9 s).

Not modelled: a handler that is a member of an object built elsewhere (`http(api.posts.browse)`); paths and event names in constants; the event classes of Laravel; Phoenix, Play, Vapor and Tornado; components in the templates of Vue and Svelte files; a function given to a parameter and called there (the edge ends at the function that hands it over); uses inside a function that is no symbol of its own (one nested in an arrow component, an arrow function in a class field) start at the definition or file around it; Python properties read in a value position count as `value`; Swift, Dart, Lua, Zig, PowerShell, Elixir, Scala and Objective-C have `top-level` only.

### References by name (#179)

Code often reaches a class without calling it: `Class.forName("a.b.C")`, `@ConditionalOnClass(name = "a.b.C")`, a Spring `META-INF/spring.factories` or `META-INF/spring/*.imports` file, a ServiceLoader file in `META-INF/services/`, an XML bean's `class="a.b.C"`, a properties or YAML value, Django's `import_string(settings.X)` with `X = "pkg.mod.Name"` in the settings module. The analysis records a **REFERENCES** edge from each such place to the symbol it names (`extraction_method: "name-ref"` in the metadata, with file, line, the name as written and the line's text). `find_callers`, `find_callees`, `impact_of_change` and `trace_flow` list them in a section of their own, never as callers.

What links (precision first; exact names only, nothing fuzzy):

- **In code** (Java, Kotlin, Python): a string literal whose whole content is the name. `"see a.b.C"`, f-strings, byte strings and comments do not count, nor does a literal joined to another by `+` or, in Python, by adjacency on one line (`Class.forName("a.b.C" + "$Inner")` names no `a.b.C`; a name list split as `"a.b.X, " + "a.b.Y"` is lost with it).
- **In config files** (`*.properties`, `spring.factories`, `META-INF/spring/*.imports`, `META-INF/services/*` and its file name, `*.xml`, `*.yml`/`*.yaml`, `*.toml`/`*.cfg`/`*.ini`): a whole dotted token, the longest run of identifiers and `.`/`$` (and one `:attr`), outside comments (`#`/`!`/`;` lines, YAML ` #`, XML `<!-- -->`). `logging.level.a.b.C` is one token and does not name `a.b.C`; a token inside a path (`a/b/C.xml`) is skipped. Keys are not interpreted: a value names a class under any key (`description: a.b.C` links like `class: a.b.C`), and a key that is a qualified name (`spring.factories`' `a.b.Interface=…`) links too.
- **The name must be the full qualified name.** Java and Kotlin: the file's `package`, the enclosing types and the type, as canonical (`a.b.Outer.Inner`) or binary name (`a.b.Outer$Inner`); a method or field only as `a.b.Type#member` (every member of that name: a field and its namesake methods all link). Python: the module path (from the outermost directory of a run of directories with an `__init__.py`, empty ones included), enclosing classes and the class, function or method; also the entry-point form `pkg.mod:func`. A short name, a partial path, a package or module name, a different case, a local or anonymous class never link.
- **Logger categories count**: a logger named after a class (`LogFactory.getLog("a.b.C")`, log4j's `<Logger name="a.b.C">`) names that class and links, like any other reference (`logging.level.a.b.C` does not: it is one longer token).
- A string in code links only to its own language family; a config file to Java, Kotlin or Python symbols. A name more than 8 symbols carry links none.
- The edge starts at the innermost symbol around the string, else at the file: a config file, or module-level Python (a settings module). Config files that name a symbol are indexed as file nodes (language `properties`, `name-list`, `xml`, `yaml` or `ini`) with no symbols; other config files are not indexed. Build and hidden directories, `include`/`exclude` and the size limit apply as to source files.

Not modelled: names assembled at run time (`"a.b." + name`, f-strings), names in other languages (C# `Type.GetType`, Ruby `constantize`, PHP class strings, Scala), Python modules as targets (`ROOT_URLCONF = "mysite.urls"`, `INSTALLED_APPS` entries naming a package), the indirection through a setting (`import_string(settings.X)` gets no edge to `X`; the settings line names the class), and config formats not listed above (JSON, `.conf`, Gradle files other than `*.gradle.kts`, which is Kotlin).

**Measured** (precision only; a debug build on a shared machine, embeddings and communities off):

| repository | edges | from strings | from config files | config files indexed | sample (seed 179) | correct |
|---|---:|---:|---:|---:|---|---:|
| spring-framework v7.1.0 | 1,611 | 191 | 1,420 (1,337 XML) | 514 | 20 XML, 12 string, 8 other config | 40/40 (0.91–1.00) |
| Django 5.1.4 | 647 | 646 | 1 | 1 | 15 at random | 15/15 (0.80–1.00) |

`crates/myceliums-benchmarks/graph-gold/held-out/sample_name_refs.py` draws the samples from a dump of all edges (regenerated from the checkout by `myc analyze` and the ignored test `name_refs::sampling_dump`, as the script says), in a fixed order with seed 179. An agent labelled them after the rules were frozen, by reading each line and the target's package, enclosing types and declaration (`name-refs-samples.json` there; `labelled_by: agent`, not reviewed by a person; not tuned on). An earlier draw from the code before the concatenation rule, in another order, had 39/40. Its wrong edge was `PreComputeFieldFeature`'s field pattern `"org.springframework.core.NativeDetector#inNativeImage"` linked to the method `inNativeImage(Context...)`. That error class remains: `Type#member` links the field and every method of the name. One Spring sample edge is a log4j logger category. 1,388 of the Spring edges start in test sources or resources (XML bean definitions of test contexts); Django's include the `@override_settings` lists of its test suite. The Django case of the agent eval: `django/conf/global_settings.py:600` (`DEFAULT_EXCEPTION_REPORTER = "django.views.debug.ExceptionReporter"`) now names `ExceptionReporter`, which `get_exception_reporter_class` loads with `import_string`. Recall is not measured.

**Cost.** On spring-framework the pass after parsing (walk for config files, read them, link) takes 0.41–0.42 s of a 94–107 s analysis, the literal scan during parsing 0.2 s of CPU (single-threaded, debug; it runs in the parallel parse); on Django 0.15–0.23 s and 0.1 s. CALLS edges and graph-eval are unchanged.

## What is modelled, and what is not

No type inference: a receiver's type is known only when a declaration in view says it. What each language's extractor provides, and the main blind spots:

| language | modelled | not modelled |
|---|---|---|
| Python | call forms; `import`/`from … import` (absolute, relative, `*`, re-exports); parameter annotations, assignments, module-level annotated values, `self.x = …` fields, `cls` in classmethods; return annotations; base classes | untyped parameters (most real code: method calls fall back to the name); bases that are parameters or call results (members fall back to the name); return types without annotations; `super()` beyond the first base; decorators that replace functions; `__getattr__`, monkeypatching |
| TypeScript / JavaScript | call forms, `new`, `super(...)`; named, default and namespace imports, `require`, `export … from` re-exports; parameter, variable and field annotations, constructor parameter properties, `this.x = …`; declared return types; `extends`/`implements`; interface and abstract methods | inferred types (`const x = f()` where `f` declares no return type); types of destructured values; class fields holding arrow functions are not methods (no symbol, no caller); calls inside top-level arrow functions passed as arguments (`describe`/`it` callbacks) have no named caller: their file is it ([uses without a call](#uses-without-a-call-220)) |
| Go | call forms; import paths to package directories, aliases, dot imports; receivers, parameters, `:=`/`var` declarations, composite literals, struct fields; result types; embedding; interface method sets | interface dispatch links the interface method, not implementations; type parameters; variables holding closures; build tags (a type declared in two variant files: calls inside each file stay in it, a call from elsewhere links one variant) |
| Rust | call forms, paths (`Type::f`, `a::b::f`, `Self::f`); `use` paths, `mod`, `extern crate`, other crates of the repository; parameters, `let` bindings, statics and consts, struct fields; return types (`-> Self`); pointers and guards (`Arc<T>`, `Box<T>`); what comes out of a `Result`, an `Option`, a lock, a list, a map or a tuple, by `?`, `unwrap()`, a loop or a pattern; trait objects, `impl Trait` and type parameters by their traits; `impl Trait for Type` (trait default methods; its methods override the trait's, so dispatch reaches them); calls written in macro arguments (bare calls, and those whose receiver or path is spelled out in names: `store.count()`) | items inside of a macro call (`cfg_rt! { mod task; }`), which are not in the index; the parameters of closures, and what a closure makes of a value; type arguments (`Server<Disk>`) and associated types (`Self::Item`); methods reached through a `Deref` of the project's own; other calls inside macros; trait impls for library types |
| Java | call forms, `new`, `super(...)`; class, static and wildcard imports, same-package classes; parameters, locals, `var`, fields, record components; return types; `extends`/`implements`; implicit `this`, `Outer.this`; annotation elements; overloads by argument count, varargs included; methods apart from variables and fields of the same name | overloads with the same count (needs argument types); generics (type arguments, type-parameter bounds); types of lambda parameters; members inherited from library classes; static wildcard imports |
| other languages | caller by position, language family, scope preference (file, imports, directory, family) | call forms, receivers and bindings: a call on an object may link to any function or method of that name; their accuracy is not measured |

For every language: a CALLS edge links dynamic dispatch to the statically bound declaration (`self.render_row()` in a base class goes to the base class's `render_row`; `sink.write()` on a `Sink` interface goes to `Sink.write`). The walks add the overrides through OVERRIDES edges ([dispatch](#dispatch-190)): `find_callers` on `ConsoleSink.write` lists the callers of `Sink.write`, marked `dispatch via Sink.write`. Dispatch reaches every override of the bound method, also those in classes that are not subtypes of the receiver's static type (#194). Calls through function values, callbacks, reflection and dynamic imports have no static target and no CALLS edge; the function that is handed over gets a LEADS_TO edge from the code that does so ([uses without a call](#uses-without-a-call-220)), and a class loaded by a literal qualified name gets a REFERENCES edge instead ([references by name](#references-by-name-179)).

## Interpreting results: confidence guidelines

### Higher confidence

- `exact` and `import` edges.
- `name-match` edges between functions in the same file or package.

### Verify

- `ambiguous` edges: one of the two targets is usually wrong.
- `name-match` edges for a method call on an untyped value (`x.load()` where nothing declares `x`), or on an instance of a class with an unresolved base: the method may belong to a library type.
- Callers and callees in languages without call forms (see the table above).
- Hits marked `dispatch via …`: a call through an interface or base method may run this implementation. The lower the confidence, the more implementations share the call.

### Missing edges

A missing edge is now the more likely error, especially in untyped code: a method call on a value of unknown type gets no edge if three or more classes share the name or a library type has it; a call through a variable, parameter or callback never does; an implementation gets no callers through a library interface or through an `ambiguous` call. "No callers" does not mean "unused": `find_callers`, `find_callees`, `trace_flow` and `impact_of_change` list the call sites they could not follow in their `Incomplete` block ([walks that stop early](#walks-that-stop-early)).

## Recommended practices

1. **Check the resolution label.** `exact` and `import` are almost always right; `ambiguous` needs a look at the code.
2. **Type annotations pay off.** In Python and TypeScript, an annotated parameter or return type turns a name guess into an `exact` edge.
3. **Verify impact analysis on edits to methods with common names** in untyped code: the fallback links by name.
4. **Give the analysis a [SCIP index](scip-indexes.md)** when a wrong or missing edge is expensive, or in Go code with many interfaces.
5. **Trust the call graph for exploration, verify for decisions**: for "is it safe to refactor this?", combine it with your IDE's references and the tests.

## Future work

- Dispatch restricted to subtypes of the receiver's static type (#194), and through `ambiguous` overloads once argument types select them (#186).
- Java: overloads selected by argument types (#186), generics (#187).
- Return types without annotations: a function whose body returns a constructor call (`return cls(...)`) could type its result.
- Call forms and bindings for C/C++, C#, Kotlin, Swift and the other extractors.
- A human review of the gold labels (the Java held-out set of #177 has none yet).
