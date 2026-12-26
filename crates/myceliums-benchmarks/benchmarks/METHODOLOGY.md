# Retrieval-Quality Benchmark — Methodology

How Myceliums measures whether search actually finds the right code, and what
the resulting numbers do and do not mean.

The benchmark answers one question: **given a query an agent would realistically
type, does the engine return the symbol that answers it, and how near the top?**
Everything below exists to make that question answerable with a number instead
of an opinion — and to say how sure that number is.

Run it with:

```bash
# lexical only — offline, no model weights
cargo run -p myceliums-benchmarks --bin retrieval-eval
# all four modes — downloads the model weights once if they are not cached
cargo run -p myceliums-benchmarks --bin retrieval-eval -- --allow-model-download
# what CI runs: fail on a material regression whose 95% interval is below zero
cargo run -p myceliums-benchmarks --bin retrieval-eval -- --check-baseline
# re-record the baseline (every mode must run)
MYC_EVAL_MODELS=1 cargo run -p myceliums-benchmarks --bin retrieval-eval -- --update-baseline
```

## The golden dataset

`golden/queries.json` holds 51 labelled queries over the fixture corpus. Each
query carries the text an agent would type, the symbols a human judged relevant,
an intent category, and a rationale explaining the labelling decision.

**Labelling criteria.** Relevant symbols are actual symbol names from the fixture
projects, hand-selected to represent realistic agent queries. A symbol is
labelled relevant when it genuinely answers the query — the code you would want
to read first. Symbols that merely mention a query term are *not* relevant; a
`user` variable is not an answer to "look up a stored user by id".

Labels are data, not code, so that changing a judgement is a reviewable diff and
a movement in the numbers can always be traced to either a code change or a label
change — never to an invisible one.

**Symbol identity.** A label is the pair `(file, qualified_name)`, for example
`sample-py-project/services/user_service.py::UserService.get_user`. The engine's
own `CodeSymbol.uid` is a fresh UUID on every parse and therefore cannot identify
a labelled answer across runs. The `(file, qualified_name)` pair is stable for as
long as the fixture file is unchanged, which is exactly what a golden label needs.
A unit test asserts every label resolves to a real corpus symbol, so a renamed
fixture fails loudly instead of quietly reporting a recall regression.

**Case and identifier splitting.** Search tokenizes on word *and* identifier
boundaries and lowercases the result, so `format_name`, `formatName` and
`FormatName` are the same token sequence. Labels reflect this: a query for
`format_name` lists the Python, TypeScript *and* JavaScript definitions, because
all three genuinely answer it. Labelling only one language variant would score
the engine down for behaving correctly.

### Intent categories

Each query declares what it probes, so failures can be read by category rather
than one query at a time:

| Intent | Count | What it tests |
| --- | --- | --- |
| `exact-name` | 15 | The query names the symbol almost exactly (`formatName`). |
| `behavioural` | 14 | The query describes what the code does, not what it is called. |
| `paraphrase` | 12 | The query uses different words for the same idea. |
| `conceptual` | 10 | The query names a concept spread over several symbols. |

These four values are the whole vocabulary: **kebab-case, British spelling**,
matching the prose in this crate. The set is closed — the loader rejects
anything outside it, so `behavioral` or `exact_name` fails at load rather than
silently becoming a fifth category that no aggregate reports on.

Query ids follow the same convention: a descriptive slug prefixed by intent,
such as `behavioural-trim-whitespace`. Slugs rather than a numbered sequence,
because a slug survives insertion and retirement without renumbering — there is
no gap for a reader to interpret — and a query that scores badly names itself in
the report instead of sending the reader back to the dataset to look up what
`q37` was. `query_ids_describe_the_query` enforces both properties.

The spread is deliberate. A dataset of only exact-name lookups would report a
flattering number that says nothing about the queries agents actually struggle
with; the paraphrase and conceptual queries are where a lexical engine is
expected to do badly, and where a semantic leg should earn its keep.

## Metrics

Every metric is a pure function of a ranking and a relevant set — no clock, no
I/O, no model. Relevance is binary: a symbol is a labelled answer or it is not.

**recall@k** — of the symbols labelled relevant, the fraction in the top `k`:

```
recall@k = |relevant ∩ top-k retrieved| / |relevant|
```

**hit@k** — `1` when at least one labelled answer is in the top `k`, else `0`.
Unlike recall it does not penalise a query for carrying many labels, so it is
the fairer "did the agent get anything useful" number for broad queries.

**MRR@10** — the mean over queries of `1 / rank` of the *first* relevant hit,
counting only the top 10 (0 when nothing relevant is there). A correct answer
in position 1 scores 1.0, position 2 scores 0.5, position 4 scores 0.25. The
measure rewards putting the right symbol first, which is what an agent with a
small context window needs.

**nDCG@10** — normalised discounted cumulative gain with binary relevance:

```
DCG@10  = Σ_{i ≤ 10, result i relevant} 1 / log2(i + 1)
IDCG@10 = Σ_{i ≤ min(10, |relevant|)}  1 / log2(i + 1)
nDCG@10 = DCG@10 / IDCG@10
```

It rewards every answer's position, not just the first, so it moves when a
second or third answer climbs — which MRR cannot see.

**R-precision** — precision at rank `R = |relevant|`: the fraction of the first
`R` results that are answers. A one-label query scores it as hit@1; a five-label
query scores how many of the first five results are answers. It needs no
arbitrary cutoff, which makes it the fairest single number across queries with
different label counts.

Recall and hit rate are reported at k = 1, 5, 10. Every mode is asked for 20
results (`RANKING_DEPTH`): deep enough for every cutoff and for R-precision on
the query with the most labels (13), and equal to the default result count of
`myc search --hybrid` and the MCP `hybrid_search` tool. The evaluator refuses a
golden set whose largest label set would not fit.

**The empty relevant set.** Recall, nDCG and R-precision divide by
`|relevant|`, so they are undefined when nothing is labelled. They return `0.0`
for that case, chosen so a data-quality problem shows up as a visibly bad score
rather than a perfect one: returning `1.0` would read as "found everything" and
let an unlabelled query flatter every aggregate it appears in. The dataset
validator rejects unlabelled queries outright, so evaluation never reaches this
path; it exists to make the metrics total, and to fail conspicuously if the
validator is ever bypassed.

Aggregates are unweighted means over queries, so a mode cannot inflate its score
by doing well on the queries that happen to carry many labels. Every metric is
also reported per intent and per query.

**Reading recall@k when a query has many labels.** Recall is a fraction of *all*
labelled answers, so a query with 13 relevant symbols caps recall@10 at 0.77 by
construction. That ceiling is a property of the query, not a defect of the
engine. MRR, hit@k and nDCG are the honest headline numbers for "did it find
something useful"; recall@10 answers "did it find everything".

## Search modes

Every mode runs through the code that ships, with the shipped default
configuration (`[embedding]` defaults since #157: `jina-embeddings-v2-base-code`
with template 2 and chunking, reranker `bge-reranker-v2-m3`). Nothing is
re-implemented for the benchmark.

| Mode | What runs | Same as |
| --- | --- | --- |
| `lexical` | `myceliums_core::search_symbols` — BM25 over name, signature, content, metadata | `myc search` |
| `semantic` | `Embedder::embed_query` → `Store::vector_search` over the persisted vectors | `myc semantic-search`, MCP `semantic_search` |
| `hybrid` | `hybrid_search` — BM25 and the vector leg fused by RRF (k = 60, 100 vector candidates) | `myc search --hybrid`, MCP `hybrid_search` |
| `hybrid+rerank` | `hybrid_search` with limit 20, then `rerank_results` with the reranker the index recorded, cut to the top 20 | `myc search --hybrid --rerank`, MCP `hybrid_search` with `rerank` |

For the three model-backed modes the corpus is indexed the way `myc analyze`
indexes a repository: symbols are written to a scratch LanceDB store, embedded
with `Embedder::embed_symbols` (the production document template and token
budget), stored with `Store::store_embeddings`, and the embedding configuration
is recorded in the index meta. The query side then resolves its embedder from
that record with `embedder_for_index`, exactly as every query path does. The
reranker reorders the 20 results `--rerank` reorders by default, so the
measurement covers the pool users actually get.

Both BM25 rankings — the `lexical` mode and the BM25 leg of `hybrid` — rank
`store.get_symbols()`, the slice every product search path hands to BM25, in
the order the store returns it. BM25 and RRF break exact ties in that order, so
this is what makes tie-breaking match `myc search` and `myc search --hybrid`.
Without model weights the lexical mode reads the symbols back from a store
built without embeddings (as `--skip-embeddings` builds it); with them, from the
embedded index. `hybrid` vs `lexical` then differs only by the vector leg and
the fusion.

### Model weights are opt-in

The weights are a one-time download — about 0.5 GB for the embedding model and
2.2 GB for the default reranker. The benchmark fetches them only when asked:

```bash
cargo run -p myceliums-benchmarks --bin retrieval-eval -- --allow-model-download
MYC_EVAL_MODELS=1 cargo run -p myceliums-benchmarks --bin retrieval-eval
cargo run -p myceliums-benchmarks --bin retrieval-eval -- --fetch-models   # download only
```

Weights live in the fastembed cache: `FASTEMBED_CACHE_DIR`, else `HF_HOME`, else
`.fastembed_cache` in the working directory. Point both variables at one
directory outside the repository. Without the opt-in, a mode whose weights are
already cached runs; a mode whose weights are missing is reported `UNAVAILABLE`
with the reason and the opt-in, and asking it to rank anyway is an error.
`--update-baseline` refuses to record a baseline in which any mode is
unmeasured.

**Unavailable modes carry no numbers at all.** An absent measurement must never
be mistaken for a zero, so an unmeasured mode reports `status: "UNAVAILABLE"`, a
`reason`, and `null` for `metrics`, `by_intent` and `per_query` — never zeroes,
and never absent keys a reader might default to zero.

## Determinism

The lexical mode is offline and reproducible by construction: the corpus is
parsed from in-repo fixtures, files are visited in sorted order, BM25 scoring
and its stable sort are deterministic.

The model-backed modes add more sources of variation; each is handled:

- **Symbol ids.** The parser mints a random UUID per symbol per parse. The store
  upserts by uid and fusion matches its two legs by uid, so the corpus replaces
  it with a digest of file, qualified name, kind and start line — opaque like a
  UUID, identical on every run, and checked for uniqueness at load.
- **Symbol order.** Ties in BM25 and RRF break by input order, and the
  product's input order is whatever `store.get_symbols()` returns. The
  benchmark ranks that slice rather than the parse order (see above) and prints
  whether the two coincide.
- **Fusion ties.** RRF routinely produces exactly equal scores (BM25 rank 1 +
  vector rank 2 equals BM25 rank 2 + vector rank 1). `reciprocal_rank_fusion`
  used to collect candidates from a `HashMap`, so ties came back in per-process
  random order — in the product, not only here. It now keeps list order (BM25
  ranking first, then vector-only candidates), which the stable sort makes the
  tie-break.
- **Model arithmetic.** ONNX inference is deterministic on one machine with one
  runtime build, but not guaranteed to be bit-identical across CPU
  architectures. A baseline
  recorded on one platform and compared on another can differ where two
  candidates score within float noise of each other. The report records its
  `platform`, the gate notes a mismatch, and the interval-plus-minimal-effect
  rule below is what keeps such noise from failing a build.

Two consecutive runs on one machine produce byte-identical report JSON for all
four modes (verified by diffing two runs; `evaluation_is_deterministic` and
`corpus_uids_are_stable_and_unique` pin the lexical and corpus parts in unit
tests), and the CI run on linux-x86_64 reproduced the macos-aarch64 baseline
to the fourth decimal. Floats are rounded to four decimals so the JSON is
diffable, and a rounded `-0.0` is written as `0.0`.

## Comparing runs: paired bootstrap

With 51 queries one query flipping from a hit to a miss moves a mean by about
0.02, and the standard error of MRR is around ±0.06. A difference between two
numbers is therefore reported with a 95% confidence interval, never alone.

Both runs being compared score the *same* queries, so the comparison is paired:
for each query take `d_i = treatment_i − control_i`, resample the 51 queries
with replacement 10 000 times (fixed seed, in-crate SplitMix64 generator), and
take the 2.5th and 97.5th percentiles of the resampled mean differences
(percentile method, linear interpolation). The point estimate is the observed
mean difference. Pairing matters: scores vary far more between queries than
between two modes on the same query, and pairing cancels that variance.

The interval answers "would this difference survive a different sample of
queries like these?" It says nothing about queries unlike these — see the
limitations below.

Each report carries these intervals for five mode pairs (each model-backed mode
vs `lexical`, `hybrid` vs `semantic`, `hybrid+rerank` vs `hybrid`) on every
metric, and the gate computes the same interval for current vs baseline. Both
pair the queries in one fixed order (sorted query id), so the same per-query
data always yields the same interval.

**What "significant" means here.** Throughout this document, the README and
the CI summary, a difference is called *significant* when its 95% interval
excludes zero — nothing more. Each interval is computed on its own and **not
corrected for multiple comparisons**: a report computes 45 of them (5 pairs × 9
metrics) and the gate 36 (4 modes × 9 metrics). With no real differences at
all, about two of 45 would still exclude zero by chance, and the metrics are
strongly correlated, so several "significant" cells can share one cause. Read a
lone significant cell as a lead, not a finding.

## The CI gate

`.github/workflows/retrieval-quality.yml` scores all four modes on every push and
pull request with `retrieval-eval --check-baseline` and writes the tables to the
job summary. The model weights are cached by `actions/cache`, keyed by the
shipped model ids (`retrieval-eval --model-cache-key`); on a miss they are
downloaded with `--fetch-models` and saved immediately, so a failing gate does
not discard the download. The evaluation step itself has no download opt-in: if
the weights are still missing, the modes report `UNAVAILABLE` and the gate fails
loudly rather than silently skipping them.

The cache is *restored* on every run but *saved* only from pushes to `main`:
the repository's 10 GB cache budget cannot hold a 2.9 GB copy per pull request,
so a pull request that misses downloads the weights and discards them. The key
(`retrieval-eval --model-cache-key`) is the embedding model's HuggingFace
repository and pinned revision, the locked fastembed version and the reranker's
repository, e.g.
`jinaai--jina-embeddings-v2-base-code-516f4baf13de-fastembed-4.9.1-rozgo--bge-reranker-v2-m3`:
a change of the default embedding model or its revision misses the cache and
downloads the new weights. The embedding weights are checked against their
pinned SHA-256 after download. The reranker is **not** pinned — fastembed
downloads its repository's `main` — so if it is re-uploaded under the same
name, a cache hit keeps serving the old files while a fresh download gets the
new ones.

**Decision rule.** For each mode measured in the baseline and each metric, take
the paired bootstrap difference `current − baseline` (95% interval, per
comparison, uncorrected — see above). It is a **regression** only when

1. the whole 95% interval lies below zero (upper bound < 0), **and**
2. the point estimate is at least **0.02** below zero (`MIN_EFFECT`).

The build fails when a regression hits a **gated metric** — MRR@10, nDCG@10 or
recall@10 — in any mode. Every other difference, significant or not, is
reported and never fails the build.

Why both conditions: significance alone would fail on a consistent but
negligible shift (nDCG moving by 0.005 across many queries); a size threshold
alone would fail on a single query flipping, which on 51 queries is
indistinguishable from noise. 0.02 is about one query of 51 going from a perfect
score to nothing (1/51 ≈ 0.0196) — less than that is not worth blocking a PR
on. With this rule a drop needs roughly four queries moving the same way before
it can fail.

Why only three gated metrics: recall@1/5, hit@k and R-precision are close
relatives of the gated three, so gating them too would count one ranking change
against the build several times over. Three metrics × four modes is still twelve
one-sided tests at 2.5% each; they are strongly correlated, and the lexical
mode is fully deterministic, so a change that does not move rankings can never
fail. A failure is evidence to look at, not a verdict.

The gate also fails — as a broken comparison, not a regression — when the
baseline belongs to a different golden set (dataset digest mismatch), when a
mode the baseline measured did not run, or when the baseline cannot be read.

**Accepting an intended drop.** Re-record the baseline in the same PR and say
why in the PR description. That is a reviewed decision, which is the point:
the gate stops *unnoticed* regressions, not deliberate trade-offs.

The graph-accuracy gate (`graph-eval --check-baseline`, same workflow) applies
the same rule — 95% interval wholly below zero and a drop of at least 0.02 —
to overall CALLS precision and recall, with a paired bootstrap over gold and
extracted edges instead of queries; see `graph-gold/README.md`.

## Fixture coverage

The corpus is the multi-file `sample-*-project` fixtures under `tests/fixtures`,
96 retrievable symbols in total:

| Fixture | Language | Queries touching it | Labels |
| --- | --- | --- | --- |
| `sample-ts-project` | TypeScript | 31 | 42 |
| `sample-js-project` | JavaScript | 24 | 39 |
| `sample-py-project` | Python | 20 | 24 |
| `sample-go-project` | Go | 14 | 20 |
| `sample-csharp-project` | C# | 11 | 14 |

Single-file grammar fixtures (`rust/`, `java/`, `kotlin/`, `ruby/`, `php/`, `c/`,
`cpp/`, `swift/`, `edge-cases/`) are deliberately excluded: they exist to test
the parser, and their trivially unique symbol names would inflate retrieval
scores without telling us anything about relevance.

Every configured project must contribute at least one symbol, or loading fails.
A renamed or emptied fixture would otherwise shrink the corpus and move every
reported metric with no visible cause — precisely the silent regression this
benchmark exists to catch. Content files (Markdown, JSON) are skipped because
they hold prose, not retrievable symbols.

Queries average 2.7 labelled answers each.

## Baseline

`golden/baseline.json` records the reference scores of all four modes — means,
per-intent means, every metric for every query, and the mode-vs-mode intervals —
plus the provenance needed to tell what they were measured against:

- `dataset_digest` — SHA-256 of `golden/queries.json` exactly as it ships. This
  is the binding guarantee: `baseline_matches_the_current_dataset_digest` fails
  if the labels changed after the baseline was recorded, and the CI gate refuses
  to compare across digests. It is content-addressed on purpose: every pull
  request lands via squash merge, so the commit a baseline was recorded on does
  not survive the merge (see `eval/baseline.rs` for the full history).
- `dataset_version` — the hand-maintained label version; must match too.
- `models` — embedding model and weights repository, dimension, index
  fingerprint, embedding-text version, reranker, rerank pool and RRF constant.
- `platform` — `os-arch` the numbers were produced on.
- `commit_sha` and `timestamp` — human breadcrumbs, not gates. A `-dirty`
  suffix means the run measured uncommitted code.

`baseline_measures_every_mode_query_by_query` fails if the committed baseline
lacks a mode, per-query scores, per-intent means or model provenance — a
baseline recorded without weights would otherwise quietly stop gating the
model-backed modes.

**The file is generated output; never hand-edit it.** Re-record when a scoring,
model or label change is *intended*, and commit the regenerated file in the
same change as its cause:

```bash
MYC_EVAL_MODELS=1 cargo run -p myceliums-benchmarks --bin retrieval-eval -- --update-baseline
```

The file records that command in its own `regenerate_with` field.

> **On the dates.** `dataset_version` and the baseline `timestamp` are the real
> dates these artefacts were produced, taken from the repository's own clock.
> `dataset_version` is a *content* version, not a release date: its job is to
> make two scores comparable only when they were measured against the same
> labels.

### Recorded results

51 queries over 99 symbols, recorded on `macos-aarch64` from the clean tree
at commit `f222175` with the default since #157:
`jina-embeddings-v2-base-code` (revision `516f4baf13de`, embedding-text
version 2, chunking 512/64/16) and `bge-reranker-v2-m3`. **This baseline was
re-recorded on purpose for the default switch** (#157, owner decision; see
"Owner decision" in the #157 section). The first recording, before the review
fixes of #160 (pinned tokenizer files, tokenization in slices with a cut
before the window, background embedding), gave the same score for every
query. Before writing it, the run compared itself with the previous baseline
(`multilingual-e5-small`, template 1, 96 symbols, `acde60cc`) and passed the
gate's rule in every mode: nDCG@10 semantic +0.104 [+0.024, +0.188], hybrid
+0.072 [+0.008, +0.137], hybrid+rerank +0.032 [−0.005, +0.075].

| Mode | MRR@10 | nDCG@10 | recall@10 | hit@1 | hit@10 | R-precision |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `lexical` | 0.6297 | 0.6190 | 0.6983 | 0.5098 | 0.8235 | 0.5144 |
| `semantic` | 0.9216 | 0.8933 | 0.9372 | 0.8824 | 1.0000 | 0.7989 |
| `hybrid` | 0.8516 | 0.8154 | 0.8900 | 0.7647 | 0.9804 | 0.6822 |
| `hybrid+rerank` | 0.8167 | 0.8092 | 0.8944 | 0.7451 | 0.9804 | 0.6972 |

recall@1 / recall@5 / hit@5 are in the baseline file. The corpus has 99
symbols instead of 96 because of parser changes merged after the previous
baseline (main's CI already measured these 99). That is the only reason the
lexical row moved (MRR 0.6405 → 0.6297; recall@10 is still 0.6983): BM25 does
not read the vectors.

**The default against the fast option.** The fast option is
`multilingual-e5-small` with template 1 and no chunking, the previous default.
It was measured on the same 99 symbols with `retrieval-eval --model
multilingual-e5-small --template 1 --chunking off`. Δ = default − fast option,
paired bootstrap 95% CI:

| Mode | e5-small MRR@10 / nDCG@10 | Δ MRR@10 | Δ nDCG@10 | Δ recall@10 |
| --- | ---: | ---: | ---: | ---: |
| `semantic` | 0.7896 / 0.7793 | **+0.132 [+0.023, +0.246]** | **+0.114 [+0.035, +0.196]** | **+0.095 [+0.029, +0.170]** |
| `hybrid` | 0.7517 / 0.7297 | **+0.100 [+0.018, +0.187]** | **+0.086 [+0.024, +0.150]** | **+0.080 [+0.024, +0.142]** |
| `hybrid+rerank` | 0.8010 / 0.7712 | +0.016 [−0.042, +0.078] | **+0.038 [+0.004, +0.079]** | **+0.060 [+0.014, +0.118]** |

Lexical search does not use the vectors; its scores are identical.

Differences between the modes, paired bootstrap 95% CI (10 000 resamples,
fixed seed). **Bold** intervals exclude zero. They are per comparison,
uncorrected for the 45 intervals the run computes (see "What significant
means here"):

| Comparison | Δ MRR@10 | Δ nDCG@10 | Δ recall@10 |
| --- | ---: | ---: | ---: |
| semantic − lexical | **+0.292 [+0.179, +0.412]** | **+0.274 [+0.181, +0.371]** | **+0.239 [+0.148, +0.338]** |
| hybrid − lexical | **+0.222 [+0.137, +0.316]** | **+0.196 [+0.128, +0.271]** | **+0.192 [+0.110, +0.282]** |
| hybrid+rerank − lexical | **+0.187 [+0.078, +0.296]** | **+0.190 [+0.102, +0.281]** | **+0.196 [+0.111, +0.290]** |
| hybrid − semantic | −0.070 [−0.142, +0.000] | **−0.078 [−0.130, −0.033]** | **−0.047 [−0.104, −0.007]** |
| hybrid+rerank − hybrid | −0.035 [−0.128, +0.056] | −0.006 [−0.076, +0.064] | +0.004 [−0.055, +0.072] |

By intent, MRR@10 / nDCG@10:

| Intent (queries) | `lexical` | `semantic` | `hybrid` | `hybrid+rerank` |
| --- | ---: | ---: | ---: | ---: |
| `exact-name` (15) | 0.900 / 0.909 | 0.967 / 0.968 | 0.933 / 0.952 | 0.863 / 0.887 |
| `paraphrase` (12) | 0.392 / 0.432 | 0.889 / 0.858 | 0.675 / 0.690 | 0.757 / 0.808 |
| `behavioural` (14) | 0.625 / 0.581 | 0.881 / 0.878 | 0.929 / 0.808 | 0.850 / 0.822 |
| `conceptual` (10) | 0.517 / 0.461 | 0.950 / 0.843 | 0.833 / 0.771 | 0.772 / 0.676 |

Each per-intent cell rests on 10–15 queries. Read the cells as where the modes
differ, not as estimates precise to the second decimal.

### What the numbers say — and do not

- **The semantic leg earns its keep.** Every model-backed mode beats BM25 by
  0.19–0.29 on MRR, nDCG and recall@10, with intervals well clear of zero. The
  gain is in paraphrase, behavioural and conceptual queries, where BM25 has no
  shared tokens to match. On exact-name queries the four modes are within a
  query or two of each other.
- **Hybrid does not beat semantic search on this set.** Fusing BM25 into the
  vector ranking costs 0.05–0.08 on MRR, nDCG@10 and recall@10. The nDCG@10
  and recall@10 intervals exclude zero (uncorrected); the MRR interval ends at
  zero. Most of the loss is in paraphrase queries (MRR 0.89 → 0.68), where
  BM25 has little to add. Exact-name queries, where BM25 should help, were
  already solved by the vector leg. A plausible reading is that RRF's equal
  weighting lets the weaker ranking pull good vector results down; it has not
  been tested.
- **Reranking is not measurably better than hybrid.** The MRR difference is
  −0.035, with an interval from −0.13 to +0.06. Reranking helps paraphrase
  queries (MRR 0.68 → 0.76) and hurts exact-name ones (0.93 → 0.86;
  `exact-name-database-findbyid` drops from rank 1 to rank 3). 51 queries
  cannot tell the net effect from zero.
- **This set is too small and too synthetic to choose a default from.** 99
  symbols in five toy projects, one labeller. The ranking above says the
  semantic leg matters; it does not say semantic-only should replace hybrid on
  real repositories, where identifiers are long, domain-specific and far more
  numerous. Nothing here was tuned on this set, and nothing should be: RRF `k`,
  leg weights, the rerank pool and model choice belong on a separate
  development split, with this set kept for the final measurement. That split
  now exists — see [the real-repository set](#real-repository-held-out-set-95).
  #157 used this set that way: it is the independent check of the default
  that was chosen on the real-repository set.

### The exact-name failure

`exact-name-userservice-get-user` searches `"UserService get_user"`, and BM25
returns no labelled answer in the top 10. Naming the class repeats the token
`user`. This lifts bare `user` variables and the `UserService` class itself
above the getter that was asked for. With `multilingual-e5-small` the vector
leg barely helped: `semantic` ranked a labelled getter fifth, and `hybrid` and
`hybrid+rerank` missed it. The default since #157 ranks the getter first in
`semantic` and second in `hybrid`, but the reranker moves it down to ninth. For
BM25, qualifying a query with its class still makes retrieval *worse*, the
opposite of what a user typing it would expect. The query stays in the set so
that a fix shows up as a win.

## Real-repository held-out set (#95)

The golden set above is 51 queries over 96 symbols in five toy fixtures,
labelled by the same automation that wrote the search code. It is a good
regression guard and a poor place to choose parameters: anything tuned on it
would be tuned to it. RRF `k = 60` and the 100 vector candidates of hybrid
search were asserted, never measured. This section describes the set built to
measure them, how they were tuned, and what came out.

```bash
crates/myceliums-benchmarks/real-repos/fetch.sh          # check out the pinned repositories
cargo run -p myceliums-benchmarks --bin real-repo-eval    # score, sweep on dev, confirm on held-out
cargo run -p myceliums-benchmarks --bin real-repo-review -- --reviewer <handle>   # review the labels
```

### The set

168 queries over four open-source repositories, each pinned to the commit of
a release and fetched by `real-repos/fetch.sh` into a cache directory
(`$MYC_EVAL_REPOS_DIR`, default `~/.cache/myceliums-eval-repos`) — never
vendored. The evaluator refuses a checkout at any other commit.

| Repository | Language | Release · commit | Symbols | Queries |
| --- | --- | --- | ---: | ---: |
| psf/requests | Python | `v2.34.2` · `6e83187b8f` | 801 | 42 |
| pallets/flask | Python | `3.1.3` · `22d924701a` | 1,574 | 42 |
| gin-gonic/gin | Go | `v1.12.0` · `73726dc606` | 1,898 | 42 |
| honojs/hono | TypeScript | `v4.13.18` · `f6fbaf0299` | 10,420 | 42 |

Each repository has 9 `exact-name`, 10 `paraphrase`, 14 `behavioural` and 9
`conceptual` queries (the golden set's closed vocabulary). Each repository is
indexed on its own, as `myc analyze` indexes one repository; vector search is
exact at every size (see the ANN section), so hono's 10,420 symbols are
scanned exactly like the smaller repositories.

**Corpus.** `Corpus::load_repository` walks a checkout with the analyzer's
discovery rules (hidden directories, `node_modules`, `target`, `dist`,
`build`, virtualenvs and `__pycache__` skipped; symlinks not followed) and its
pre-parse filter `should_skip_file` under the default `[analysis]` settings.
Tests and examples stay in: they are what an agent's search competes with in a
real repository. As in the golden set, Markdown and other prose files are not
corpus — the labels are code symbols. A ranking that returns two symbols with
the same `(file, qualified_name)` (overloads, a getter and its setter) scores
the second as a miss in its slot, so one answer never counts twice.

**Labels.** Every label is a `(file, qualified_name)` pair the parser
produces, with a `why` naming what in that symbol's code answers the query,
plus a per-query `rationale` saying what was deliberately left out. They were
drafted by an AI agent reading the code at the pinned commit — never from
myceliums search output, which would have let the engine grade itself — and
are marked `"labelled_by": "agent:claude"`, `"reviewed_by": null`. **No human
has reviewed them yet; the set is not authoritative until one has**
(`real-repo-review` prints each query with its labels' source and records the
reviewer). The labelling rules applied across all four repositories — notably
"one implementation in several files: label every copy" and "thin wrappers
only when the query names them" — are in
[`real-repos/README.md`](../real-repos/README.md).

### Development and held-out split

`RealRepoSet::split` puts each query in `dev` or `held-out` deterministically:
within each (repository, intent) stratum, queries are ordered by SHA-256 of a
fixed salt and their id, and the first `round(0.6 × n)` are dev. That gives 96
dev and 72 held-out queries, 24 + 18 per repository, every stratum split as
close to 60/40 as its size allows. The assignment depends on the ids only — not
on file order, machine or run — and adding a query to a stratum moves at most
one other across the boundary (`adding_a_query_moves_at_most_one_other`). The
report records the full assignment.

Parameters are chosen on dev only. Held-out is read to confirm or reject the
dev choice.

### Sweep protocol

Fixed before any number was seen:

- **Grid** — every combination of RRF `k` ∈ {10, 20, 40, 60, 100} and minimum
  vector candidates ∈ {50, 100, 200, 400}: 20 configurations, the shipped
  `k = 60`, 100 candidates among them. Hybrid search exposes no other knob.
- **Selection** — the highest dev mean nDCG@10 wins; the shipped default is
  the incumbent, so a tie keeps it.
- **Confirmation** — the winner and the default are run on held-out through
  the production `hybrid_search_with` / `hybrid_search`, and the paired
  bootstrap difference (10,000 resamples, 95%) is taken on nDCG@10.
- **Decision** — the defaults change only if that held-out interval lies
  wholly above zero. Otherwise they stay, whatever dev said: the dev winner is
  the best of 20 tries on the queries it was picked on, and its dev margin is
  biased upward by exactly that.

Scoring 20 configurations per query by calling `hybrid_search_with` 20 times
would repeat the BM25 pass and the query embedding 20 times. The sweep instead
computes them once per query (`ModelIndex::fusion_inputs`: the production
`search_symbols`, `embed_query` and `Store::vector_search` with
`limit.max(candidates)`) and fuses with the production
`reciprocal_rank_fusion`. The evaluator checks on every dev query that this
reproduces the production `hybrid_search` scores exactly at the shipped
defaults, and fails the run otherwise. The held-out confirmation does not rely
on the shortcut.

Not swept: the rerank pool and the models; the vector index is #117's
subject (it is now an exact scan).

### CI

`.github/workflows/retrieval-quality-real-repos.yml` runs the whole thing
weekly and on `workflow_dispatch` — report-only, with the summary in the job
summary and the JSON report as an artifact. Indexing four repositories and
reranking 168 queries took 88 and 109 minutes in the two runs so far on a
hosted runner (reranking is most of it), far
too long for every pull request; the golden-set gate above stays the per-PR
check. The checkouts are cached under a key derived from the pins only, the
model weights share the golden-set job's cache, and the job embeds in batches
of 32 (`MYC_EVAL_EMBEDDING_BATCH`) because the shipped batch of 256 took the
16 GB runner down — batch size changes padding, not vectors beyond float noise.
The job fails only when it cannot measure honestly: a checkout at the wrong
commit, a label naming no corpus symbol, or a sweep that no longer reproduces
the production hybrid ranking.

### Recorded results — real repositories

> **This run predates the #157 default switch.** It measured
> `multilingual-e5-small` with template 1, the default until #157, which is now
> the fast option. The default since #157 is `jina-embeddings-v2-base-code`
> with template 2 and chunking. Its semantic and hybrid scores on this set are
> variant E in the [#157 results](#results-157), its reranked scores in
> "Owner decision" there; the next weekly run records it with every sweep.

Recorded on 2026-11-19 by the CI workflow (`linux-x86_64`, hosted runner),
dataset `2026-11-12` (digest `0eeb0ba91cf3…`), shipped models
`multilingual-e5-small` (embedding-text version 1) and `bge-reranker-v2-m3`
via fastembed 4.9.1, rerank pool 20, embedding batch 32. The full report is
[`real-repos/recorded-run.json`](../real-repos/recorded-run.json). It names
commit `e0feab8…`: this branch before its final rebase onto main's #136/#137,
which touch neither the search paths nor the parser output — all four
corpora parse to byte-identical symbol inventories after the rebase. Its
`-dirty` suffix came from the untracked `tee` log in the CI workspace, not from
uncommitted code; the evaluator now ignores untracked files there.

**One label has changed since.** Review feedback found a missing answer:
`requests-conceptual-session-cookie-persistence` (a dev query) now also labels
`SessionRedirectMixin.resolve_redirects`, which carries cookies across redirect
hops. The dataset moved to version `2026-11-19`; the run below was measured on
`2026-11-12` and has not been repeated, so that one dev query is scored
against seven labels instead of eight. The held-out numbers, and therefore
the decision, are unaffected. The next weekly run measures the current set.

**All labels are unreviewed agent drafts.** Read every number below as
provisional.

All 168 queries:

| Mode | MRR@10 | nDCG@10 | recall@10 | hit@1 | hit@10 | R-precision |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `lexical` | 0.3834 | 0.3818 | 0.5050 | 0.2619 | 0.6250 | 0.2619 |
| `semantic` | 0.5025 | 0.4774 | 0.5922 | 0.4167 | 0.7083 | 0.3485 |
| `hybrid` | 0.4928 | 0.4818 | 0.6268 | 0.3750 | 0.7619 | 0.3325 |
| `hybrid+rerank` | 0.5491 | 0.5320 | 0.6397 | 0.4286 | 0.7679 | 0.3951 |

Held-out split only (72 queries):

| Mode | MRR@10 | nDCG@10 | recall@10 | hit@1 | hit@10 | R-precision |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `lexical` | 0.4451 | 0.4388 | 0.5840 | 0.3056 | 0.7083 | 0.2807 |
| `semantic` | 0.5611 | 0.5481 | 0.6706 | 0.4722 | 0.7778 | 0.4082 |
| `hybrid` | 0.5884 | 0.5639 | 0.7065 | 0.4722 | 0.8611 | 0.3972 |
| `hybrid+rerank` | 0.6029 | 0.5737 | 0.6954 | 0.4444 | 0.8472 | 0.4093 |

Differences, paired bootstrap 95% CI, uncorrected; **bold** intervals exclude
zero:

| Comparison | Δ nDCG@10, all 168 | Δ MRR@10, all 168 | Δ nDCG@10, held-out 72 |
| --- | ---: | ---: | ---: |
| semantic − lexical | **+0.096 [+0.044, +0.146]** | **+0.119 [+0.058, +0.179]** | **+0.109 [+0.029, +0.189]** |
| hybrid − lexical | **+0.100 [+0.069, +0.132]** | **+0.109 [+0.073, +0.146]** | **+0.125 [+0.078, +0.171]** |
| hybrid+rerank − lexical | **+0.150 [+0.096, +0.204]** | **+0.166 [+0.101, +0.230]** | **+0.135 [+0.058, +0.208]** |
| hybrid − semantic | +0.004 [−0.033, +0.041] | −0.010 [−0.056, +0.036] | +0.016 [−0.043, +0.075] |
| hybrid+rerank − hybrid | **+0.050 [+0.008, +0.091]** | +0.056 [−0.000, +0.113] | +0.010 [−0.050, +0.068] |

By repository, nDCG@10 / MRR@10:

| Repository | `lexical` | `semantic` | `hybrid` | `hybrid+rerank` |
| --- | ---: | ---: | ---: | ---: |
| requests | 0.531 / 0.528 | 0.539 / 0.581 | 0.582 / 0.598 | 0.637 / 0.667 |
| flask | 0.483 / 0.469 | 0.596 / 0.611 | 0.608 / 0.609 | 0.647 / 0.631 |
| gin | 0.360 / 0.370 | 0.521 / 0.540 | 0.498 / 0.519 | 0.520 / 0.544 |
| hono | 0.153 / 0.167 | 0.254 / 0.278 | 0.240 / 0.245 | 0.324 / 0.355 |

By intent, MRR@10 / nDCG@10, all queries:

| Intent (queries) | `lexical` | `semantic` | `hybrid` | `hybrid+rerank` |
| --- | ---: | ---: | ---: | ---: |
| `exact-name` (36) | 0.386 / 0.451 | 0.617 / 0.670 | 0.523 / 0.589 | 0.720 / 0.751 |
| `paraphrase` (40) | 0.366 / 0.407 | 0.357 / 0.392 | 0.441 / 0.480 | 0.469 / 0.498 |
| `behavioural` (56) | 0.386 / 0.386 | 0.497 / 0.482 | 0.485 / 0.489 | 0.545 / 0.516 |
| `conceptual` (36) | 0.395 / 0.278 | 0.557 / 0.372 | 0.532 / 0.366 | 0.473 / 0.375 |

**Sweep on dev (96 queries).** The fused dev rankings reproduced the
production `hybrid_search` scores on all 96 dev queries at the shipped
defaults. Δ is against the shipped `k = 60`, 100 candidates on the same
queries:

| RRF k | 50 candidates | 100 candidates | 200 candidates | 400 candidates |
| ---: | ---: | ---: | ---: | ---: |
| 10 | 0.4220 (+0.002) | 0.4218 (+0.002) | 0.4218 (+0.002) | 0.4219 (+0.002) |
| 20 | **0.4244 (+0.004)** | 0.4242 (+0.004) | 0.4195 (−0.001) | 0.4195 (−0.001) |
| 40 | 0.4235 (+0.003) | 0.4230 (+0.003) | 0.4216 (+0.001) | 0.4216 (+0.001) |
| 60 | 0.4209 (+0.001) | 0.4202 (shipped) | 0.4172 (−0.003) | 0.4172 (−0.003) |
| 100 | 0.4219 (+0.002) | 0.4201 (−0.000) | 0.4169 (−0.003) | 0.4169 (−0.003) |

Cells are dev nDCG@10. No dev difference has an interval that excludes zero
except `k = 60` with 50 candidates, whose +0.001 [+0.000, +0.002] is a single
query moving by a fraction of a rank.

**Held-out confirmation (72 queries).** The dev winner, `k = 20` with 50
candidates, against the shipped default, both through the production path:

| Metric | Δ (k = 20, 50 − shipped) [95% CI] |
| --- | ---: |
| nDCG@10 | −0.001 [−0.015, +0.014] |
| MRR@10 | −0.003 [−0.013, +0.007] |
| recall@10 | +0.007 [−0.023, +0.045] |
| hit@10 | −0.014 [−0.069, +0.028] |

**Decision: the defaults stay** — `k = 60` and 100 vector candidates. The dev
lead of +0.004 does not survive on held-out, where the difference is
indistinguishable from zero in both directions.

### What the numbers say — and do not

- **The parameters do not matter much on this set.** All 20 configurations
  sit within ±0.004 nDCG@10 of the default on dev. With a result list of 20,
  more than 100 vector candidates only adds deep vector-only symbols that
  rarely reach the top 20, and slightly hurt; fewer than 100 changed
  almost nothing. RRF `k` between 10 and 100 reorders a few near-ties. The
  values that ship were asserted, not tuned; they now are measured, and
  nothing measurably beats them.
- **On real repositories hybrid and semantic search are not distinguishable.**
  The golden set showed hybrid 0.046 nDCG@10 below semantic (interval
  excluding zero). Here the difference is +0.004 [−0.033, +0.041] overall and
  +0.016 [−0.043, +0.075] on held-out — intervals about ±0.04 and ±0.06 wide,
  so a real difference of that size either way is not ruled out. The two
  trade places by intent: fusion helps `paraphrase` queries (nDCG@10
  0.392 → 0.480) and costs `exact-name` queries (0.670 → 0.589). A plausible
  reading, not checked query by query: BM25 contributes where a paraphrase
  still shares a domain word with the identifier, and on exact names it lifts
  other symbols that repeat the name — tests, callers — into the fused list.
  Hybrid finds *something* more often (hit@10 0.762 vs 0.708, recall@10
  +0.035), semantic puts it first more often (hit@1 0.417 vs 0.375).
- **Everything model-backed beats BM25 by about 0.1 nDCG@10**, on all queries
  and on held-out alike — the one finding that carries over from the golden
  set unchanged.
- **Reranking helps on all queries, not provably on held-out.** +0.050
  [+0.008, +0.091] nDCG@10 over 168 queries, +0.010 [−0.050, +0.068] over the
  72 held-out ones; the gain is concentrated in `exact-name` queries (0.589 →
  0.751). The reranker was not tuned, so all 168 queries are a fair sample for
  it; the held-out interval is simply wider.
- **hono is hard.** 10,420 symbols, 8,503 of them in test, runtime-test and
  benchmark files (6,604 are local constants there); every mode scores
  0.15–0.36 nDCG@10 there against 0.48–0.65 on the Python repositories. An
  exploratory run before #135, when hono's vectors still went through the
  IVF-PQ index, gave semantic 0.314 nDCG@10 on hono against 0.254 with today's
  exact scan. That gap is not a bug in the exact path and not a reliable
  advantage of the index: see the next section.
- **Scores are lower than on the golden set across the board** (hybrid
  nDCG@10 0.48 vs 0.74). Real identifiers are numerous and repetitive, and
  tests and examples compete with the definitions. The golden-set numbers are
  a regression guard, not an estimate of real-repository quality.

### Exact search against the old IVF-PQ index on hono (#141)

The question: is semantic search on hono worse with the exact scan (0.254
nDCG@10) than with the pre-#117 IVF-PQ index (0.314) because the exact path
is wrong — metric, normalisation, filter or limit, the stale-index bypass,
query/passage prefixes, distance-to-score conversion — or because the index's
errors happened to suit these labels? Only hono is affected: the old index
was built from 5,000 rows, and the other three repositories are smaller, so
their numbers in the two CI runs are identical query for query.

`exact-vs-ann` indexes hono once and embeds each query once, then searches the
same query vector through the production store and through the pre-#117
index (IVF-PQ, 16 sub-vectors, √n = 102 partitions, LanceDB's default 20
probes, no refine) built over the same table:

```bash
crates/myceliums-benchmarks/real-repos/fetch.sh
cargo run -p myceliums-benchmarks --bin exact-vs-ann -- --repo hono --builds 5 \
    --out crates/myceliums-benchmarks/real-repos/exact-vs-ann-hono.json
```

The run fails if the production results are not the brute-force top 20 by
cosine over every stored vector, in order, with the cosine as score, or if
they differ from the ranking `real-repo-eval` scores. The index is rebuilt
five times because its k-means training is not deterministic. A third
ranking, brute-force cosine over the symbols outside test files
(`is_test_file`: `*.test.*`, `*.spec.*`, `test/`, `runtime-tests/`,
`benchmarks/`, `perf-measures/`, …), shows what test code costs. Recorded
2026-11-20 on macOS (aarch64, debug build), embedding batch 32, on main after
#144 (hono now parses to 10,470 symbols; the labels are unchanged), dataset
`2026-11-19`; the full per-query report is
[`real-repos/exact-vs-ann-hono.json`](../real-repos/exact-vs-ann-hono.json).

**The exact path is exact.** Over 42 queries × 20 results, the largest
difference between the score production exposes and the brute-force cosine
was 1.3 × 10⁻⁷ and every result was the next-best cosine (rank error 0). The
exact ranking is the one `real-repo-eval` scored, and its nDCG@10, 0.2538,
matches the CI record to four decimals on another platform. Normalisation
(both sides unit length), metric (L2 on unit vectors = cosine order), the
`1 − d²/2` score, the repository filter and the limit are therefore all
consistent; a pre-#117 index present on the table does not change a single
production result. `production_search_returns_the_brute_force_top_k` pins
this on every `cargo test`: 2,000 clustered vectors with exact duplicates,
a stale IVF-PQ index on the table, k = 20 and 100.

**The index's advantage is noise.** All 42 hono queries, Δ = IVF-PQ − exact,
paired bootstrap (10,000 resamples, 95%):

| Ranking | nDCG@10 | MRR@10 | recall@10 | true top 10 returned | top 10 in test files | Δ nDCG@10 [95% CI] | better / worse / same |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| exact (production) | 0.2538 | 0.2779 | 0.3333 | 1.000 | 0.676 | — | — |
| IVF-PQ build 1 | 0.2871 | 0.3453 | 0.3618 | 0.302 | 0.395 | +0.033 [−0.022, +0.089] | 14 / 6 / 22 |
| IVF-PQ build 2 | 0.2651 | 0.2765 | 0.3885 | 0.312 | 0.462 | +0.011 [−0.066, +0.090] | 14 / 10 / 18 |
| IVF-PQ build 3 | 0.2934 | 0.3361 | 0.3611 | 0.286 | 0.343 | +0.040 [−0.045, +0.119] | 14 / 8 / 20 |
| IVF-PQ build 4 | 0.2345 | 0.2562 | 0.3351 | 0.288 | 0.312 | −0.019 [−0.095, +0.055] | 9 / 12 / 21 |
| IVF-PQ build 5 | 0.2878 | 0.2853 | 0.4093 | 0.295 | 0.381 | +0.034 [−0.043, +0.115] | 13 / 10 / 19 |
| IVF-PQ, mean of the 5 builds | — | — | — | — | — | +0.020 [−0.033, +0.073] | — |
| exact, test files excluded | 0.4703 | 0.4731 | 0.6036 | — | 0 | **+0.217 [+0.139, +0.301]** | — |

The CI pair behind the issue — the exploratory IVF-PQ run (`b9edb94`) and the
recorded exact run, both `linux-x86_64` — differs on 25 of 42 queries, 19
for the index and 6 against, Δ +0.060 [−0.031, +0.141] (10,000 paired
resamples over the per-query scores in the two reports). One build drawn on another machine; the five
here range from 0.235 to 0.293, every interval includes zero, and the mean
of the five is +0.020.

- **It is a different ranking each build, not a better one.** The index
  returns only 29–31% of the true top 10 (the 0.4 measured on Django in the
  ANN section). Which neighbours it drops changes with the k-means
  initialisation: on 33 of 42 queries the five builds disagree with each
  other (mean spread 0.35 nDCG@10, up to 1.0), and on 9 queries one build
  beats exact while another loses to it. `hono-exact-name-errorboundary-component`
  scores 0.31, 0.00, 0.00, 0.22 and 0.61 over the five builds against exact
  0.26.
- **Why it can look better on hono: test code.** Two thirds of the exact top
  10 (0.676) are symbols in test files, which no label names — `App` in
  `dom.test.tsx` outranks `ErrorBoundary` in `components.ts`, and the
  query's other `ErrorBoundary` copy sits at rank 56. The index's errors
  displace whatever is in the top 10, and since most of it is test code, they
  displace mostly test code (0.31–0.46 of its top 10). That frees slots that
  a labelled symbol from ranks 11–100 sometimes fills — 49 of the 129 labels
  sit there, 28 in the exact top 10, 52 below rank 100. It also loses true
  answers: `exact-name` queries, where the label is usually in the exact top
  10, drop from 0.585 to 0.485 averaged over builds, while the queries whose
  labels are deep (`paraphrase` 0.072 → 0.138, `conceptual` 0.122 → 0.229)
  gain.
- **The real lever is test code, not the index.** Dropping test files from
  the exact ranking lifts hono semantic search from 0.254 to 0.470 nDCG@10,
  +0.217 [+0.139, +0.301], in every intent (`exact-name` 0.831). This is an
  upper bound under these labels — they never name test code, and a user who
  searches for a test would lose it — but it says where hono's low scores
  come from. Ranking test files lower is a product question for its own
  issue, not a reason to bring back an index that is wrong 70% of the time.

**Verdict for #141:** (c), approximation noise, with a corpus-specific
reason it skews positive here — not (a), a bug in the exact path, which
agrees with brute force to 10⁻⁷, and not (b), a scoring artefact: the same
scorer, labels and query vectors score both paths. Nothing changes in the
product. Limits: 42 queries with unreviewed agent-drafted labels; one
repository; five builds; the hybrid and hybrid+rerank differences between
the two CI runs (+0.095 and +0.059 nDCG@10 on hono) were not re-measured
here — the vector leg of hybrid search is the same exact scan this section
checks, so the same reading applies to its candidates, but the size of the
effect on fused rankings is not measured.

### Test-code demotion (#146)

The #141 finding — two thirds of hono's exact semantic top 10 is test code,
and dropping it lifts nDCG@10 from 0.254 to 0.470 — made test code a ranking
question. Search now ranks it lower by default; this section says how much
lower and why.

**Classification.** At index time each symbol is marked test or product code
by unambiguous language conventions (`myceliums_core::parser::classify`; the
rules are listed in [`docs/reference/mcp-tools.md`](../../../docs/reference/mcp-tools.md#test-code)).
Test helpers that ship with the product, benchmarks and examples are product
code. The share of symbols classified as test code is large: requests 481 of
801, flask 1,126 of 1,574, gin 1,150 of 1,950, hono 8,440 of 10,470. One
regular label names test code.

**Demotion.** Every mode reorders its ranking by rank position: a test at
position `p` is placed as if at `p / w`, ties keeping the earlier symbol
first; `w = 1` reorders nothing. Rank positions, not scores, because BM25
scores, cosines, RRF scores and cross-encoder logits live on unrelated scales
and one weight has to mean the same in all of them. Hybrid search reorders the
fused list before it is cut; with `--rerank` the pool comes from the demoted
hybrid list and the cross-encoder's order is reordered again. Each mode reads
`limit / w` candidates, enough to make the top `limit` exact.

**Why the regular queries alone cannot pick `w`.** Their labels name the
code under test, almost never a test, so every step towards excluding tests
scores better on them — a sweep over them alone always picks the strongest
weight it is offered. What demotion costs is visible only on queries that
*look for* tests. `real-repos/test-seeking.json` adds 20 of them, five per
repository ("which tests cover `should_bypass_proxies`", "tests for the CORS
middleware", …), labelled like the regular set by reading the code: the test
functions that exercise the feature; in hono, whose tests are `describe`/`it`
callbacks the parser does not extract, the test file's `app` constant (the
app under test) and its named helpers. They are agent-drafted and unreviewed
like the rest, and not split: they are a constraint, not a tuning target.

**Protocol**, fixed before the run below:

- Grid `w ∈ {1, 0.5, 0.33, 0.25, 0.2, 0.1}`; below 0.1 the best test falls
  off a ten-result page entirely.
- Score every weight in all four modes on the 96 dev queries and on the 20
  test-seeking queries.
- Choose the **strongest** weight whose test-seeking hit@10, averaged over
  the modes, is at least **0.8×** its value at `w = 1`, and whose dev
  objective — nDCG@10 averaged over the modes — is higher than at `w = 1`.
- Confirm on the 72 held-out queries: chosen vs `w = 1` through the
  production paths, paired bootstrap of the objective; demotion stays on by
  default only if that interval lies wholly above zero.

The dev sweep reorders rankings computed once per query (the BM25 list, the
fused hybrid list) with the production `TestPolicy::top`; semantic search runs
per weight; each distinct rerank pool is reranked once. The run fails unless
the sweep reproduces the production scores of every mode at the shipped
weight and at `w = 1`, on every dev and test-seeking query.

**Results.** Run
[44815708513](https://github.com/marcmantei/myceliums/actions/runs/44815708513)
(hosted runner, `linux-x86_64`, commit `3451b49`, dataset `2026-11-19`
plus test-seeking set `2026-11-20`, shipped models, embedding batch 32). The
sweep reproduced the production scores of every mode at weights 0.25 (then
shipped) and 1 on all 96 dev and 20 test-seeking queries. All labels are
unreviewed agent drafts.

Dev split (96 queries), nDCG@10; Δ is the objective against `w = 1`, and the
last columns are the test-seeking queries' hit@10 and nDCG@10, means over the
four modes:

| Weight | `lexical` | `semantic` | `hybrid` | `hybrid+rerank` | Objective | Δ objective [95% CI] | Test-seeking hit@10 | Test-seeking nDCG@10 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 (none) | 0.3389 | 0.4243 | 0.4199 | 0.4997 | 0.4207 | — | 0.7375 | 0.5248 |
| 0.5 | 0.3690 | 0.4516 | 0.4590 | 0.5238 | 0.4508 | +0.030 [+0.023, +0.037] | 0.7250 | 0.4863 |
| 0.33 | 0.4058 | 0.4830 | 0.5024 | 0.5524 | 0.4859 | +0.065 [+0.051, +0.080] | 0.7000 | 0.3769 |
| 0.25 | 0.4148 | 0.4915 | 0.5049 | 0.5529 | 0.4910 | +0.070 [+0.055, +0.086] | 0.7000 | 0.3519 |
| **0.2** | 0.4175 | 0.4980 | 0.5168 | 0.5563 | 0.4972 | +0.077 [+0.060, +0.094] | 0.6750 | 0.3114 |
| 0.1 | 0.4330 | 0.5285 | 0.5414 | 0.5749 | 0.5195 | +0.099 [+0.076, +0.123] | 0.5250 | 0.1668 |

The floor is 0.8 × 0.7375 = 0.59. Weight 0.1 falls below it (0.525), so 0.2,
the strongest weight above it, is chosen and **ships**
(`DEFAULT_TEST_WEIGHT = 0.2`; a test ranked `p` lands no lower than `5p`).
As expected, every regular-query cell improves monotonically with stronger
demotion.

**Held-out confirmation (72 queries), weight 0.2 − tests included,** through
the production paths: objective **+0.090 [+0.067, +0.114]**, so demotion
stays on by default.

| Mode | Δ nDCG@10 | Δ MRR@10 | Δ recall@10 | Δ hit@10 |
| --- | ---: | ---: | ---: | ---: |
| `lexical` | **+0.088 [+0.055, +0.124]** | **+0.102 [+0.058, +0.149]** | **+0.056 [+0.021, +0.101]** | **+0.056 [+0.014, +0.111]** |
| `semantic` | **+0.081 [+0.052, +0.113]** | **+0.093 [+0.053, +0.141]** | **+0.063 [+0.025, +0.110]** | **+0.069 [+0.014, +0.139]** |
| `hybrid` | **+0.084 [+0.056, +0.115]** | **+0.081 [+0.044, +0.123]** | **+0.068 [+0.033, +0.110]** | +0.042 [+0.000, +0.097] |
| `hybrid+rerank` | **+0.106 [+0.070, +0.145]** | **+0.095 [+0.050, +0.146]** | **+0.126 [+0.069, +0.196]** | **+0.083 [+0.028, +0.153]** |

By repository, all 168 queries, nDCG@10 / MRR@10, tests included → weight
0.2; every Δ nDCG@10 interval lies above zero:

| Repository | `lexical` | `semantic` | `hybrid` | `hybrid+rerank` |
| --- | ---: | ---: | ---: | ---: |
| requests | 0.531 / 0.528 → 0.628 / 0.645 | 0.539 / 0.581 → 0.647 / 0.664 | 0.581 / 0.598 → 0.698 / 0.731 | 0.637 / 0.667 → 0.714 / 0.744 |
| flask | 0.483 / 0.469 → 0.556 / 0.549 | 0.596 / 0.611 → 0.664 / 0.696 | 0.608 / 0.609 → 0.692 / 0.682 | 0.647 / 0.631 → 0.694 / 0.669 |
| gin | 0.357 / 0.370 → 0.474 / 0.485 | 0.521 / 0.540 → 0.560 / 0.589 | 0.493 / 0.520 → 0.566 / 0.588 | 0.518 / 0.544 → 0.598 / 0.611 |
| hono | 0.153 / 0.167 → 0.197 / 0.201 | 0.254 / 0.278 → 0.345 / 0.370 | 0.239 / 0.244 → 0.333 / 0.342 | 0.324 / 0.355 → 0.429 / 0.460 |
| **all 168** | 0.381 / 0.383 → 0.464 / 0.470 | 0.477 / 0.502 → 0.554 / 0.580 | 0.480 / 0.493 → 0.572 / 0.586 | 0.531 / 0.549 → 0.609 / 0.621 |

**What it costs: the test-seeking queries (20), tests included → weight
0.2.**

| Mode | hit@10 | nDCG@10 | MRR@10 | Δ nDCG@10 [95% CI] |
| --- | ---: | ---: | ---: | ---: |
| `lexical` | 0.750 → 0.550 | 0.375 → 0.185 | 0.362 → 0.184 | −0.191 [−0.273, −0.116] |
| `semantic` | 0.700 → 0.650 | 0.575 → 0.448 | 0.583 → 0.467 | −0.127 [−0.178, −0.077] |
| `hybrid` | 0.750 → 0.750 | 0.500 → 0.298 | 0.527 → 0.322 | −0.201 [−0.281, −0.128] |
| `hybrid+rerank` | 0.750 → 0.750 | 0.650 → 0.315 | 0.700 → 0.412 | −0.335 [−0.429, −0.235] |

- **Demotion is a real gain for questions about product code** — +0.08 to
  +0.11 nDCG@10 on held-out in every mode, and in every repository. hono
  gains most in the model-backed modes (semantic 0.254 → 0.345), less than
  the 0.470 upper bound of dropping tests entirely.
- **Searches for tests still find them, lower down.** Hybrid and reranked
  search keep a test in the top 10 as often as without demotion (hit@10
  0.75); keyword search loses most (0.75 → 0.55). But tests are pushed down
  the page: their nDCG@10 roughly halves. The floor constrains hit@10 only,
  by design: an agent looking for tests should say so (`tests=prefer`), and
  the default serves the far more common question. The 0.8 floor was set in
  the review, not derived from the data.
- **Limits.** Twenty test-seeking queries are few (hit@10 moves in steps of
  0.05 per mode), and hono's labels are stand-ins (the test file's `app`)
  because its tests are not extracted symbols. The held-out split had been
  read twice before (#95) and once more by an earlier run of this protocol on
  commit `af33385`, which had a bug (vector hits carried no metadata, so the
  model-backed modes were barely demoted); only its keyword numbers were
  valid, and they agree with these. Intervals ignore clustering by
  repository (see below).

### Limits of this set

- **Unreviewed labels**, drafted by one agent. Until a human reviews them,
  label errors and the labeller's reading of each query are inside every
  number. `real-repo-review` catches wrong labels; it cannot show a reviewer
  the answers that are *missing* (the cookie-persistence query above lacked
  one), so recall-type numbers may be biased in either direction.
- **The held-out split is no longer clean for future tuning.** It was read
  twice here: an exploratory CI run before the final rebase (IVF-PQ still
  active for hono, and a 60-configuration grid that also swept a BM25-leg
  weight of 0.25/0.5/1) picked `k = 20`, 50 candidates, weight 0.25 on dev and
  moved held-out nDCG@10 by +0.012 [−0.037, +0.061]; the weight was then
  dropped to keep the sweep to the knobs hybrid search has, and the protocol
  was re-run as recorded above. Neither look changed a default, but every look
  is a chance to fit the held-out queries. The next tuning question — fusion
  weights, the rerank pool, a model swap — needs fresh held-out queries (new
  queries, or new repositories), not another pass over these 72.
- **Intervals ignore clustering by repository.** The bootstrap resamples
  queries independently, but queries of one repository share a corpus, an
  index and a labeller's reading of that code, so they are not independent.
  With four repositories the honest intervals are wider than those reported
  — likely noticeably so; a cluster (repository-level) bootstrap with four
  clusters would be too coarse to help. Treat a bound near zero as zero.
- **Four repositories, three languages, English queries**; 18–24 queries per
  repository per split. Per-repository and per-intent cells rest on 9–56
  queries and are directions, not estimates.
- **Prose is excluded** from the corpus; an agent searching a real index also
  sees Markdown sections.
- **One platform.** The recorded run is `linux-x86_64`; model arithmetic can
  differ in the last bits elsewhere (see Determinism).

## explore_code (#217)

`explore_code` answers a question with source instead of locations. So the
question is not how high a symbol ranks, but whether one answer of limited size
holds it.

```bash
crates/myceliums-benchmarks/real-repos/fetch.sh
cargo run -p myceliums-benchmarks --release --bin explore-eval                      # dev split
cargo run -p myceliums-benchmarks --release --bin explore-eval -- --split held-out  # confirms a finished change
```

**What is counted.** For each query of the
[real-repository set](#real-repository-held-out-set-95): which labelled
symbols the answer quotes (it names the definition above its source, or holds
at least 80 % of its lines), and the share of the lines of all labelled
symbols. The `search_code` rows are what an agent gets from a search instead:
the locations of its first ten hits, without source. `--embeddings` adds the
rows of an index with embeddings (default model), where `search_code` is a
hybrid search. The sizes are those of the answer alone; the MCP tool takes 400
characters of its limit for the lines around it.

**Tuning.** The weights of the explorer were chosen on the dev split. The
held-out split was run with the finished code, and again after the fixes of a
code review and after those of #218 (which names a question holds), which
changed no weight.

| Split, answer | At least one label | Labels | All labels | Their lines | Characters, mean |
|---|---:|---:|---:|---:|---:|
| dev (96), `search_code`, 10 locations | 0.667 | 0.546 | 0.448 | – | 586 |
| dev, `explore_code`, 8,000 | 0.875 | 0.723 | 0.594 | 0.592 | 6,537 |
| dev, `explore_code`, 12,000 (default) | 0.917 | 0.776 | 0.635 | 0.660 | 9,148 |
| dev, `explore_code`, 16,000 | 0.917 | 0.789 | 0.656 | 0.675 | 11,276 |
| **held-out (72)**, `search_code`, 10 locations | 0.764 | 0.635 | 0.528 | – | 589 |
| held-out, `explore_code`, 8,000 | 0.833 | 0.695 | 0.583 | 0.603 | 6,635 |
| **held-out, `explore_code`, 12,000 (default)** | 0.861 | 0.734 | 0.611 | 0.643 | 9,321 |
| held-out, `explore_code`, 16,000 | 0.889 | 0.793 | 0.694 | 0.688 | 11,437 |

With embeddings, measured before those fixes, which moved no share in the table
above by more than 0.011:

| Split, answer | At least one label | Labels | All labels | Their lines | Characters, mean |
|---|---:|---:|---:|---:|---:|
| dev (96), `search_code`, 10 locations | 0.896 | 0.760 | 0.615 | – | 594 |
| dev, `explore_code`, 8,000 | 0.938 | 0.798 | 0.656 | 0.683 | 6,346 |
| dev, `explore_code`, 12,000 (default) | 0.948 | 0.839 | 0.719 | 0.723 | 8,659 |
| dev, `explore_code`, 16,000 | 0.948 | 0.856 | 0.729 | 0.744 | 10,248 |
| **held-out (72)**, `search_code`, 10 locations | 0.931 | 0.818 | 0.653 | – | 603 |
| held-out, `explore_code`, 8,000 | 0.931 | 0.808 | 0.681 | 0.718 | 6,328 |
| **held-out, `explore_code`, 12,000 (default)** | 0.958 | 0.855 | 0.722 | 0.767 | 8,532 |
| held-out, `explore_code`, 16,000 | 0.972 | 0.877 | 0.736 | 0.782 | 10,068 |

**What the numbers say, and do not.** With the default size an answer quotes a
labelled symbol for 86 % of the held-out questions (96 % with embeddings); a
search lists one among its first ten hits for 76 % (93 %). So with embeddings
the gain is not that more is found, but that the source comes with it: 77 % of
the labelled lines, in an answer fourteen times as long. The labels were
drafted by an agent and checked in #164 under an owner policy, mostly not by a
human ([labels](../real-repos/README.md#review-of-the-labels-164)). The
repositories have between 801 and 10,420 symbols; in a larger one more symbols
say the question's words. With 75,000 symbols of two other repositories mixed
into each index, the dev figures for at least one label fell to 0.531
(`search_code`) and 0.760 (`explore_code`, 12,000; a state of the code shortly
before the finished one). Whether an agent then needs fewer steps is a question
for the [agent benchmark](../../../evals/agent/README.md), not for this one.

## Which prompts get source (#218)

`myc hook-prompt` runs with every prompt to a coding agent and adds an
`explore_code` answer to those that ask about the project's code. Whether it
picks the right ones is measured with `prompt-eval`:

```bash
crates/myceliums-benchmarks/real-repos/fetch.sh
cargo run -p myceliums-benchmarks --release --bin prompt-eval -- --misses   # dev split
```

**The prompts.** [`real-repos/prompts.json`](../real-repos/prompts.json): 416
prompts as developers type them, half English, half German. 176 ask about the
code of the repository they are typed in (requests, flask, gin, hono), 240 about
something else ("commit this", "how do I install docker", "why did you stop?").
They have between one word and 868 characters, more than a third of them over
100. Agents wrote and labelled them; the 192 of the held-out split are from two
agents that saw neither the rule nor the dev split.

**What is counted.** In the index of a prompt's own repository: how many of the
prompts that get source ask about code (precision), and how many of those that
ask about code get it (recall). And in every index: how many of the prompts
about no code get source. The larger an index, the more it says by chance, so
the second count also runs in the index of this repository and of any checkout
given with `--repo`.

| Prompts, in their own repository | Asked | Got source | Precision | Recall |
|---|---:|---:|---:|---:|
| dev, English | 112 | 25 | 1.000 | 0.521 |
| dev, German | 112 | 19 | 1.000 | 0.396 |
| dev, up to 100 characters | 152 | 42 | 1.000 | 0.656 |
| dev, longer | 72 | 2 | 1.000 | 0.062 |
| dev, all | 224 | 44 | 1.000 | 0.458 |
| **held-out**, English | 96 | 13 | 0.846 | 0.275 |
| **held-out**, German | 96 | 9 | 0.889 | 0.200 |
| **held-out**, up to 100 characters | 111 | 18 | 0.833 | 0.385 |
| **held-out**, longer | 81 | 4 | 1.000 | 0.098 |
| **held-out, all** | 192 | 22 | 0.864 | 0.237 |

| Prompts about no code, in the index of | Functions and types | dev (128) | held-out (112) |
|---|---:|---:|---:|
| requests | 801 | 0 | 2 |
| flask | 1,574 | 0 | 0 |
| gin | 1,563 | 0 | 2 |
| hono | 2,788 | 0 | 1 |
| this repository | 18,304 | 0 | 0 |
| a private repository | 43,218 | 0 | 0 |

**How the rule was chosen.** On the dev split, in these six indexes, in three
steps:

1. A first rule asked only whether one symbol says two of the prompt's words and
   40 % of their weight. In the prompts' own small repositories it did well, but
   in the two large indexes the prompts about no code got source 28 times in 128
   tries: among 40,000 functions there is one that says "open" and "request".
2. The second rule also asked how rare the words are together, against the number
   of symbols, and whether the symbols that fit are in one place.
3. A code review then tried prompts of several sentences. All prompts of the set
   had been short, and the longer a text, the more pairs of its words meet in
   some symbol. On 96 new dev prompts, most of them long, the second rule gave
   source to those about no code 72 times in 384 tries. So the evidence is now
   divided by the number of ways to pick as many words from the prompt, and one
   word is enough only for "how does X work" and "explain X".

Both earlier rules had been confirmed on the 96 short held-out prompts (0.958
precision, 0.479 recall), so these are no longer new to the rule. The other 96
held-out prompts, three quarters of them longer than 180 characters, were
written after the review by another agent, and all 192 ran once with the rule of
step 3.

**What the numbers say, and do not.** Nearly all prompts about something else
stay without source, in every index: 5 of 672 tries on the held-out split, all
five with prompts of up to 100 characters. The price is recall, and the dev split
flatters it: of the held-out questions about code 24 % get source. A description
in several sentences says too many different words for one symbol to stand out;
what helps is to name a function or a file. The prompts were written for this
test, not collected from users, and their repositories are small and well known.
Whether the added source helps an agent is measured in the
[agent benchmark](../../../evals/agent/README.md#questions-about-code-and-the-prompt-hook-218).

## Embedding model, document template and chunking (#157)

Until #157 the semantic leg was one vector per symbol from
`multilingual-e5-small`, built from a flat document (kind, name, decorators,
signature, return type, superclasses, then the first 1,792 bytes of the body)
— a model and a template nobody had compared against anything. This section
fixes, **before any number was measured**, what is compared, on which
queries, what a winner must clear, and what it may cost. Results follow in
their own subsection once measured. The protocol kept the default. After the
results, the project owner made variant E the default and waived the
index-time budget for it; see
[Owner decision](#owner-decision-the-default-is-variant-e).

### Budget for the shipped default

A variant can become the default only within all of these limits. They are
measured by `real-repo-eval` on the hosted CI runner (`ubuntu-latest`,
4 vCPU, 16 GB), relative to the incumbent measured in the same workflow
dispatch — `multilingual-e5-small`, template 1, no chunking, through the same
inference code — so runner-to-runner variation cancels:

| Budget | Limit |
| --- | --- |
| Index time | embedding wall time over the four repositories at most **2.5×** the incumbent's |
| Index size | stored vectors (symbol and chunk rows × dimension × 4 bytes) at most **3×** the incumbent's |
| Query latency | semantic query (query embedding + exact vector search, chunk rows included) **p50 ≤ 50 ms, p95 ≤ 150 ms** over the 168 queries, warm |
| Memory | peak RSS of the indexing process at most **1.5×** the incumbent's, at the shipped batch settings |
| Model download | at most **700 MB** — every file of the pinned revision the model needs |
| License | the weights under a permissive license (MIT, Apache-2.0, BSD); local inference, no API key |

Models outside the budget may still ship as opt-in registry entries, with
their measured costs in the model table; they cannot be the default. (After
the results, the owner waived the index-time limit for the shipped default.
This was a decision, not a measurement; see
[Owner decision](#owner-decision-the-default-is-variant-e).)

**Amendment, made before any 768-dimension variant had finished** (the dev
scores of the four 384-dimension variants A, B, C and D′ had been seen; no
held-out score of any variant). It changes how costs are measured, not what
is selected. The first grid run built the evaluator in debug mode, like every
earlier real-repo run. Its first finished variant (`multilingual-e5-small`, template 2,
chunking) measured a semantic query at 41 ms p50 — 71 ms on hono — mostly
debug-mode Rust (the exact vector scan, tokenization), not the model; users
run release builds, and the latency limit is absolute. So the costs (index
time, latency, memory) are taken from a second run of the same grid with the
evaluator built in release mode. Quality does not depend on the build mode:
the release run must reproduce every query's scores of the debug run exactly,
or neither counts. The same first run showed that "the same dispatch" does not
cancel runner speed: every matrix job gets its own machine, and the
incumbent's job embedded more slowly (522 s) than a variant doing strictly
more work (347 s). In the release run each job therefore also indexes the
four repositories with the incumbent, in a separate process on the same
machine, and the time and memory ratios divide by that measurement.

### Variants

Template 2 (structured) puts the high-signal header first: language, kind
and `file::qualified.name`, the qualified name split into words, the
signature, decorators, the doc comment or docstring, then the body with the
duplicated signature line and docstring removed and indentation collapsed.
Chunking embeds a long symbol as its header chunk (the document cut at the
window) plus overlapping body chunks, each prefixed with the symbol's
`file::qualified.name` line; a symbol's vector score is the maximum over its
chunks, and results stay one row per symbol. Containers (classes,
interfaces, enums, modules) are not chunked: their bodies are their members,
which carry their own vectors. Chunking parameters are fixed, not tuned:
a 512-token window for every model, 64 tokens of overlap, at most 16 vectors
per symbol.

| Id | Model | Template | Chunking | Why |
| --- | --- | --- | --- | --- |
| A | `multilingual-e5-small` | 1 | off | the incumbent |
| B | `multilingual-e5-small` | 2 | off | template effect |
| C | `multilingual-e5-small` | 2 | on | chunking effect |
| D, D′ | `granite-embedding-small-english-r2` | 2 | on, off | small, code-aware (47M, 384-d) |
| E, E′ | `jina-embeddings-v2-base-code` | 2 | on, off | code-specialised (161M, 768-d) |
| F, F′ | `coderankembed` | 2 | on, off | code-specialised (137M, 768-d) |
| G, G′ | `gte-modernbert-base` | 2 | on, off | stronger general model (149M, 768-d) |

Every model is downloaded from a pinned HuggingFace revision and its ONNX
weights are checked against a pinned SHA-256. `nomic-ai/CodeRankEmbed`
publishes no ONNX file; its variant uses a third-party fp32 export
(`jamie8johnson/CodeRankEmbed-onnx`), which is what the pin and the hash are
for.

Every variant scores lexical, semantic and hybrid search on all 168 queries
of the real-repository set, with the shipped test-code demotion. The
reranker is left out of the grid (it does not depend on the vectors beyond
its candidate pool, and it is most of the run time); the chosen default is
scored with it once.

### Selection and confirmation

- **Objective** — per query, the mean of semantic and hybrid nDCG@10: the two
  modes the vectors decide. Lexical search does not depend on them.
- **Selection, dev split only (96 queries)** — the in-budget variant with the
  highest mean objective. The incumbent wins ties.
- **Confirmation, held-out split (72 queries)** — the selected variant
  against the incumbent through the production search paths, paired
  bootstrap (10,000 resamples, 95%) of the objective. The default changes
  only if that interval lies wholly above zero; otherwise
  `multilingual-e5-small` with template 1 stays, and this section says so.
  One comparison is pre-registered; the held-out numbers of the other
  variants are reported for completeness, never used to choose.
- **Second confirmation, the golden set (51 queries)** — never tuned on and
  kept for exactly this kind of final measurement (see "What the numbers say"
  above). The new default must not fail the CI gate's rule against the
  current baseline in any mode; the baseline is then re-recorded with it.
- **Chunking** is judged on the **long-symbol slice**: the queries with at
  least one label whose body exceeds 1,792 bytes — the content budget at
  which template 1 truncates a 512-token model. Chunking on against off, same
  model and template, paired bootstrap on the slice; reported for dev,
  held-out and all queries (chunking parameters are not tuned, so all
  queries are a fair sample for it).

**The held-out split has been read before** — for the fusion parameters
(#95) and the test-code weight (#146), never for a model, template or
chunking decision. Each look is a chance to fit it; the golden set is the
independent second confirmation for that reason.

### Results (#157)

Two runs of the grid on the hosted runner: run
[44884767742](https://github.com/marcmantei/myceliums/actions/runs/44884767742)
with the evaluator built in debug mode, and run
[44886094990](https://github.com/marcmantei/myceliums/actions/runs/44886094990)
built in release mode, where every job also indexed the four repositories
with the incumbent on its own machine. `real-repo-compare --same-scores`
confirmed that the two runs agree on every query's scores in all eleven
variants (504 scores each), so the quality numbers below hold for both and the
costs come from the release run. Dataset `2026-11-19`, all 168 queries, the
shipped test-code demotion; the full comparison is
[`real-repos/embedding-variants.json`](../real-repos/embedding-variants.json).
**All labels are unreviewed agent drafts** — read every number as provisional.

**The new inference reproduces the old.** Variant A — the incumbent through
the new ONNX path and batching — scores dev semantic nDCG@10 0.4980 and hybrid
0.5168, exactly the values the #146 run recorded at the shipped test weight,
and the golden set matches main's CI report to the fourth decimal.

**Quality.** Objective: per query the mean of semantic and hybrid nDCG@10.
Δ: paired bootstrap against A (10,000 resamples, 95%, uncorrected); bold
intervals exclude zero.

| Id | Model | Template | Chunking | dev | held-out | all | Δ dev [95% CI] | Δ held-out [95% CI] |
| --- | --- | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| A | `multilingual-e5-small` | 1 | off | 0.5074 | 0.6371 | 0.5630 | — | — |
| B | `multilingual-e5-small` | 2 | off | 0.5232 | 0.6238 | 0.5663 | +0.016 [-0.018, +0.052] | -0.013 [-0.047, +0.022] |
| C | `multilingual-e5-small` | 2 | on | 0.5351 | 0.6241 | 0.5733 | +0.028 [-0.011, +0.068] | -0.013 [-0.047, +0.021] |
| D | `granite-embedding-small-english-r2` | 2 | on | 0.5988 | 0.6840 | 0.6353 | **+0.091 [+0.043, +0.144]** | +0.047 [-0.011, +0.105] |
| D′ | `granite-embedding-small-english-r2` | 2 | off | 0.5867 | 0.6816 | 0.6274 | **+0.079 [+0.034, +0.127]** | +0.044 [-0.014, +0.104] |
| E | `jina-embeddings-v2-base-code` | 2 | on | 0.6370 | 0.7070 | 0.6670 | **+0.130 [+0.074, +0.187]** | **+0.070 [+0.010, +0.128]** |
| E′ | `jina-embeddings-v2-base-code` | 2 | off | 0.6229 | 0.7067 | 0.6588 | **+0.116 [+0.060, +0.172]** | **+0.070 [+0.010, +0.129]** |
| F | `coderankembed` | 2 | on | 0.5957 | 0.6642 | 0.6251 | **+0.088 [+0.033, +0.146]** | +0.027 [-0.030, +0.084] |
| F′ | `coderankembed` | 2 | off | 0.5654 | 0.6721 | 0.6112 | **+0.058 [+0.003, +0.116]** | +0.035 [-0.022, +0.094] |
| G | `gte-modernbert-base` | 2 | on | 0.5989 | 0.6551 | 0.6230 | **+0.091 [+0.041, +0.145]** | +0.018 [-0.043, +0.081] |
| G′ | `gte-modernbert-base` | 2 | off | 0.5934 | 0.6581 | 0.6211 | **+0.086 [+0.037, +0.138]** | +0.021 [-0.040, +0.084] |

**Costs**, release build, 4-vCPU hosted runner. "× A" divides by the
incumbent indexed on the same machine; the incumbent's own time ranged from 211
to 503 s over the eleven machines (2.4×), so the absolute column scales each
ratio to the median machine (344 s). Vectors: symbol and chunk rows ×
dimension × 4 bytes. Latency: one semantic query (query embedding plus exact
search for 20 results, chunk rows included), 168 queries after warm-up. Peak
RSS: the whole evaluator process after indexing all four repositories.

| Id | Index time × A | Embed s (median runner) | Symbols/s | Vectors MB | × A | Query p50 / p95 ms | Peak RSS GB | × A | Download MB | Budget |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| A | 1.01 | 347 | 42.7 | 22.7 | 1.00 | 12.5 / 19.0 | 3.22 | 1.01 | 487 | within |
| B | 1.11 | 382 | 38.7 | 22.7 | 1.00 | 13.4 / 18.3 | 3.25 | 1.03 | 487 | within |
| C | 1.24 | 426 | 34.7 | 23.3 | 1.03 | 11.4 / 20.6 | 3.26 | 1.01 | 487 | within |
| D | 1.34 | 461 | 32.1 | 23.2 | 1.02 | 11.2 / 15.5 | 5.14 | 1.63 | 197 | peak RSS ×1.63 > 1.5 |
| D′ | 1.23 | 422 | 35.1 | 22.7 | 1.00 | 7.9 / 14.2 | 5.09 | 1.59 | 197 | peak RSS ×1.59 > 1.5 |
| E | 4.40 | 1514 | 9.8 | 46.2 | 2.03 | 35.4 / 50.3 | 4.23 | 1.34 | 644 | index time ×4.40 > 2.5 |
| E′ | 4.16 | 1432 | 10.3 | 45.5 | 2.00 | 23.6 / 35.7 | 4.16 | 1.33 | 644 | index time ×4.16 > 2.5 |
| F | 5.61 | 1928 | 7.7 | 46.5 | 2.05 | 47.8 / 74.8 | 4.31 | 1.37 | 548 | index time ×5.61 > 2.5 |
| F′ | 4.99 | 1715 | 8.6 | 45.5 | 2.00 | 44.1 / 68.5 | 4.57 | 1.46 | 548 | index time ×4.99 > 2.5 |
| G | 4.94 | 1698 | 8.7 | 46.3 | 2.04 | 25.2 / 45.1 | 6.42 | 2.00 | 600 | index time ×4.94 > 2.5; peak RSS ×2.00 > 1.5 |
| G′ | 4.52 | 1556 | 9.5 | 45.5 | 2.00 | 27.5 / 37.9 | 6.39 | 1.98 | 600 | index time ×4.52 > 2.5; peak RSS ×1.98 > 1.5 |

**Selection and confirmation.** Only A, B and C are within the budget:
`granite-embedding-small-english-r2` needs 1.6× the incumbent's memory at the
shipped batch settings, every 768-dimension model 4.2–5.6× its indexing time.
Among B and C, C has the higher dev objective (+0.028 [−0.011, +0.068]) and is
selected. On held-out it scores −0.013 [−0.047, +0.021] against A:

| Mode | Δ nDCG@10 | Δ hit@10 |
| --- | ---: | ---: |
| `semantic` | -0.013 [-0.058, +0.034] | +0.042 [-0.014, +0.111] |
| `hybrid` | -0.013 [-0.050, +0.023] | +0.028 [-0.028, +0.083] |

**Protocol outcome: no change.** The held-out interval does not lie above
zero, so by the pre-registered rule the default would have stayed
`multilingual-e5-small` with template 1 and no chunking. The project owner
decided otherwise; see
[Owner decision](#owner-decision-the-default-is-variant-e) below. Variant A's
reranked scores are the ones the #146 run recorded: hybrid+rerank nDCG@10
0.609 / MRR@10 0.621 over all 168 queries at the shipped test weight. Run
[44888947666](https://github.com/marcmantei/myceliums/actions/runs/44888947666)
re-measured A with the reranker through the new inference and got the same
values (0.6089 / 0.6211). Both C and the jina configuration pass the golden
gate's rule against the previous baseline. C: semantic recall@10 +0.043
[+0.002, +0.094], no gated regression. Jina, template 2, chunking: semantic
nDCG@10 +0.104 [+0.024, +0.188], hybrid +0.072 [+0.008, +0.137], no gated
regression.

**Long-symbol slice** — 60 queries (41 dev, 19 held-out) with a label whose
body exceeds 1,792 bytes; objective, chunking on − off, same model and
template 2:

| Model, template 2 | Chunked | One vector | Δ all 60 [95% CI] | Δ dev 41 | Δ held-out 19 |
| --- | ---: | ---: | ---: | ---: | ---: |
| `multilingual-e5-small` | 0.5243 | 0.4918 | **+0.033 [+0.003, +0.066]** | +0.038 [-0.000, +0.083] | +0.020 [-0.025, +0.074] |
| `granite-embedding-small-english-r2` | 0.6252 | 0.5990 | **+0.026 [+0.003, +0.055]** | +0.033 [-0.001, +0.073] | +0.012 [-0.001, +0.030] |
| `jina-embeddings-v2-base-code` | 0.6620 | 0.6339 | **+0.028 [+0.011, +0.047]** | **+0.034 [+0.014, +0.059]** | +0.014 [-0.014, +0.047] |
| `coderankembed` | 0.5871 | 0.5375 | **+0.050 [+0.017, +0.089]** | **+0.073 [+0.026, +0.127]** | -0.000 [-0.027, +0.023] |
| `gte-modernbert-base` | 0.5940 | 0.5798 | +0.014 [-0.003, +0.034] | +0.023 [-0.002, +0.052] | -0.004 [-0.011, +0.000] |

Chunking measurably helps long symbols: the interval over the whole slice
lies above zero for four of the five models, `multilingual-e5-small`
included (+0.033 [+0.003, +0.066]). The held-out part alone — 19 queries — is
too small to confirm it for any model. Chunking costs little: 1.7–2.6% more
texts and 1.5–3% more vector bytes; every chunked variant stays within the
latency limit (the chunk rows add a second exact scan per query).

**By repository**, nDCG@10 / hit@10, all 168 queries (every variant in the
JSON):

| Repository | Mode | A `e5-small` t1 | C `e5-small` t2 + chunks | D `granite-small` t2 + chunks | E `jina-code` t2 + chunks |
| --- | --- | ---: | ---: | ---: | ---: |
| requests | `semantic` | 0.647 / 0.881 | 0.653 / 0.857 | 0.791 / 0.976 | 0.848 / 1.000 |
| requests | `hybrid` | 0.698 / 0.929 | 0.688 / 0.952 | 0.741 / 0.952 | 0.832 / 1.000 |
| flask | `semantic` | 0.664 / 0.905 | 0.626 / 0.952 | 0.733 / 0.952 | 0.668 / 0.857 |
| flask | `hybrid` | 0.692 / 0.929 | 0.646 / 0.929 | 0.663 / 0.952 | 0.700 / 0.952 |
| gin | `semantic` | 0.560 / 0.738 | 0.620 / 0.905 | 0.667 / 0.881 | 0.662 / 0.905 |
| gin | `hybrid` | 0.566 / 0.857 | 0.600 / 0.881 | 0.596 / 0.905 | 0.591 / 0.929 |
| hono | `semantic` | 0.345 / 0.571 | 0.395 / 0.643 | 0.496 / 0.786 | 0.587 / 0.857 |
| hono | `hybrid` | 0.333 / 0.571 | 0.357 / 0.667 | 0.395 / 0.762 | 0.448 / 0.762 |

### Owner decision: the default is variant E

After these results, the project owner made variant E the shipped default:
`jina-embeddings-v2-base-code`, template 2, chunking on (PR #160). The reason
is quality over first-index time. **Index-time budget waived by owner
decision: 4.4× first index; incremental runs reuse vectors.** E breaks only the
index-time limit (4.40× against 2.5×). Every other limit holds: vectors 2.03×
(limit 3×), peak memory 1.34× (1.5×), query p50 / p95 35.4 / 50.3 ms (50 /
150 ms), download 644 MB (700 MB), license Apache-2.0.

What the decision does to the evidence:

- **The held-out interval is a measurement here, not a confirmation.** E has
  the highest dev objective of all eleven variants (0.6370). Without the time
  limit, the pre-registered selection rule would have picked it. But the
  limit was waived after the held-out numbers were known. So E's held-out
  gain, +0.070 [+0.010, +0.128], is reported; it is not the pre-registered
  confirmation.
- **The golden set is the independent check.** Nothing was tuned on it.
  Against `multilingual-e5-small` on the same 99 symbols, E raises nDCG@10 by
  +0.114 [+0.035, +0.196] in semantic search, +0.086 [+0.024, +0.150] in
  hybrid and +0.038 [+0.004, +0.079] in hybrid+rerank (tables in "Recorded
  results" above). It passes the gate's rule against the previous baseline in
  every mode. The baseline was then re-recorded with E, as the protocol
  requires. E and E′ get the same score on every golden query, so this set
  checks the model and the template, not chunking.
- **Chunking ships with it.** On the long-symbol slice, chunking raised
  jina's objective by +0.028 [+0.011, +0.047]. Over all queries its effect is
  within noise (held-out: E 0.7070, E′ 0.7067). It costs 2% more vectors and
  about 6% more indexing time.
- **E with the reranker**, scored once on the real-repository set as the
  protocol asks of a default: run
  [44912391577](https://github.com/marcmantei/myceliums/actions/runs/44912391577)
  (release build at `b033a53`, the shipped test demotion). Over all 168
  queries hybrid+rerank scores nDCG@10 0.652 and MRR@10 0.637 (A: 0.609 /
  0.621); held-out 0.706 / 0.696. As on the golden set, reranking is not
  measurably better than plain hybrid (nDCG@10 +0.009 [−0.029, +0.047]), and
  semantic search alone scores higher than hybrid (0.691 against 0.643;
  hybrid − semantic −0.049 [−0.094, −0.004]).
- **What users pay.** The first index of a repository takes about 4.4× as
  long as with e5-small, and the model is a 644 MB download, once. Later runs
  reuse the vectors of unchanged symbols (#151), so the 4.4× applies to a
  first index and to a full rebuild, not to incremental runs. Every existing
  index is re-embedded once, on its next `myc analyze`. `multilingual-e5-small`
  with `chunking = false` stays available as the fast option: the previous
  default, multilingual, and 4.4× faster to index.

### What the numbers say — and do not

- **Better models exist, at a price the budget does not allow.**
  `jina-embeddings-v2-base-code` with template 2 is the only variant whose
  held-out gain is confirmed — +0.070 [+0.010, +0.128] chunked, +0.070
  [+0.010, +0.129] without, after +0.12–0.13 on dev; on hono its semantic
  nDCG@10 is 0.587 against 0.345. It indexes 4.2–4.4× slower, doubles the
  vector bytes and downloads 644 MB. The budget was set before measuring and
  rules it out. The owner waived the index-time limit for it, and it is the
  default since #157 (see "Owner decision").
- **The small code-aware model is fast but memory-hungry.**
  `granite-embedding-small-english-r2` indexes at 1.2–1.3× the incumbent's
  time, downloads 197 MB, and scores dev +0.08–0.09; on held-out +0.044 and
  +0.047, with intervals reaching down to −0.014 and −0.011. Its peak memory
  at the shipped batch budget is 5.1 GB against 3.2 GB — probably its
  ModernBERT export's attention buffers. Whether a smaller batch budget brings it within
  the memory limit at an acceptable speed is a new question with its own run,
  not a reason to bend this one.
- **Template 2 does not help `multilingual-e5-small`** (dev +0.016, held-out
  −0.013, both intervals across zero). The general-purpose multilingual model
  gains nothing measurable from the structured header; the code-aware models
  were only measured with it.
- **Chunking helps where it can and is invisible elsewhere** — about +0.03 on
  long symbols, with 254–379 chunk vectors added over 14,795 symbols. Over all
  queries its effect is within noise. Under the protocol it would have
  stayed an option. Since the owner decision it is on by default, as part of
  variant E (`[embedding] chunking = false` turns it off).
- **Debug builds and runner choice mislead.** The debug run measured query
  latency at 33–68 ms p50 where the release build needs 8–48 ms, and the same
  configuration indexed up to 2.4× faster on one hosted runner than on another.
  Cost ratios between separate jobs would have been noise; the protocol was
  amended (above) before any 768-dimension result existed.
- **Limits.** Unreviewed labels; the held-out split had been read twice
  before (#95, #146), and 72 queries give intervals of about ±0.035 on the
  objective; one platform; peak memory is the whole evaluator process, which
  dilutes the models' own share; the budget thresholds are judgments, fixed in
  advance, not derived from data.

## ANN recall: what the vector index costs

Every semantic query and the vector leg of every hybrid query search the
`symbols` vector column. Since #117 that search is exact at every size — a flat
scan, which is also what the golden-set numbers above measure. Until #117 a
repository of 5,000 symbols or more got an approximate-nearest-neighbour (ANN)
index that every query went through. `ann-recall` measures what an index
setting costs against exact search, through the production `Store` API, and
what production search returns:

```bash
# Production (exact) search next to the pre-#117 index, synthetic tables:
cargo run -p myceliums-benchmarks --release --bin ann-recall
# The comparison of index settings (issue #117), synthetic or real embeddings:
cargo run -p myceliums-benchmarks --release --bin ann-recall -- --sweep --sizes 5000,20000,50000
cargo run -p myceliums-benchmarks --release --bin ann-recall -- --sweep \
    --repo <checkout> --cache <vectors.bin> --sizes 5000,20000
```

For each table the harness stores the vectors with indexing disabled, checks
that LanceDB's flat scan agrees with brute-force cosine exactly (it must, or
the harness is wrong), then for each setting builds the index with
`create_ann_index`, runs every query through `vector_search` with that
setting's query parameters, and compares the top 10 with the brute-force top
10. Recall is tie-tolerant (a returned row counts if its exact cosine is at
least the 10th best), because real code contains duplicate symbols with
identical vectors. Intervals are 95% bootstrap intervals over the 200 queries.
Latency is wall time of one `vector_search` call (median / 95th percentile)
after three warm-up queries.

**Data.**

- *Synthetic, clustered*: 384-dimensional unit vectors around 64 random
  centres (cosine ≈ 0.5 between cluster mates), seed 92, 200 held-out queries
  from the same distribution. *Uniform*: isotropic noise on the sphere, the
  worst case for any partition-based index.
- *Real*: Django 5.1.4 (`codeload.github.com/django/django/tar.gz/refs/tags/5.1.4`,
  SHA-256 `adbb3c67…5b97dda`), parsed with the shipped parser (39,997 code
  symbols) and embedded with the shipped default model (`multilingual-e5-small`,
  384-d) and document template, exactly as `myc analyze` embeds them. 200
  symbols, sampled with seed 117, are held out; their qualified names split
  into words (`QuerySet.get_or_create` → `query set get or create`) are the
  queries, embedded with the query prefix as a user's query is. The 5,000-
  and 20,000-row tables are prefixes of one seeded order of the remaining
  symbols. 50,000 rows was not measured on real data: Django has fewer
  symbols, and embedding a larger repository was not feasible on the shared
  measurement machine.

**Machine.** One Apple-silicon Mac (10 cores) shared with other build jobs.
The real-embedding and the final-setting rows below were measured with the
machine lightly loaded; the first synthetic sweep ran under heavy load (load
average above 150), so its latencies are inflated and noisy — compare
latencies within a table, not across them. Recall does not depend on load.

### Before: IVF-PQ from 5,000 rows

Until #117 the index was IVF-PQ (√n partitions, 16 one-byte PQ codes per
vector, LanceDB's default 20 probes, no refine step), built from 5,000 rows. It
returned 0.38 of the true top 10 on the clustered synthetic table (PR #116
measured 0.37) and 0.09 on the uniform one. On real embeddings it was no better:
0.42 at 5,000 rows and 0.40 at 20,000. The cause is two-fold, and the real data
shows the second half, which synthetic clusters hide: product quantisation
ranks on coarse distances (a refine step fixes most of that), and 20 probes
cover a shrinking share of √n partitions, so true neighbours in unprobed
partitions are never seen.

### Real embeddings (Django, multilingual-e5-small)

| Rows | Setting | recall@10 [95% CI] | top-1 | build s | latency ms p50 / p95 |
| ---: | --- | ---: | ---: | ---: | ---: |
| 5,000 | flat scan (exact) | 1.000 | 1.00 | — | 2.3 / 2.5 |
| 5,000 | IVF_PQ/16 (before) | 0.419 [0.392, 0.445] | 0.40 | 1.0 | 2.1 / 4.4 |
| 5,000 | IVF_PQ/16 refine=10 | 0.801 [0.772, 0.829] | 0.90 | 1.0 | 2.6 / 3.2 |
| 5,000 | IVF_PQ/16 refine=20 | 0.847 [0.823, 0.871] | 0.90 | 2.0 | 3.4 / 5.4 |
| 5,000 | IVF_PQ/16 nprobes=10 | 0.409 [0.384, 0.436] | 0.37 | 1.0 | 1.7 / 1.9 |
| 5,000 | IVF_PQ/16 nprobes=50 | 0.438 [0.413, 0.464] | 0.39 | 0.9 | 2.3 / 2.8 |
| 5,000 | IVF_PQ/16 nprobes=50 refine=10 | 0.863 [0.842, 0.884] | 0.94 | 0.8 | 3.0 / 3.4 |
| 5,000 | IVF_PQ/32 | 0.540 [0.516, 0.563] | 0.52 | 1.5 | 1.9 / 2.2 |
| 5,000 | IVF_PQ/48 | 0.626 [0.601, 0.650] | 0.59 | 2.3 | 2.0 / 2.3 |
| 5,000 | IVF_PQ/96 | 0.753 [0.732, 0.774] | 0.70 | 3.5 | 2.8 / 3.1 |
| 5,000 | IVF_PQ/96 refine=10 | 0.850 [0.824, 0.874] | 0.86 | 7.1 | 4.4 / 11.0 |
| 5,000 | IVF_FLAT | 0.841 [0.815, 0.865] | 0.87 | 0.2 | 2.0 / 11.8 |
| 5,000 | **IVF_FLAT nprobes=75%** | **0.988 [0.982, 0.993]** | 0.98 | 0.1 | 2.0 / 2.3 |
| 5,000 | IVF_HNSW_SQ ef=100 | 0.852 [0.826, 0.877] | 0.86 | 0.2 | 2.2 / 6.3 |
| 5,000 | IVF_HNSW_SQ nprobes=50% ef=100 | 0.921 [0.905, 0.936] | 0.90 | 0.2 | 2.0 / 2.7 |
| 5,000 | IVF_HNSW_SQ nprobes=75% ef=100 | 0.968 [0.960, 0.976] | 0.96 | 0.1 | 2.1 / 2.5 |
| 20,000 | flat scan (exact) | 1.000 | 1.00 | — | 5.2 / 5.7 |
| 20,000 | IVF_PQ/16 (before) | 0.399 [0.372, 0.427] | 0.30 | 7.4 | 2.7 / 3.8 |
| 20,000 | IVF_PQ/16 refine=10 | 0.724 [0.692, 0.755] | 0.85 | 5.6 | 3.4 / 4.1 |
| 20,000 | IVF_PQ/16 refine=20 | 0.800 [0.771, 0.828] | 0.87 | 5.5 | 3.9 / 4.3 |
| 20,000 | IVF_PQ/16 nprobes=50% refine=20 | 0.869 [0.848, 0.891] | 0.96 | 4.7 | 4.4 / 5.6 |
| 20,000 | IVF_PQ/96 | 0.728 [0.701, 0.754] | 0.67 | 22.0 | 2.9 / 3.4 |
| 20,000 | IVF_PQ/96 refine=10 | 0.824 [0.795, 0.852] | 0.87 | 15.0 | 3.7 / 4.1 |
| 20,000 | IVF_FLAT | 0.798 [0.767, 0.828] | 0.83 | 0.8 | 2.4 / 2.7 |
| 20,000 | IVF_FLAT nprobes=50% | 0.970 [0.960, 0.980] | 0.98 | 0.7 | 2.9 / 3.4 |
| 20,000 | **IVF_FLAT nprobes=75%** | **0.987 [0.980, 0.994]** | 0.99 | 0.6 | 3.3 / 3.7 |
| 20,000 | IVF_HNSW_SQ ef=100 | 0.809 [0.781, 0.836] | 0.81 | 0.7 | 2.5 / 3.7 |
| 20,000 | IVF_HNSW_SQ nprobes=50% ef=100 | 0.952 [0.939, 0.963] | 0.94 | 0.8 | 4.0 / 11.4 |
| 20,000 | IVF_HNSW_SQ nprobes=75% ef=100 | 0.972 [0.964, 0.979] | 0.95 | 0.7 | 3.5 / 4.0 |

`nprobes=N` probes N partitions; `nprobes=P%` probes P% of the √n partitions
(`Probes::Percent`), so 75% is 53 of 70 at 5,000 rows and 106 of 141 at 20,000.
`ef` is the HNSW candidate list (LanceDB default 1.5 × limit); `ef=200` measured
the same as `ef=100` (0.970 and 0.968). The full sweep, 18 more rows per size
(PQ 32/48 with refine, `nprobes=50`, HNSW without probes), is in the
`--sweep` output and behaves as the rows above: nothing reaches 0.95 without
probing a large share of the partitions.

### Synthetic, clustered

| Rows | Setting | recall@10 [95% CI] | latency ms p50 / p95 | flat ms p50 / p95 |
| ---: | --- | ---: | ---: | ---: |
| 5,000 | IVF_PQ/16 (before) | 0.368 [0.349, 0.387] | 2.1 / 9.3 | 5.6 / 25.5 |
| 5,000 | IVF_PQ/16 refine=10 | 1.000 | 2.6 / 6.5 | 5.6 / 25.5 |
| 5,000 | IVF_PQ/96 | 0.745 [0.730, 0.760] | 3.2 / 7.4 | 5.6 / 25.5 |
| 5,000 | IVF_FLAT | 1.000 | 2.0 / 4.5 | 5.6 / 25.5 |
| 5,000 | IVF_HNSW_SQ ef=100 | 0.977 [0.971, 0.983] | 1.8 / 2.6 | 5.6 / 25.5 |
| 20,000 | IVF_PQ/16 (before) | 0.224 [0.208, 0.240] | 3.0 / 5.0 | 12.0 / 37.2 |
| 20,000 | IVF_PQ/16 refine=20 | 0.960 [0.952, 0.969] | 13.4 / 53.3 | 12.0 / 37.2 |
| 20,000 | IVF_PQ/96 refine=10 | 1.000 [0.998, 1.000] | 21.3 / 63.3 | 12.0 / 37.2 |
| 50,000 | IVF_PQ/16 (before) | 0.147 [0.131, 0.162] | 35.1 / 87.4 | 31.1 / 87.9 |
| 50,000 | IVF_PQ/16 refine=20 | 0.765 [0.745, 0.784] | 6.2 / 40.9 | 31.1 / 87.9 |
| 50,000 | IVF_PQ/96 refine=10 | 0.997 [0.995, 0.999] | 31.2 / 100.7 | 31.1 / 87.9 |
| 50,000 | IVF_FLAT | 1.000 | 29.5 / 73.8 | 31.1 / 87.9 |
| 50,000 | IVF_HNSW_SQ ef=100 | 0.970 [0.964, 0.977] | 3.9 / 10.2 | 31.1 / 87.9 |

These rows come from the heavily loaded run (latencies inflated). On the
synthetic clusters a few partitions hold all true neighbours, so IVF probing
is not what limits recall there and quantisation is; on real embeddings the
opposite holds. That is why the first synthetic-only measurement pointed at
the refine step and the real data did not confirm it. The two best index
settings from the real-embedding table, re-measured on synthetic tables with
the machine lightly loaded:

| Data | Rows | Setting | recall@10 [95% CI] | top-1 | latency ms p50 / p95 | exact ms p50 / p95 |
| --- | ---: | --- | ---: | ---: | ---: | ---: |
| clustered | 5,000 | IVF_FLAT nprobes=75% | 1.000 | 1.00 | 3.4 / 8.9 | 3.8 / 9.8 |
| clustered | 20,000 | IVF_FLAT nprobes=75% | 1.000 | 1.00 | 3.9 / 7.8 | 6.1 / 10.7 |
| clustered | 50,000 | IVF_FLAT nprobes=75% | 1.000 | 1.00 | 5.0 / 7.0 | 9.3 / 11.5 |
| clustered | 100,000 | IVF_FLAT nprobes=75% | 1.000 | 1.00 | 6.5 / 7.6 | 15.7 / 21.6 |
| uniform | 5,000 | IVF_FLAT nprobes=75% | 0.917 [0.905, 0.929] | 0.91 | 2.3 / 3.5 | 2.9 / 3.5 |
| uniform | 5,000 | IVF_FLAT nprobes=50% | 0.726 [0.706, 0.746] | 0.79 | 2.2 / 2.6 | 2.9 / 3.5 |
| uniform | 100,000 | IVF_FLAT nprobes=75% | 0.908 [0.896, 0.921] | 0.91 | 13.3 / 25.6 | 15.4 / 18.6 |
| clustered | 100,000 | IVF_HNSW_SQ nprobes=75% ef=100 | 0.968 [0.961, 0.975] | 0.95 | 7.9 / 8.7 | 15.2 / 17.5 |
| uniform | 100,000 | IVF_HNSW_SQ nprobes=75% ef=100 | 0.891 [0.878, 0.903] | 0.87 | 8.9 / 10.8 | 15.5 / 18.8 |

### Choice: exact search at every size

Production builds no ANN index (`AnnSettings::PRODUCTION.threshold = None`).
Every vector search is an exact scan.

**Exact-search latency** (median of one `vector_search`, 384-d, one
Apple-silicon Mac, lightly loaded):

| Rows | Data | p50 ms | Runs |
| ---: | --- | ---: | --- |
| 5,000 | real (Django) | 2.4 | three runs, 2.3–2.5 |
| 20,000 | real (Django) | 5.2 | one lightly loaded run |
| 50,000 | synthetic | 9.5 | two runs, 9.3–9.6 |
| 100,000 | synthetic | 15 | four runs, 14.5–15.7 |

The cost is linear in the number of vectors — about 1.5 ms plus 0.135 ms per
1,000 vectors over these points, so a million symbols would be on the order of
150 ms per query (extrapolated, not measured). Vector data does not change the
cost of a scan, so synthetic rows stand in for real ones here.

**Why no index.** The best index measured, IVF_FLAT probing 75% of √n
partitions (≤ 256), scored recall@10 0.987–0.988 on real embeddings at 5,000
and 20,000 rows and cut a query at 100,000 synthetic rows from 15.7 to 6.5 ms.
In exchange it stores a second copy of every vector (about 1.5 KB per symbol),
runs a k-means build on every full analysis, loses about one true neighbour in
a hundred, and was never measured on real embeddings at the sizes where it
would apply. With partitions capped at 256 and 75% probed, its speed-up cannot
grow much beyond that either (the uniform table at 100,000 rows: 13.3 against
15.4 ms). IVF_HNSW_SQ with the same probes scored 0.97, and IVF-PQ never
reached 0.95 on real embeddings in any tested combination of refine factor,
probes and sub-vectors. Exact search is simpler and always right at the
latencies above.

**When to revisit.** If repositories of several hundred thousand symbols
become common, or exact search shows up as a measured bottleneck: build the
index for those sizes only (the machinery stays — set
`AnnSettings::threshold`; `index`/`query` in `PRODUCTION` hold the best
measured setting), measure its recall on real embeddings at that size with
`ann-recall --sweep --repo`, and check the trade-off against the table above.

**Existing indexes.** Indexes built by earlier releases do not change results
any more: `vector_search` bypasses any index when no threshold is set. The
next embedding write — `myc analyze`, or an incremental re-index — drops them
to reclaim the disk space. No fingerprint changes; nothing is re-embedded.

**CI check.** `production_search_is_exact_even_over_a_stale_index` runs on
every `cargo test`. For a clustered and a uniform synthetic table (2,000 rows,
100 queries, seed 92) it leaves a pre-#117 IVF-PQ index on the table, as an
upgrade does, then searches through production settings. Recall@10 against
brute force must be `CI_RECALL_FLOOR` = 1.0 (exact, tie-tolerant). The stale
index itself must score below 0.9 when searched with the old settings, so
the check can tell a bypass from an index search. `the_harness_checks_itself_on_a_small_table`
checks the harness itself.

## Known limitations

- **Fixture-scale corpus.** 96 symbols in five small projects. Larger real
  repositories behave differently — BM25 precision usually degrades as the
  corpus grows. Vector search stays exact at every size (see the ANN
  section), so only its latency grows. These numbers are a regression guard and a
  first comparison of modes, not a promise about real repositories.
- **No development split in the golden set.** Every golden query is in the
  one evaluation set; nothing is tuned on it. Tuning happens on the dev split
  of the real-repository set (#95), whose own limits are listed in its section.
- **Single labeller.** Labels reflect one reviewer's judgement, recorded in each
  query's `rationale`. There is no inter-annotator agreement measure.
- **English-only queries**, and five languages of the twenty the parser supports.
- **Concept queries are judgement calls.** Where a concept has no clean boundary
  ("persistence layer"), the labels take the narrowest defensible reading.
- **Model-mode numbers are per platform.** The baseline is recorded on one
  platform; CI runs on another. Differences within float noise can move a rank;
  the significance rule absorbs that, but the absolute numbers in a CI summary
  can differ slightly from the table above.
- **Intervals cover query sampling only.** The bootstrap asks whether a
  difference would survive other queries *like these*. It cannot speak for
  query types, languages or corpus sizes the set does not contain.
