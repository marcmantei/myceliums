//! Does the prompt hook add source to the right prompts? (#218)
//!
//! ```text
//! crates/myceliums-benchmarks/real-repos/fetch.sh     # once: check out the pinned repos
//! cargo run -p myceliums-benchmarks --release --bin prompt-eval
//! cargo run -p myceliums-benchmarks --release --bin prompt-eval -- --misses
//! ```
//!
//! `real-repos/prompts.json` holds prompts as developers type them to a
//! coding agent, each with the repository it was typed in and whether it asks
//! about that repository's code. For each this asks
//! [`Prompt`] and [`Explorer::fit`] what the hook asks, and counts the prompts
//! that get source: rightly (precision), and of those that should (recall).
//!
//! The thresholds were chosen on the **dev** split, which is what runs by
//! default; `--split held-out` confirms a finished change once.

use anyhow::{bail, Context, Result};
use myceliums_benchmarks::eval::prompts::{prompts, LabelledPrompt};
use myceliums_benchmarks::eval::real_repos::{repos_dir, verify_checkout, RealRepoSet, Split};
use myceliums_benchmarks::graph_eval::extract::extract;
use myceliums_core::explore::{Explorer, Prompt};

/// What the hook did with a prompt.
struct Outcome<'a> {
    prompt: &'a LabelledPrompt,
    gets_source: bool,
    /// How well the index fits, for the listing.
    fit: String,
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut split = Some(Split::Dev);
    let mut misses = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--misses" => misses = true,
            "--split" => {
                split = match args.next().context("--split needs a value")?.as_str() {
                    "dev" => Some(Split::Dev),
                    "held-out" => Some(Split::HeldOut),
                    "all" => None,
                    other => bail!("--split takes dev, held-out or all, not {other}"),
                }
            }
            other => bail!("unknown option {other}"),
        }
    }

    let set = RealRepoSet::load()?;
    let checkouts = repos_dir()?;
    let prompts = prompts()?;
    let mut outcomes = Vec::new();
    for pin in &set.repos {
        let root = verify_checkout(&checkouts, pin)?;
        let extraction = extract(&root).await?;
        let explorer = Explorer::new(&extraction.symbols, &extraction.calls);
        let asked = prompts
            .iter()
            .filter(|p| p.repo == pin.name && split.is_none_or(|split| p.split == split));
        for prompt in asked {
            let fit = Prompt::new(&prompt.prompt).map(|p| (explorer.fit(p.question()), p));
            outcomes.push(Outcome {
                prompt,
                gets_source: fit.as_ref().is_some_and(|(fit, p)| p.is_about(*fit)),
                fit: fit.map_or("no question".to_string(), |(fit, _)| {
                    format!("{:.2}, {} words", fit.share, fit.words)
                }),
            });
        }
    }

    println!("| prompts | asked | got source | precision | recall |");
    println!("|---|---:|---:|---:|---:|");
    for split in [Split::Dev, Split::HeldOut] {
        for lang in [Some("en"), Some("de"), None] {
            let of: Vec<&Outcome> = outcomes
                .iter()
                .filter(|o| o.prompt.split == split && lang.is_none_or(|l| l == o.prompt.lang))
                .collect();
            if of.is_empty() {
                continue;
            }
            let count = |keep: fn(&Outcome) -> bool| of.iter().filter(|o| keep(o)).count();
            let got = count(|o| o.gets_source);
            let right = count(|o| o.gets_source && o.prompt.about_code);
            println!(
                "| {}, {} | {} | {got} | {:.3} | {:.3} |",
                split.label(),
                lang.unwrap_or("all"),
                of.len(),
                right as f64 / got.max(1) as f64,
                right as f64 / count(|o| o.prompt.about_code).max(1) as f64,
            );
        }
    }
    if misses {
        for (heading, about_code) in [("Source for nothing", false), ("Missed", true)] {
            println!("\n{heading}:");
            for o in &outcomes {
                if o.prompt.about_code == about_code && o.gets_source != about_code {
                    println!("  {}: {} [{}]", o.prompt.repo, o.prompt.prompt, o.fit);
                }
            }
        }
    }
    Ok(())
}
