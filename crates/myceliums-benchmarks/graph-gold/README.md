# Graph-accuracy gold set

Hand-labelled symbols and CALLS edges for the fixture projects in
`tests/fixtures/graph-accuracy/` (Python, TypeScript, Go, Rust, Java, and a
small TypeScript monorepo). The
`graph-eval` binary runs the production analyzer over those fixtures and
scores what it extracts against these labels.

```sh
cargo run -p myceliums-benchmarks --bin graph-eval                      # report
cargo run -p myceliums-benchmarks --bin graph-eval -- --check-baseline  # gate, as CI runs it
cargo run -p myceliums-benchmarks --bin graph-eval -- --update-baseline # re-record
cargo run -p myceliums-benchmarks --bin graph-eval -- --held-out spring-dev  # only the real-repository sets whose file name contains spring-dev
cargo run -p myceliums-benchmarks --bin graph-eval -- --held-out real-repos --scip <dir>  # with <dir>/<repository>.scip, and compared with the edges found without (#219)
```

The run is offline and needs no model weights. It prints Markdown tables
(per language, per resolution label, per tag, every false positive and
negative; precision and recall with 95% Wilson intervals) and writes
`report.json` here (git-ignored). `baseline.json` is the committed
reference.

## The CI gate

The Retrieval Quality workflow runs `graph-eval --check-baseline` on every
push and pull request (since #139). It fails the build when

- overall CALLS precision or recall, in either setup, drops by at least
  **0.02** (about five of the 274 gold edges) **and** the paired bootstrap 95%
  interval of the drop lies wholly below zero — the retrieval gate's rule
  (`benchmarks/METHODOLOGY.md`, "The CI gate"); recall pairs the gold edges,
  precision the union of the edges either run extracted
  (`src/graph_eval/gate.rs`);
- any CALLS edge in the `polyglot` run connects two language families: the
  resolver never links across them, so one such edge is a bug (an edge
  between the two TypeScript fixtures is a false positive, not a crossing);
- the baseline was recorded against other labels or fixtures, or lacks a
  setup.

Dispatch (#190) is reported next to the CALLS tables, never gated and never
part of the CALLS scores: per language, the implementations that dispatch
adds to the CALLS edges (through OVERRIDES edges, see
`docs/guides/call-resolution-limitations.md`), and how many of them the gold
accepts as the call's target (an overriding implementation is among the
`also_accept` targets of a dispatch call).

Per-language and per-label numbers are reported, not gated: 43–59 edges per
language (25 in the monorepo set) are too few. An intended drop is accepted by re-recording the
baseline in the same PR and saying why.

## The monorepo set (#169)

`typescript-monorepo.json` labels `ts-monorepo/`: a root `package.json` with
`workspaces: ["packages/*", "apps/*"]`; `@acme/core`, whose package.json names
an unbuilt `dist/` entry (its source entry is `src/index.ts`, a barrel with
`export { … } from` and `export *`); `@acme/store`, which exports `.` and
`./memory` as source files; an app whose `tsconfig.json` extends
`tsconfig.base.json` with `baseUrl` and `paths` (`~utils/*`, and the exact
`@shared/config` naming a directory). 14 of its 25 edges cross a package
boundary, 5 go through a `paths` alias. Its traps are bare imports that must
stay external (`lodash`'s `debounce` next to a project `debounce`, `yaml`'s
`parse` next to `@acme/core`'s). It measures one mechanism — imports of the
repository's own packages and aliases — so it is smaller than the language
sets (the consistency test aims for 20–80 edges there, 40–80 elsewhere).

The labels follow the rules below, with one addition: an import of a
workspace package binds what a build plus `node_modules` links would bind,
the source file the package exports or, for a `dist/` entry, `src/index.ts`.
The cross-check gives the TypeScript compiler exactly that mapping (and the
fixture's own `paths`), plus an in-memory declaration file for `lodash` and
`yaml`.

## Held-out real-repository set

`held-out/real-repos.json` is the outside check on the fixtures, which the
resolver's rules were developed against (#139): 52 call sites drawn at random
from flask, requests, gin and hono at the pinned commits of the real-repository
retrieval set (`../real-repos/`), 13 per repository, each traced to its target
by reading the code. `held-out/sample_sites.py` draws them (a seeded regex over
`git ls-files`, no myceliums); the set's `rules` say which drawn sites were
skipped and how a target is labelled. 22 pairs call a project symbol; 30 call a
built-in, a library method or a value, so any edge from them is wrong.

`graph-eval` scores the set whenever the checkouts are present
(`../real-repos/fetch.sh`, `$MYC_EVAL_REPOS_DIR`), per (caller, callee name)
pair — recall over the pairs with a project target, precision over the edges
from those callers to symbols of that name — and prints it after the gate.
**It is never gated**: the pairs are few, and an agent labelled them (checked
in #164 under an owner policy; see "Review status"). Numbers: `docs/guides/call-resolution-limitations.md`.

## Java sets (#177): one held out, one for development

Both sets sample spring-framework at the v7.1.0 release
(`f2e4863de60e6a20e827a0aa3c524ffb3ae96ad4`, ~9,700 Java and Kotlin files).
`held-out/sample_java_sites.py` draws both with a seeded regex over
`git ls-files`; it does not use myceliums. The labels come from reading the
code. Each set's `rules` give the skip rules, the caller rule and what counts
as a target.

- **`held-out/java-spring-heldout.json`, held out** (`role: held-out`): 60
  sites drawn at random from the production sources (`--heldout`, seed 4177).
  They were drawn after the #177 resolver changes were frozen, and sites
  whose pair is in the dev set were skipped. 31 call a project symbol. This
  set gives the Java numbers to quote.
- **`held-out/java-spring-dev.json`, not held out** (`role: dev`, seed 177):
  - 60 random sites, plus 5 sites for each hard Java case from a targeted
    stratum. The cases are interface or abstract dispatch, overloads,
    generics, nested and anonymous classes, lambdas, method references,
    static imports of project methods, Spring-injected fields (mostly in
    tests, where spring-framework injects) and methods inherited from
    library base classes.
  - The #177 resolver fixes were made while reading its misses. Its scores
    are therefore development numbers. An earlier version of #177 called
    this set held out, which it was not.
  - Its headline row is the random stratum alone. The targeted strata, which
    over-represent the hard cases, are reported apart.

Each pair names the cases it is an instance of. `graph-eval` adds a
precision/recall row per case and per stratum, plus a **targets reached**
column: the share of all gold targets that got an edge. Where a call
dispatches, the gold lists the statically bound declaration and every
override in the repository, found with `git grep` over the subtypes. The
fixture rule accepts overrides, so a dispatch pair counts as found when it
reaches the interface method. Targets reached shows how many of the
implementations a dispatch call may run are linked by CALLS edges; the
column *with dispatch* counts those dispatch reaches too (#190), and
*dispatch targets* gives how many of the implementations dispatch adds are
gold targets. Each set's report also gives the analysis time and its CALLS
and OVERRIDES edge counts, the dispatch targets that are wrong, and the
targets of found pairs that neither reaches. Method references
(`Type::m`) are not calls under the fixture rules (`invokedynamic`), so their
5 dev pairs are reported per case and left out of the totals.

**Label corrections** (`held-out/label-corrections.json`, #190): gold
targets a set's labels missed under its own rule, each with the pair, the
source lines and the reason. The sets stay as committed; `graph-eval` scores
each set as committed and, where a correction applies, again on the
corrected labels, and prints both side by side (CALLS recall and
precision, targets reached with CALLS only and with dispatch, dispatch
precision). A test checks that every correction names exactly one pair and
adds targets it lacks. The corrections so far came from reviewing wrong
dispatch targets, so they only fix omissions some edge reached.

`graph-eval` scores both sets when the checkout is present
(`held-out/fetch_java.sh` puts it into the same cache directory). Neither
set is in CI's corpus: analysing the repository adds about 30 s and 3 GB of
memory to every run, for a report that is never gated. For the numbers, see
`docs/guides/call-resolution-limitations.md`. Both sets have
`reviewed_by: null` until the review workflow has been through them.

## Doc-mention sets (#180): one held out, one for development

Doc MENTIONS edges link a doc section or a doc comment to the symbols it
names. These sets measure them on the spring-framework reference docs at the
same pinned v7.1.0 checkout as the Java sets.
`held-out/sample_doc_mentions.py` draws mention-shaped tokens from the
AsciiDoc pages of `framework-docs/modules/` (`git ls-files`, a seeded regex,
no myceliums), outside listing, literal, comment and passthrough blocks, in
three strata: inline code spans (not the curved quotes `` "`word`" ``),
`xref:` macros, and links into the Javadoc (`{spring-framework-api}/…/Foo.html#bar()`;
v7.1.0 writes no `javadoc:` macro, so its API links stand in for them). Each
item lists the declaration it denotes, found by reading the page and the
code; the set's `rules` say what counts (types, methods with annotation
attributes, constants; never JDK, Jakarta, Reactor or test code; an `xref:`
targets the symbol its label names, if any).

- **`held-out/doc-mentions-spring-heldout.json`, held out** (`--heldout`,
  seed 4180): 30 code spans, 10 `xref:` macros, 10 API links, disjoint from
  the dev set. Its recorded score (precision 24/24, recall 24/26) is from
  the matcher frozen at commit `550dae6` of #193 (`2a3a70d` after the rebase
  onto #192; the matcher is the same). It was first scored on an uncommitted
  tree with the same result; the changes in between came from the review of
  #193 (KDoc links, `@Nullable`-style shared annotation names, files that
  are no namespace), not from this set's misses. The set's `scoring` field
  says the same.
- **`held-out/doc-mentions-spring-dev.json`, dev** (seed 180): 15 + 5 + 5.
  Two rules came from reading its misses and a sample of all Spring links:
  a constructor carries its type's name (`DeferredResult` is the class, not
  also its constructors), and `@Name` only names an annotation type
  (`@Resource` is Jakarta's annotation, not Spring's `Resource`).

**What recall covers.** Only the three drawn forms: backtick code spans,
`xref:` macros and `{spring-framework-api}` links. Not sampled, and not
matched: 384 `<<anchor>>` cross-references (doc-to-doc anchors; a code span
in their label is matched as a code span), plain-text names outside code
spans (about 900 CamelCase names and about 180 qualified names by the
review's count of #193), and the 12 `{spring-framework-api-kdoc}` links
(matched since the review, not sampled). A doc that names a symbol only in
prose is therefore missed whatever these numbers say.

`graph-eval` scores both whenever the checkout is present, reusing the
analysis of the Java sets: per item, the predictions are the doc MENTIONS
edges from the item's file that record a match on its line for its text (for
an `xref:`, a code span in its label). Precision is items linked correctly
over items linked; recall is items with a target linked correctly over items
with a target. It also prints the repository-wide edge count by source and
syntax, the linked, ambiguous and unresolved mentions, and the analysis
time. Never gated; both sets have `labelled_by: agent` and
`reviewed_by: null`.

## Review status

**Labelled by an agent; checked in #164 under an owner policy, mostly not by
a human one by one.** Every file says `"labelled_by": "agent"`. Its
`reviewed_by` names who checked its items, with a count per class: Marc
himself, the pre-screen accepted on the strength of his sample, or a
second-check agent. The per-item record is `evals/review/provenance.jsonl`,
and the counts are under [Review of the labels](#review-of-the-labels-164)
below. A change of labels or `reviewed_by` re-records the baseline. The
monorepo set (#169) came after that review: its `reviewed_by` is `null`, and
nobody but its labelling agent and the TypeScript compiler has checked it.

The labels were written from reading the code, never from myceliums output,
and then cross-checked with the language's own tooling (below). Those checks
agree with every label; they cannot vouch for the *policy* choices, which are
the part a reviewer should look at first.

## Files

| file | contents |
|---|---|
| `<language>.json` | the gold set for one fixture |
| `baseline.json` | recorded scores, with provenance (generated) |
| `verify/` | the cross-checks, one per language |

Each gold file has:

- `symbols`: `{id, kind, line}`. The id is `<fixture-relative file>::<Container.name>`.
  Java overloads add their parameter types: `Repository.add(T, int)`. `line`
  is the line of the name in the definition.
- `calls`: `{from, to, also_accept?, line, tags, why}`. One entry per
  caller/callee pair; `line` is the first call site; `why` is a one-line
  rationale. `also_accept` lists other targets that count as the same edge.
- `dynamic`: calls that happen at run time but have no static target (a call
  through a function value). They are not scored.
- `traps`: call sites where a resolver is tempted into a wrong edge, with the
  reason. Most must not produce an edge to any fixture symbol (a built-in or
  library call). Where the site also makes a real call that is in `calls`, the
  trap names only the wrong target: "must not target `OrderReport.RenderRow`"
  (#164). Documentation only: scoring needs no list of negatives, because any
  extracted edge not in `calls` is a false positive. The report annotates a
  false positive that falls into a listed trap.

## Labelling rules

**Symbols in scope:** functions, methods (including constructors, trait and
interface method declarations), classes, structs, interfaces, traits, enums
and named type aliases. Out of scope: variables, constants, fields, enum
variants, modules, imports, local closures and lambdas. An extracted symbol of
an out-of-scope kind is ignored; an extracted function, method, class,
interface, enum or type alias with no gold counterpart is a false positive.

**A symbol matches** an extracted symbol in the same file with the same short
name whose line span contains the gold line. The kind is not part of the
match (a struct reported as a class still counts); disagreements are listed.

**An edge** is a static call: the caller is the innermost named function or
method containing the call site (calls inside closures, lambdas and
generator expressions belong to it), and the callee is the fixture symbol the
compiler or interpreter binds the call to. Calls to anything outside the
fixture (standard library, built-ins) are not edges.

- **Instantiation** (`Foo()`, `new Foo()`, `cls()` in a classmethod) is an
  edge to the class; the class's explicit constructor is accepted instead.
  Go and Rust struct literals are not calls. `Foo::new()`, `NewFoo()` are
  ordinary calls.
- **`super(...)` / `super().__init__()`** is an edge to the base-class
  constructor; the base class is accepted instead.
- **Dynamic dispatch** (`self.render_row()` overridden in a subclass, a call
  through an interface or `dyn Trait`) is an edge to the statically bound
  declaration; overriding implementations are accepted instead. Go embedding
  and Rust composition do not dispatch: there only the static target counts.
- **Calls through function values** (a parameter, a callback list) have no
  static target. Where the fixture runs one, it is listed under `dynamic`.
- **Macros** are expanded as the compiler expands them: a call written inside
  `println!(...)` is a call.

Tags say what makes an edge easy or hard: `same-name` (another fixture
symbol shares the callee's name), `alias` (import alias, static import),
`typed-receiver` (the receiver's declared type decides the target),
`method-vs-function`, `constructor`, `inherited`, `dispatch`,
`interface-dispatch`, `overload`, `shadowing`, `recursion`, `self-call`,
`qualified`/`module-qualified`, `chained`, `cross-file`, `same-file`,
`indirect` (the call site does not spell the callee's name, e.g. `cls()`,
`super()`).

The five fixtures share one small domain (users, orders, reports) and
deliberately reuse names across modules, classes and languages: `parse`,
`get`, `add`, `save`, `render`, `validate`, `map`, `join`. That is what the
set is for, and it makes the numbers a stress test, not an estimate for an
average repository. In the `polyglot` setup, where all five fixtures are one
repository, the shared vocabulary is a worst case.

## Cross-checks

Each script reads the gold file and compares it with what the toolchain
resolves; each exits non-zero on any disagreement and writes nothing into the
repository. Run them after changing a fixture or a label.

| language | tooling | command |
|---|---|---|
| Python | `ast` for symbols; `sys.setprofile` over a driver that runs every function | `python3 -I crates/myceliums-benchmarks/graph-gold/verify/python_trace.py` |
| TypeScript | `tsc --strict`; the compiler API resolves every call and `new` | `npm install --prefix /tmp/tsc typescript@5 && NODE_PATH=/tmp/tsc/node_modules node crates/myceliums-benchmarks/graph-gold/verify/ts_calls.cjs` |
| TypeScript monorepo | the same, with the fixture's `paths` and each workspace package mapped to its source entry | `NODE_PATH=/tmp/tsc/node_modules node crates/myceliums-benchmarks/graph-gold/verify/ts_calls.cjs typescript-monorepo` |
| Go | `go vet`, `go build`; `go/types` resolves every call | `cd crates/myceliums-benchmarks/graph-gold/verify/go_calls && go run .` |
| Rust | `rustc` compiles; every call in rustc's MIR | `python3 -I crates/myceliums-benchmarks/graph-gold/verify/rust_mir.py` |
| Java | `javac -Xlint:all -Werror`; every invoke instruction in `javap -c -p` | `python3 -I crates/myceliums-benchmarks/graph-gold/verify/java_bytecode.py` |

The Python check is dynamic: it observes calls actually made, so it confirms
the `dynamic` entries too. The others are static and cover every call site.
The cargo tests additionally check that every gold line names its symbol and
every call line names its callee (unless tagged `indirect`), and that the
committed baseline was recorded against the current labels and fixtures
(`dataset_digest` covers both).

## What the numbers mean

See `docs/guides/call-resolution-limitations.md` for the measured results and
their interpretation. In short: per-label precision says how far to trust an
edge carrying that label; `recall_share` is the part of all gold edges found
with that label (the shares add up to the overall recall).

The analyzer walks files in name order, and the resolver no longer lets that
order pick among same-named symbols (#139): a run is deterministic. The report
still records the platform, and the comparison flags a mismatch.

<!-- label-review:start -->
## Review of the labels (#164)

Applied on 2026-11-22 with `evals/review` under policy `owner-2026-11-22`. An independent AI pre-screen marked every item confirmed, doubtful or wrong. Marc reviewed items one by one in the review page: the queue held every doubtful and wrong item and a seeded random sample of the confirmed ones (seed 164, 15 % per dataset; `evals/review/sample.json`). Over all datasets he decided 229 sampled confirmed items with 0 errors (`evals/review/decisions.jsonl`); the table gives each dataset's own human sample, which can be 0, and the prescreen provenance string names it. Marc's policy of 22 November 2026: pre-screen-confirmed items outside the sample are accepted as correct on the strength of the sample he checked; every other item he did not decide, and every item he marked unsure, is decided by an independent second-check agent (`evals/review/agent-check/decisions-*.jsonl`). An item whose final decision is unsure is not marked reviewed.

Provenance, per item in `evals/review/provenance.jsonl`:

- **human** — `human:marc`: Marc decided the item himself;
- **prescreen** — `agent:prescreen, accepted by marc's policy (owner-2026-11-22); human sample in this dataset: N checked, E errors`: confirmed by the pre-screen, outside the sample, accepted by the policy — no person looked at this item;
- **second-check** — `agent:second-check, per marc's policy (owner-2026-11-22)`: decided by the second-check agent (`evals/review/agent-check/`) — no person looked at this item;
- **rule** — `policy owner-2026-11-22 consistency rule`: decided by the policy's consistency rule (`evals/review/policy/owner-2026-11-22.json`), whatever any single check said;
- **restated** — `<class>, wording restated by policy owner-2026-11-22`: decided as its class says; the policy then restated its wording (a graph-gold trap now names the one target it must not have).

Policy addendum: Consistency rule: an optional answer that the task wording explicitly excludes (a Starlette or library call, a class instantiation where the task excludes instantiations, a deprecated decoy documented as not used internally, a function passed as a value where the task counts that as a reference) is removed from the optional list everywhere in the task set, not only where a second check flagged it; genuine near-misses (recursion or self-calls, thin wrappers, callers on the real path) stay optional. A graph-gold trap whose call site has a real CALLS edge is restated as 'must not target <X>' instead of being deleted.

`reviewed_by` of a unit (query, language file, held-out set, task) names the classes of its items: `human:marc` only when Marc decided every item, otherwise the class, or `mixed, policy owner-2026-11-22: …` with a count per class. It stays `null` where an item is unsure, open or needs a fix by hand. `real-repo-eval` reports retrieval queries as human-reviewed, agent-verified under owner policy, or unreviewed; only `human:` provenance counts as human.

| dataset | items | human | prescreen | second-check | rule | restated | wrong: fixed / by hand | unsure | open | units marked | human sample in this dataset: checked / errors |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| graph-gold | 640 | 96 | 541 | 0 | 0 | 3 | 0 / 0 | 0 | 0 | 5 of 5 | 96 / 0 |
| graph-held-out | 52 | 10 | 36 | 6 | 0 | 0 | 0 / 0 | 0 | 0 | 1 of 1 | 10 / 0 |

Checked against the reviewed labels and current:

- crates/myceliums-benchmarks/graph-gold/baseline.json — re-recorded on the reviewed labels (digest 3ad580be10c6…)
<!-- label-review:end -->
