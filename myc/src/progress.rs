//! Progress reporting for `myc analyze` on stderr.

use myceliums_core::progress::EmbeddingProgress;
use std::time::{Duration, Instant};

/// Progress bar reporter using `indicatif`. Draws on stderr so stdout
/// stays clean for JSON hook output.
pub(crate) struct IndicatifReporter {
    bar: std::sync::Mutex<Option<indicatif::ProgressBar>>,
}

impl IndicatifReporter {
    pub(crate) fn new() -> Self {
        Self {
            bar: std::sync::Mutex::new(None),
        }
    }

    fn set_bar(&self, bar: indicatif::ProgressBar) {
        let mut guard = self.bar.lock().unwrap();
        if let Some(old) = guard.take() {
            old.finish_and_clear();
        }
        *guard = Some(bar);
    }

    fn finish(&self) {
        let mut guard = self.bar.lock().unwrap();
        if let Some(bar) = guard.take() {
            bar.finish_and_clear();
        }
    }
}

/// No bar stays on the screen when the run ends early.
impl Drop for IndicatifReporter {
    fn drop(&mut self) {
        self.finish();
    }
}

impl myceliums_core::progress::ProgressReporter for IndicatifReporter {
    fn report(&self, phase: myceliums_core::progress::AnalysisPhase) {
        use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};
        use myceliums_core::progress::AnalysisPhase;

        match phase {
            AnalysisPhase::Discovering => {
                let bar = ProgressBar::new_spinner()
                    .with_style(
                        ProgressStyle::with_template("{spinner:.green} {msg}")
                            .unwrap()
                            .tick_chars("\u{25d0}\u{25d3}\u{25d1}\u{25d2}\u{2714}"),
                    )
                    .with_message("Discovering files...");
                bar.set_draw_target(ProgressDrawTarget::stderr());
                bar.enable_steady_tick(std::time::Duration::from_millis(120));
                self.set_bar(bar);
            }
            AnalysisPhase::Parsing { current, total } => {
                let mut guard = self.bar.lock().unwrap();
                if let Some(ref bar) = *guard {
                    if bar.length() == Some(total as u64) {
                        // Update existing bar
                        bar.set_position(current as u64);
                        return;
                    }
                }
                // Create new bar for parsing phase
                if let Some(old) = guard.take() {
                    old.finish_and_clear();
                }
                let bar = ProgressBar::new(total as u64)
                    .with_style(
                        ProgressStyle::with_template(
                            "{spinner:.green} [{bar:40.cyan/blue}] {pos}/{len} files ({eta}) {msg}",
                        )
                        .unwrap()
                        .progress_chars("=>-")
                        .tick_chars("\u{25d0}\u{25d3}\u{25d1}\u{25d2}\u{2714}"),
                    )
                    .with_message("Parsing...");
                bar.set_draw_target(ProgressDrawTarget::stderr());
                bar.enable_steady_tick(std::time::Duration::from_millis(120));
                bar.set_position(current as u64);
                *guard = Some(bar);
            }
            AnalysisPhase::BuildingRelationships => {
                let bar = ProgressBar::new_spinner()
                    .with_style(
                        ProgressStyle::with_template("{spinner:.green} {msg}")
                            .unwrap()
                            .tick_chars("\u{25d0}\u{25d3}\u{25d1}\u{25d2}\u{2714}"),
                    )
                    .with_message("Building relationships...");
                bar.set_draw_target(ProgressDrawTarget::stderr());
                bar.enable_steady_tick(std::time::Duration::from_millis(120));
                self.set_bar(bar);
            }
            AnalysisPhase::DetectingCommunities => {
                let bar = ProgressBar::new_spinner()
                    .with_style(
                        ProgressStyle::with_template("{spinner:.green} {msg}")
                            .unwrap()
                            .tick_chars("\u{25d0}\u{25d3}\u{25d1}\u{25d2}\u{2714}"),
                    )
                    .with_message("Detecting communities...");
                bar.set_draw_target(ProgressDrawTarget::stderr());
                bar.enable_steady_tick(std::time::Duration::from_millis(120));
                self.set_bar(bar);
            }
            AnalysisPhase::TracingProcesses => {
                let bar = ProgressBar::new_spinner()
                    .with_style(
                        ProgressStyle::with_template("{spinner:.green} {msg}")
                            .unwrap()
                            .tick_chars("\u{25d0}\u{25d3}\u{25d1}\u{25d2}\u{2714}"),
                    )
                    .with_message("Tracing processes...");
                bar.set_draw_target(ProgressDrawTarget::stderr());
                bar.enable_steady_tick(std::time::Duration::from_millis(120));
                self.set_bar(bar);
            }
            AnalysisPhase::ReplacingIndex => self.finish(),
            AnalysisPhase::GeneratingEmbeddings(embedded) => {
                let (done, total) = (embedded.done as u64, embedded.total as u64);
                let mut guard = self.bar.lock().unwrap();
                if let Some(ref bar) = *guard {
                    if bar.length() == Some(total) {
                        bar.set_position(done);
                        bar.set_message(bar_message(embedded));
                        return;
                    }
                }
                if let Some(old) = guard.take() {
                    old.finish_and_clear();
                }
                let bar = ProgressBar::new(total)
                    .with_style(
                        ProgressStyle::with_template(
                            "{spinner:.green} [{bar:40.cyan/blue}] {pos}/{len} embeddings, {msg}",
                        )
                        .unwrap()
                        .progress_chars("=>-")
                        .tick_chars("\u{25d0}\u{25d3}\u{25d1}\u{25d2}\u{2714}"),
                    )
                    .with_message(bar_message(embedded));
                bar.set_draw_target(ProgressDrawTarget::stderr());
                bar.enable_steady_tick(std::time::Duration::from_millis(120));
                bar.set_position(done);
                *guard = Some(bar);
            }
            AnalysisPhase::Complete { symbols, files } => {
                self.finish();
                eprintln!(
                    "\u{2714} Analysis complete: {} symbols, {} files",
                    symbols, files
                );
            }
        }
    }
}

/// What the bar of the embedding says next to the count.
fn bar_message(embedded: EmbeddingProgress) -> String {
    match embedded.time_left {
        Some(left) => time_left(left),
        None if embedded.done < embedded.total => "a first index takes the longest".to_string(),
        None => "adding them to the index".to_string(),
    }
}

/// Time between two lines of a [`PlainReporter`] about the embedding.
const PLAIN_INTERVAL: Duration = Duration::from_secs(60);

/// For a log or a pipe: names the phases that come after the graph, so that a
/// run that takes long there shows it (#172), and how far the embedding is.
#[derive(Default)]
pub(crate) struct PlainReporter {
    /// When the embedding was last heard of.
    embedding: std::sync::Mutex<Option<Instant>>,
}

impl myceliums_core::progress::ProgressReporter for PlainReporter {
    fn report(&self, phase: myceliums_core::progress::AnalysisPhase) {
        use myceliums_core::progress::AnalysisPhase;
        match phase {
            AnalysisPhase::DetectingCommunities => eprintln!("Detecting communities..."),
            AnalysisPhase::TracingProcesses => eprintln!("Tracing processes..."),
            AnalysisPhase::GeneratingEmbeddings(embedded) => {
                let now = Instant::now();
                let mut embedding = self.embedding.lock().unwrap();
                let last = embedding.get_or_insert(now);
                if now - *last >= PLAIN_INTERVAL && embedded.done < embedded.total {
                    *last = now;
                    eprintln!("{}", embedding_line(embedded));
                }
            }
            _ => {}
        }
    }
}

/// `Embedded 1200 of 5600 symbols, about 12 min left`.
fn embedding_line(embedded: EmbeddingProgress) -> String {
    let mut line = format!("Embedded {} of {} symbols", embedded.done, embedded.total);
    if let Some(left) = embedded.time_left {
        line += &format!(", {}", time_left(left));
    }
    line
}

/// `about 12 min left`, begun minutes counted.
fn time_left(left: Duration) -> String {
    format!("about {:.0} min left", (left.as_secs_f64() / 60.0).ceil())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_says_how_far_the_embedding_is() {
        let mut embedded = EmbeddingProgress {
            done: 0,
            total: 5000,
            time_left: None,
        };
        assert_eq!(embedding_line(embedded), "Embedded 0 of 5000 symbols");
        embedded.done = 1000;
        embedded.time_left = Some(Duration::from_secs(11 * 60 + 5));
        assert_eq!(
            embedding_line(embedded),
            "Embedded 1000 of 5000 symbols, about 12 min left"
        );
    }
}
