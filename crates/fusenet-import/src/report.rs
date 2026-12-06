//! The words of an import: what went in, and what stayed and why. No secret is ever in them.

use std::fmt::Write;

use crate::plan::{Line, Verdict};

/// The report of a plan, or of what was written. `dry_run` says what would happen, not what did.
pub fn render(lines: &[Line], dry_run: bool) -> String {
    let mut out = String::new();
    let imported: Vec<&Line> = lines
        .iter()
        .filter(|line| line.verdict.is_imported())
        .collect();
    let skipped: Vec<&Line> = lines
        .iter()
        .filter(|line| !line.verdict.is_imported())
        .collect();
    let heading = if dry_run { "Would import" } else { "Imported" };
    let _ = writeln!(out, "{heading} {}:", imported.len());
    for line in &imported {
        write_line(&mut out, line);
    }
    let _ = writeln!(out, "Not imported {}:", skipped.len());
    for line in &skipped {
        write_line(&mut out, line);
    }
    if skipped
        .iter()
        .any(|line| line.verdict == Verdict::Skipped && line.detail.contains("--replace"))
    {
        let _ = writeln!(
            out,
            "The config already has some of these with other values. Run with --replace to use the imported values."
        );
    }
    if dry_run {
        let _ = writeln!(out, "Dry run: nothing was written.");
    }
    out
}

fn write_line(out: &mut String, line: &Line) {
    let label = line.kind.label();
    if line.detail.is_empty() {
        let _ = writeln!(out, "  {label:<9} {}", line.name);
    } else {
        let _ = writeln!(out, "  {label:<9} {}: {}", line.name, line.detail);
    }
}
