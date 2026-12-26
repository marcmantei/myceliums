//! `myc scope`.

use anyhow::{ensure, Context, Result};
use myceliums_core::config::{add_excludes, CONFIG_FILENAME};
use myceliums_core::scope_preview::{Exclusion, ExclusionReason, FileRole, ScopePreview};
use std::path::Path;

/// The columns of the table, in this order.
const ROLES: [(FileRole, &str); 5] = [
    (FileRole::Code, "code"),
    (FileRole::Test, "tests"),
    (FileRole::Fixture, "fixtures"),
    (FileRole::Generated, "generated"),
    (FileRole::ThirdParty, "third-party"),
];

pub(crate) fn cmd_scope(path: &Path, write: bool, json: bool) -> Result<()> {
    let root = path
        .canonicalize()
        .with_context(|| format!("Path not found: {}", path.display()))?;
    ensure!(root.is_dir(), "{} is not a directory", root.display());

    let preview = ScopePreview::of(&root)?;
    let patterns: Vec<String> = preview.exclusions.iter().map(Exclusion::pattern).collect();
    let written = if write {
        add_excludes(&root, &patterns)?
    } else {
        Vec::new()
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&as_json(&root, &preview, &written))?
        );
        return Ok(());
    }
    print_files(&root, &preview);
    print_exclusions(&preview);
    if write {
        print_written(&preview, &written);
    } else if !preview.exclusions.is_empty() {
        println!();
        println!("`myc scope --write` adds them to `[analysis] exclude` in {CONFIG_FILENAME}.");
    }
    Ok(())
}

fn as_json(root: &Path, preview: &ScopePreview, written: &[String]) -> serde_json::Value {
    let left_out: std::collections::BTreeMap<String, usize> = preview
        .left_out
        .iter()
        .map(|(reason, files)| (reason.to_string(), *files))
        .collect();
    serde_json::json!({
        "path": root.display().to_string(),
        "file_count": preview.files.len(),
        "languages": preview.languages(),
        "left_out": left_out,
        "exclusions": preview.exclusions.iter().map(|exclusion| serde_json::json!({
            "directory": exclusion.directory,
            "pattern": exclusion.pattern(),
            "reason": exclusion.reason,
            "files": exclusion.files,
        })).collect::<Vec<_>>(),
        "written": written,
        "files": preview.files,
    })
}

fn print_files(root: &Path, preview: &ScopePreview) {
    println!(
        "An analysis of {} would index {}{}",
        root.display(),
        files(preview.files.len()),
        if preview.files.is_empty() { "." } else { ":" }
    );
    if preview.files.is_empty() {
        return;
    }
    let row = |name: &str, total: String, cells: Vec<String>| {
        let cells: String = ROLES
            .iter()
            .zip(cells)
            .map(|((_, title), cell)| format!("  {cell:>width$}", width = title.len().max(6)))
            .collect();
        println!("  {name:<14} {total:>7}{cells}");
    };
    println!();
    row(
        "language",
        "files".to_string(),
        ROLES.iter().map(|(_, title)| title.to_string()).collect(),
    );
    let languages = preview.languages();
    for language in &languages {
        row(
            &language.language,
            language.files.to_string(),
            ROLES
                .iter()
                .map(|(role, _)| count(language.roles.get(role).copied().unwrap_or(0)))
                .collect(),
        );
    }
    if languages.len() > 1 {
        let of_role = |role| {
            preview
                .files
                .iter()
                .filter(|file| file.role == role)
                .count()
        };
        row(
            "all",
            preview.files.len().to_string(),
            ROLES
                .iter()
                .map(|(role, _)| count(of_role(*role)))
                .collect(),
        );
    }
    if !preview.left_out.is_empty() {
        let mut left_out: Vec<_> = preview.left_out.iter().collect();
        left_out.sort_by_key(|(reason, files)| (std::cmp::Reverse(**files), reason.to_string()));
        let left_out: Vec<String> = left_out
            .into_iter()
            .map(|(reason, files)| format!("{files} {reason}"))
            .collect();
        println!();
        println!("Not indexed: {}.", left_out.join(", "));
    }
}

fn print_exclusions(preview: &ScopePreview) {
    println!();
    if preview.exclusions.is_empty() {
        println!("No directory stands out that is better left out.");
        return;
    }
    let excluded: usize = preview.exclusions.iter().map(|e| e.files).sum();
    println!(
        "Better left out ({}, {:.0} %):",
        files(excluded),
        100.0 * excluded as f64 / preview.files.len().max(1) as f64
    );
    println!();
    for exclusion in &preview.exclusions {
        println!(
            "  {:>7}  {}/  ({})",
            exclusion.files,
            exclusion.directory,
            match exclusion.reason {
                ExclusionReason::GitIgnored => "ignored by git",
                ExclusionReason::ThirdParty => "third-party code",
                ExclusionReason::Fixtures => "test data",
            }
        );
    }
}

fn print_written(preview: &ScopePreview, written: &[String]) {
    println!();
    if written.is_empty() {
        println!("Nothing to add to {CONFIG_FILENAME}.");
        return;
    }
    let excluded: usize = preview.exclusions.iter().map(|e| e.files).sum();
    println!(
        "Added {} to `[analysis] exclude` in {CONFIG_FILENAME}. The next analysis indexes {}.",
        match written.len() {
            1 => "1 pattern".to_string(),
            many => format!("{many} patterns"),
        },
        files(preview.files.len() - excluded)
    );
}

fn files(count: usize) -> String {
    match count {
        0 => "no files".to_string(),
        1 => "1 file".to_string(),
        _ => format!("{count} files"),
    }
}

/// A cell of the table: nothing is easier to overlook than a zero.
fn count(files: usize) -> String {
    match files {
        0 => "-".to_string(),
        _ => files.to_string(),
    }
}
