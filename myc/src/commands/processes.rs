//! `myc processes`.

use crate::refresh::refreshed_or_warned;
use crate::repo::{graph_service, resolve_repo};
use anyhow::Result;
use myceliums_core::ProcessFilter;

pub(crate) async fn cmd_processes(
    repo: &str,
    entry: Option<String>,
    filter: Option<String>,
    limit: Option<usize>,
    min_steps: Option<u32>,
) -> Result<()> {
    let repo_info = refreshed_or_warned(resolve_repo(repo)?.1).await?;
    let service = graph_service();
    let graph = service.graph(&repo_info.id).await?;

    let processes = graph.processes().await?;

    if processes.is_empty() {
        println!("No processes detected. Try re-analyzing with: myc analyze <path>");
        return Ok(());
    }

    // Check if any filters are applied
    let has_filters = entry.is_some() || filter.is_some() || limit.is_some() || min_steps.is_some();

    // Apply filters
    let filter_obj = ProcessFilter {
        entry,
        filter,
        limit,
        min_steps,
    };
    let filtered = filter_obj.apply(&processes);

    if filtered.is_empty() {
        println!("No processes match filter criteria.");
        return Ok(());
    }

    println!("Processes in {}:", repo_info.name);
    if has_filters {
        println!("(filtered)");
    }
    println!();

    for (i, proc) in filtered.iter().enumerate() {
        println!(
            "  {}. {} ({} steps, entry: {})",
            i + 1,
            proc.name,
            proc.step_count,
            proc.entry_point
        );
        println!("     Flow: {}", proc.description);
        println!();
    }

    Ok(())
}
