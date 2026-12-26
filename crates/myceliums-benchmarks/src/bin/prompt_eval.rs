//! Does the prompt hook add source to the right prompts? (#218)
//!
//! ```text
//! crates/myceliums-benchmarks/real-repos/fetch.sh     # once: check out the pinned repos
//! cargo run -p myceliums-benchmarks --release --bin prompt-eval
//! cargo run -p myceliums-benchmarks --release --bin prompt-eval -- --misses --repo ~/src/large-project
//! ```
//!
//! `real-repos/prompts.json` holds prompts as developers type them to a
//! coding agent, each with the repository it was typed in and whether it asks
//! about that repository's code. For each this asks
//! [`Prompt`] and [`Explorer::fit`] what the hook asks, and counts
//!
//! 1. in the index of its own repository, the prompts that get source: rightly
//!    (precision), and of those that should (recall);
//! 2. in every index, those that get source although they are about no code.
//!    The larger an index, the more it says by chance, so this also asks the
//!    index of this repository and of every `--repo <checkout>`.
//!
//! The thresholds were chosen on the **dev** split, which is what runs by
//! default; `--split held-out` confirms a finished change once.

use anyhow::{bail, Context, Result};
use myceliums_benchmarks::eval::prompts::{prompts, LabelledPrompt};
use myceliums_benchmarks::eval::real_repos::{repos_dir, verify_checkout, RealRepoSet, Split};
use myceliums_benchmarks::graph_eval::extract::extract;
use myceliums_core::explore::{Explorer, Prompt};
use myceliums_core::navigation::is_navigable;
use std::path::{Path, PathBuf};

/// What the hook does with a prompt in one index.
struct Outcome<'a> {
    prompt: &'a LabelledPrompt,
    index: String,
    gets_source: bool,
    /// How well the index fits, for the listing.
    fit: String,
}

impl<'a> Outcome<'a> {
    fn of(prompt: &'a LabelledPrompt, index: &str, explorer: &Explorer) -> Self {
        let fit = Prompt::new(&prompt.prompt).map(|p| (explorer.fit(p.question()), p));
        Self {
            prompt,
            index: index.to_string(),
            gets_source: fit.as_ref().is_some_and(|(fit, p)| p.is_about(*fit)),
            fit: fit.map_or("no question".to_string(), |(fit, _)| {
                format!(
                    "{}{:.2} by {} words, evidence {:.1}, {:.2} in one file",
                    if fit.named { "named, " } else { "" },
                    fit.share,
                    fit.words,
                    fit.evidence,
                    fit.in_one_file
                )
            }),
        }
    }
}

struct Options {
    split: Option<Split>,
    misses: bool,
    /// Checkouts besides the pinned ones and this one.
    others: Vec<PathBuf>,
}

impl Options {
    fn from_args(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let mut options = Self {
            split: Some(Split::Dev),
            misses: false,
            others: Vec::new(),
        };
        while let Some(arg) = args.next() {
            let mut value = || args.next().with_context(|| format!("{arg} needs a value"));
            match arg.as_str() {
                "--misses" => options.misses = true,
                "--split" => {
                    options.split = match value()?.as_str() {
                        "dev" => Some(Split::Dev),
                        "held-out" => Some(Split::HeldOut),
                        "all" => None,
                        other => bail!("--split takes dev, held-out or all, not {other}"),
                    }
                }
                "--repo" => options.others.push(PathBuf::from(value()?).canonicalize()?),
                other => bail!("unknown option {other}"),
            }
        }
        Ok(options)
    }

    /// Name and checkout of every repository to index.
    fn indexes(&self) -> Result<Vec<(String, PathBuf)>> {
        let checkouts = repos_dir()?;
        let mut indexes = Vec::new();
        for pin in &RealRepoSet::load()?.repos {
            indexes.push((pin.name.clone(), verify_checkout(&checkouts, pin)?));
        }
        let own = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        indexes.push(("this repository".to_string(), own.canonicalize()?));
        for checkout in &self.others {
            let name = checkout.file_name().unwrap_or_default();
            indexes.push((name.to_string_lossy().to_string(), checkout.clone()));
        }
        Ok(indexes)
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let options = Options::from_args(std::env::args().skip(1))?;
    let mut prompts = prompts()?;
    prompts.retain(|p| options.split.is_none_or(|split| p.split == split));

    let mut at_home = Vec::new();
    let mut about_nothing = Vec::new();
    let mut sizes = Vec::new();
    for (name, root) in options.indexes()? {
        let extraction = extract(&root).await?;
        let symbols = extraction.symbols;
        let edges = [extraction.calls, extraction.leads].concat();
        let explorer = Explorer::new(&symbols, &edges);
        for prompt in &prompts {
            if prompt.repo != name && prompt.about_code {
                continue;
            }
            let outcome = Outcome::of(prompt, &name, &explorer);
            if !prompt.about_code {
                about_nothing.push(Outcome::of(prompt, &name, &explorer));
            }
            if prompt.repo == name {
                at_home.push(outcome);
            }
        }
        let functions_and_types = symbols.iter().filter(|s| is_navigable(&s.kind));
        sizes.push((name, functions_and_types.count()));
    }

    print_at_home(&at_home);
    print_about_nothing(&about_nothing, &sizes);
    if options.misses {
        let wrong = about_nothing.iter().filter(|o| o.gets_source);
        print_listing("Source for nothing", wrong);
        let missed = at_home
            .iter()
            .filter(|o| o.prompt.about_code && !o.gets_source);
        print_listing("Missed", missed);
    }
    Ok(())
}

/// Whether it says more than one or two sentences.
fn is_long(prompt: &LabelledPrompt) -> bool {
    prompt.prompt.chars().count() > 100
}

/// A row of the table: its name and which prompts it counts.
type Group = (&'static str, fn(&LabelledPrompt) -> bool);

/// The prompts in the index of the repository they were typed in.
fn print_at_home(outcomes: &[Outcome]) {
    println!("| prompts, in their own repository | asked | got source | precision | recall |");
    println!("|---|---:|---:|---:|---:|");
    let groups: [Group; 5] = [
        ("English", |p| p.lang == "en"),
        ("German", |p| p.lang == "de"),
        ("up to 100 characters", |p| !is_long(p)),
        ("longer", is_long),
        ("all", |_| true),
    ];
    for split in [Split::Dev, Split::HeldOut] {
        for (group, belongs) in groups {
            let of: Vec<&Outcome> = outcomes
                .iter()
                .filter(|o| o.prompt.split == split && belongs(o.prompt))
                .collect();
            if of.is_empty() {
                continue;
            }
            let count = |keep: fn(&Outcome) -> bool| of.iter().filter(|o| keep(o)).count();
            let got = count(|o| o.gets_source);
            let right = count(|o| o.gets_source && o.prompt.about_code);
            println!(
                "| {}, {group} | {} | {got} | {:.3} | {:.3} |",
                split.label(),
                of.len(),
                right as f64 / got.max(1) as f64,
                right as f64 / count(|o| o.prompt.about_code).max(1) as f64,
            );
        }
    }
}

/// The prompts about no code, in every index.
fn print_about_nothing(outcomes: &[Outcome], sizes: &[(String, usize)]) {
    println!(
        "\n| prompts about no code, in the index of | functions and types | asked | got source |"
    );
    println!("|---|---:|---:|---:|");
    for (index, size) in sizes {
        let asked = outcomes.iter().filter(|o| o.index == *index);
        let got = asked.clone().filter(|o| o.gets_source).count();
        println!("| {index} | {size} | {} | {got} |", asked.count());
    }
}

fn print_listing<'a>(heading: &str, outcomes: impl Iterator<Item = &'a Outcome<'a>>) {
    println!("\n{heading}:");
    for o in outcomes {
        println!("  {}: {} [{}]", o.index, o.prompt.prompt, o.fit);
    }
}
