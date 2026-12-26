//! Does one `explore` answer hold the source a question needs? (#217)
//!
//! ```text
//! crates/myceliums-benchmarks/real-repos/fetch.sh     # once: check out the pinned repos
//! cargo run -p myceliums-benchmarks --release --bin explore-eval
//! cargo run -p myceliums-benchmarks --release --bin explore-eval -- --show flask-conceptual-...
//! ```
//!
//! For every query of `real-repos/queries.json` it asks
//! [`myceliums_core::explore`] and checks which of the labelled symbols the
//! answer quotes, and how many of their lines. The `search_code` row is what
//! a search hands out instead: the locations of its first ten hits, without
//! source. Both work on keywords; `--embeddings` adds the rows of an index
//! with embeddings, where `search_code` is a hybrid search (it embeds every
//! repository, which takes minutes, and downloads the model only with
//! `--allow-model-download`).
//!
//! The constants of the explorer are tuned on the **dev** split, which is
//! what runs by default. `--split held-out` confirms a finished change once.

use anyhow::{bail, Context, Result};
use myceliums_benchmarks::eval::corpus::Corpus;
use myceliums_benchmarks::eval::evaluator::SearchMode;
use myceliums_benchmarks::eval::models::{
    ModelIndex, ModelPolicy, ModelSetup, ALLOW_DOWNLOAD_FLAG,
};
use myceliums_benchmarks::eval::real_repos::{
    repos_dir, verify_checkout, Label, RealQuery, RealRepoSet, Split,
};
use myceliums_benchmarks::graph_eval::extract::extract;
use myceliums_core::demotion::TestPolicy;
use myceliums_core::explore::{Exploration, ExploreOptions, Explorer, SourceState, WorkingTree};
use myceliums_core::{semantic_search, HybridParams, KeywordRanking, DEFAULT_VECTOR_CANDIDATES};
use myceliums_storage::CodeSymbol;
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

/// Answer sizes to compare unless `--max-chars` names them.
const DEFAULT_SIZES: [usize; 4] = [8_000, 12_000, 16_000, 24_000];
/// Hits of a search an agent looks at.
const SEARCH_HITS: usize = 10;
/// A definition counts as quoted when this share of its lines is.
const QUOTED_SHARE: f64 = 0.8;

struct Options {
    split: Option<Split>,
    repo: Option<String>,
    sizes: Vec<usize>,
    show: Option<String>,
    misses: bool,
    embeddings: bool,
    allow_download: bool,
}

impl Options {
    fn from_args(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let mut options = Self {
            split: Some(Split::Dev),
            repo: None,
            sizes: DEFAULT_SIZES.to_vec(),
            show: None,
            misses: false,
            embeddings: false,
            allow_download: false,
        };
        while let Some(arg) = args.next() {
            let mut value = || args.next().with_context(|| format!("{arg} needs a value"));
            match arg.as_str() {
                "--split" => {
                    options.split = match value()?.as_str() {
                        "dev" => Some(Split::Dev),
                        "held-out" => Some(Split::HeldOut),
                        "all" => None,
                        other => bail!("--split takes dev, held-out or all, not {other}"),
                    }
                }
                "--repo" => options.repo = Some(value()?),
                "--max-chars" => {
                    options.sizes = value()?
                        .split(',')
                        .map(|size| size.parse().context("--max-chars takes numbers"))
                        .collect::<Result<_>>()?;
                }
                "--show" => options.show = Some(value()?),
                "--misses" => options.misses = true,
                "--embeddings" => options.embeddings = true,
                ALLOW_DOWNLOAD_FLAG => options.allow_download = true,
                other => bail!("unknown option {other}"),
            }
        }
        Ok(options)
    }
}

/// What one way of asking gave, over all queries.
#[derive(Default)]
struct Tally {
    queries: usize,
    /// Queries with at least one labelled symbol in the answer.
    any: usize,
    /// Queries with every labelled symbol in the answer.
    all: usize,
    /// Sum over the queries of the share of labelled symbols in the answer.
    recall: f64,
    /// Sum over the queries of the share of the labelled symbols' lines.
    lines: f64,
    chars: Vec<usize>,
    time: Duration,
}

impl Tally {
    fn add(&mut self, found: usize, labels: usize, lines: f64, chars: usize, time: Duration) {
        self.queries += 1;
        self.lines += lines;
        self.any += usize::from(found > 0);
        self.all += usize::from(found == labels);
        self.recall += found as f64 / labels as f64;
        self.chars.push(chars);
        self.time += time;
    }

    /// The answer of a search: where its `hits` are, without source.
    fn add_locations(&mut self, hits: &[&CodeSymbol], query: &RealQuery, time: Duration) {
        let located = query
            .relevant
            .iter()
            .filter(|label| hits.iter().any(|hit| is_labelled(hit, label)))
            .count();
        let chars = hits
            .iter()
            .map(|hit| hit.qualified_name.len() + hit.file_path.len() + 20)
            .sum();
        self.add(located, query.relevant.len(), 0.0, chars, time);
    }

    fn row(&mut self, name: &str) -> String {
        self.chars.sort_unstable();
        let n = self.queries.max(1) as f64;
        format!(
            "| {name} | {:.3} | {:.3} | {:.3} | {:.3} | {} | {} | {:.1} |",
            self.any as f64 / n,
            self.recall / n,
            self.all as f64 / n,
            self.lines / n,
            self.chars.iter().sum::<usize>() / self.queries.max(1),
            self.chars.last().copied().unwrap_or(0),
            self.time.as_secs_f64() * 1000.0 / n,
        )
    }
}

/// The answers to the queries of one split.
struct Table {
    split: Split,
    /// By whether the index has embeddings.
    searches: [Tally; 2],
    /// One per [`Setting`].
    answers: Vec<Tally>,
}

/// One way of asking: the answer size, and whether the index has embeddings.
#[derive(Clone, Copy)]
struct Setting {
    max_chars: usize,
    embeddings: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    let options = Options::from_args(std::env::args().skip(1))?;
    let set = RealRepoSet::load()?;
    let checkouts = repos_dir()?;
    let split_of = set.split();
    let settings: Vec<Setting> = [false, true]
        .into_iter()
        .filter(|&embeddings| !embeddings || options.embeddings)
        .flat_map(|embeddings| {
            let setting = move |&max_chars| Setting {
                max_chars,
                embeddings,
            };
            options.sizes.iter().map(setting)
        })
        .collect();
    let mut tables = [Split::Dev, Split::HeldOut].map(|split| Table {
        split,
        searches: Default::default(),
        answers: settings.iter().map(|_| Tally::default()).collect(),
    });

    for pin in &set.repos {
        if options.repo.as_ref().is_some_and(|repo| *repo != pin.name) {
            continue;
        }
        let queries = match &options.show {
            Some(id) => set.queries.iter().filter(|q| q.id == *id).collect(),
            None => set.queries_in(options.split, Some(&pin.name)),
        };
        let queries: Vec<&RealQuery> = queries.into_iter().filter(|q| q.repo == pin.name).collect();
        if queries.is_empty() {
            continue;
        }
        let root = verify_checkout(&checkouts, pin)?;
        let mut extraction = extract(&root).await?;
        let mut relationships = std::mem::take(&mut extraction.calls);
        relationships.append(&mut extraction.leads);
        relationships.append(&mut extraction.overrides);
        relationships.append(&mut extraction.mentions);
        let symbols = &extraction.symbols;
        let explorer = Explorer::new(symbols, &relationships);
        let files = WorkingTree::new(&root);
        let vectors = if options.embeddings {
            Some(Vectors::build(&root, &pin.name, symbols, options.allow_download).await?)
        } else {
            None
        };

        for query in queries {
            let table = tables
                .iter_mut()
                .find(|table| split_of.get(&query.id) == Some(&table.split))
                .context("every query is in one of the two splits")?;
            let [keyword_search, hybrid_search] = &mut table.searches;
            let start = Instant::now();
            let ranking =
                KeywordRanking::new(symbols, &query.query).reordered(&TestPolicy::default());
            let hits = ranking.matches().iter().take(SEARCH_HITS);
            let hits: Vec<&CodeSymbol> = hits.map(|hit| hit.symbol).collect();
            keyword_search.add_locations(&hits, query, start.elapsed());

            let nearest = match &vectors {
                Some(vectors) => {
                    let start = Instant::now();
                    let hits = vectors.hybrid_search(&query.query).await?;
                    let hits: Vec<&CodeSymbol> = hits.iter().collect();
                    hybrid_search.add_locations(&hits, query, start.elapsed());
                    vectors.nearest(&query.query).await?
                }
                None => Vec::new(),
            };
            for (setting, tally) in settings.iter().zip(&mut table.answers) {
                let size = setting.max_chars;
                let nearest = if setting.embeddings {
                    &nearest[..]
                } else {
                    &[]
                };
                let start = Instant::now();
                let answer = explorer.explore(
                    &query.query,
                    nearest,
                    &files,
                    &ExploreOptions::with_max_chars(size),
                );
                let text = answer.render_text();
                let time = start.elapsed();
                // The symbols were read from these very files a moment ago.
                let changed = answer
                    .files
                    .iter()
                    .find(|file| file.source != SourceState::Current);
                if let Some(file) = changed {
                    bail!("{}: {} is taken for changed", query.id, file.path);
                }
                let shares: Vec<f64> = query
                    .relevant
                    .iter()
                    .map(|label| quoted_share(&answer, label, symbols))
                    .collect();
                let quoted: Vec<bool> = query
                    .relevant
                    .iter()
                    .zip(&shares)
                    .map(|(label, share)| names(&answer, label) || *share >= QUOTED_SHARE)
                    .collect();
                let hits = quoted.iter().filter(|q| **q).count();
                let lines = shares.iter().sum::<f64>() / shares.len() as f64;
                tally.add(hits, quoted.len(), lines, text.chars().count(), time);
                if options.show.is_some() {
                    println!("{text}\n[{} characters]\n", text.chars().count());
                }
                if options.misses && hits < quoted.len() {
                    println!("{size} {} \"{}\"", query.id, query.query);
                    for (label, _) in query.relevant.iter().zip(&quoted).filter(|(_, q)| !**q) {
                        println!("    {}:{}", label.file, label.symbol);
                    }
                }
            }
        }
    }

    for table in &mut tables {
        let queries = table.searches[0].queries;
        if queries == 0 {
            continue;
        }
        println!("\n{}, {queries} queries\n", table.split.label());
        println!(
            "| answer | any label | labels | all labels | their lines | chars, mean | chars, most | ms |"
        );
        println!("|---|---:|---:|---:|---:|---:|---:|---:|");
        let index = |embeddings| if embeddings { ", with embeddings" } else { "" };
        for (search, embeddings) in table.searches.iter_mut().zip([false, true]) {
            if search.queries > 0 {
                let name = format!("search_code, {SEARCH_HITS} locations{}", index(embeddings));
                println!("{}", search.row(&name));
            }
        }
        for (setting, tally) in settings.iter().zip(&mut table.answers) {
            let index = index(setting.embeddings);
            println!(
                "{}",
                tally.row(&format!("explore_code, {}{index}", setting.max_chars))
            );
        }
    }
    Ok(())
}

/// The embeddings of one repository, for the symbols the explorer reads.
struct Vectors<'a> {
    index: ModelIndex,
    /// By file, qualified name and first line: the index is built from a
    /// corpus of its own, whose symbols have other uids.
    symbols: HashMap<(&'a str, &'a str, u32), &'a CodeSymbol>,
}

impl<'a> Vectors<'a> {
    async fn build(
        root: &Path,
        repo: &str,
        symbols: &'a [CodeSymbol],
        allow_download: bool,
    ) -> Result<Self> {
        let setup = ModelSetup::shipped_default()?;
        let corpus = Corpus::load_repository(root, repo)?;
        eprintln!("{repo}: embedding {} symbols", corpus.len());
        let policy = ModelPolicy::from_flag_and_env(allow_download);
        let index = ModelIndex::build(&corpus, &setup, policy).await?;
        let symbols = symbols.iter().map(|s| (place(s), s)).collect();
        Ok(Self { index, symbols })
    }

    /// The first hits of `search_code` in an index with embeddings.
    async fn hybrid_search(&self, query: &str) -> Result<Vec<CodeSymbol>> {
        let params = HybridParams::default();
        self.index
            .rank(SearchMode::Hybrid, query, SEARCH_HITS, &params)
            .await
    }

    /// As the `explore_code` tool asks an index with embeddings.
    async fn nearest(&self, query: &str) -> Result<Vec<(CodeSymbol, f64)>> {
        let vector = self.index.embed_query(query).await?;
        let nearest = semantic_search(
            self.index.store(),
            &vector,
            DEFAULT_VECTOR_CANDIDATES,
            &TestPolicy::include(),
        )
        .await?;
        Ok(nearest
            .into_iter()
            .filter_map(|(hit, similarity)| {
                Some(((*self.symbols.get(&place(&hit))?).clone(), similarity))
            })
            .collect())
    }
}

fn place(symbol: &CodeSymbol) -> (&str, &str, u32) {
    (&symbol.file_path, &symbol.qualified_name, symbol.start_line)
}

fn is_labelled(symbol: &CodeSymbol, label: &Label) -> bool {
    symbol.file_path == label.file && symbol.qualified_name == label.symbol
}

/// Whether the answer lists the definition a label names among the symbols it
/// quotes: a long one may be quoted in part.
fn names(answer: &Exploration, label: &Label) -> bool {
    answer
        .files
        .iter()
        .filter(|file| file.path == label.file)
        .any(|file| {
            file.symbols
                .iter()
                .any(|s| s.qualified_name == label.symbol)
        })
}

/// The share of the lines of the definition a label names that the answer
/// quotes, for whichever symbol.
fn quoted_share(answer: &Exploration, label: &Label, symbols: &[CodeSymbol]) -> f64 {
    let Some(file) = answer.files.iter().find(|file| file.path == label.file) else {
        return 0.0;
    };
    symbols
        .iter()
        .filter(|symbol| is_labelled(symbol, label))
        .map(|symbol| {
            let lines = symbol.start_line..=symbol.end_line;
            let total = lines.clone().count();
            let quoted = lines
                .filter(|line| {
                    file.parts
                        .iter()
                        .any(|part| (part.lines.start..=part.lines.end).contains(line))
                })
                .count();
            quoted as f64 / total as f64
        })
        .fold(0.0, f64::max)
}
