use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::path::Path;

use anyhow::Context;
use fusenet::nzb::{self, FileKind, InvalidSegment, Nzb, Warning};

use crate::text::plural;

/// Reads and parses `path` and returns the report to print.
///
/// A password in the file name or the NZB is counted, never shown, and the file name is shown with
/// that password masked.
pub fn run(path: &Path) -> anyhow::Result<String> {
    let name_password = path
        .file_name()
        .and_then(OsStr::to_str)
        .and_then(|name| nzb::split_filename_password(name).password)
        .filter(|password| !password.is_empty());
    let shown = mask_password(&path.display().to_string(), name_password.as_deref());

    let bytes = fs::read(path).with_context(|| format!("cannot read {shown}"))?;
    let parsed = nzb::parse(&bytes).with_context(|| format!("cannot parse {shown}"))?;
    Ok(render(&parsed, usize::from(name_password.is_some())))
}

fn mask_password(text: &str, password: Option<&str>) -> String {
    match password {
        Some(password) => text.replace(&format!("{{{{{password}}}}}"), "{{...}}"),
        None => text.to_owned(),
    }
}

fn render(nzb: &Nzb, name_passwords: usize) -> String {
    let mut lines = vec![
        format!("title: {}", or_none(nzb.meta.title.as_deref())),
        format!("category: {}", or_none(nzb.meta.category.as_deref())),
        format!("passwords: {}", nzb.meta.passwords.len() + name_passwords),
        format!("tags: {}", list(nzb.meta.tags.iter().map(String::as_str))),
        format!("groups: {}", list(distinct_groups(nzb).into_iter())),
        String::new(),
        "files:".to_owned(),
    ];
    lines.extend(file_table(nzb));
    lines.push(String::new());
    lines.extend(totals(nzb));
    lines.push(String::new());
    lines.extend(warnings(nzb));
    lines.push(String::new());
    lines.join("\n")
}

fn distinct_groups(nzb: &Nzb) -> Vec<&str> {
    let mut seen = HashSet::new();
    nzb.files
        .iter()
        .flat_map(|file| &file.groups)
        .map(String::as_str)
        .filter(|group| seen.insert(*group))
        .collect()
}

fn file_table(nzb: &Nzb) -> Vec<String> {
    let mut rows = vec![["#", "kind", "segments", "bytes", "gaps", "name"].map(str::to_owned)];
    for (index, file) in nzb.files.iter().enumerate() {
        rows.push([
            (index + 1).to_string(),
            kind_label(file.kind),
            file.segments.len().to_string(),
            file.segments
                .iter()
                .map(|s| s.bytes)
                .sum::<u64>()
                .to_string(),
            file.gaps.len().to_string(),
            file.name_guess
                .as_deref()
                .map_or_else(|| "(unknown)".to_owned(), clean),
        ]);
    }
    let widths: [usize; 6] = std::array::from_fn(|col| {
        rows.iter()
            .map(|row| row[col].chars().count())
            .max()
            .unwrap_or(0)
    });
    rows.iter()
        .map(|row| {
            let cells: Vec<String> = row
                .iter()
                .zip(widths)
                .enumerate()
                .map(|(col, (cell, width))| match col {
                    1 | 5 => format!("{cell:<width$}"),
                    _ => format!("{cell:>width$}"),
                })
                .collect();
            format!("  {}", cells.join("  ").trim_end())
        })
        .collect()
}

fn kind_label(kind: FileKind) -> String {
    match kind {
        FileKind::Par2Index => "par2-index".to_owned(),
        FileKind::Par2Volume { blocks, .. } => {
            format!("par2-volume ({})", plural(blocks as usize, "block"))
        }
        FileKind::Payload => "payload".to_owned(),
    }
}

fn totals(nzb: &Nzb) -> Vec<String> {
    let segments: usize = nzb.files.iter().map(|f| f.segments.len()).sum();
    let bytes: u64 = nzb
        .files
        .iter()
        .flat_map(|f| &f.segments)
        .map(|s| s.bytes)
        .sum();
    let gaps: usize = nzb.files.iter().map(|f| f.gaps.len()).sum();
    let blocks: u64 = nzb
        .files
        .iter()
        .map(|f| match f.kind {
            FileKind::Par2Volume { blocks, .. } => u64::from(blocks),
            FileKind::Par2Index | FileKind::Payload => 0,
        })
        .sum();
    vec![
        "totals:".to_owned(),
        format!("  files: {}", nzb.files.len()),
        format!("  segments: {segments}"),
        format!("  bytes: {bytes} ({})", human_bytes(bytes)),
        format!("  par2 recovery blocks: {blocks}"),
        format!("  missing segments: {gaps}"),
    ]
}

fn warnings(nzb: &Nzb) -> Vec<String> {
    if nzb.warnings.is_empty() {
        return vec!["warnings: none".to_owned()];
    }
    let mut lines = vec![format!("warnings: {}", nzb.warnings.len())];
    lines.extend(nzb.warnings.iter().map(warning_line));
    lines
}

/// One warning, as `inspect` prints it.
pub fn warning_line(warning: &Warning) -> String {
    match warning {
        Warning::DuplicateSegment { file, number } => {
            format!(
                "  <file> {}: duplicate segment {}, dropped",
                file + 1,
                number.get()
            )
        }
        Warning::InvalidSegment { file, reason } => {
            format!(
                "  <file> {}: segment dropped, {}",
                file + 1,
                reason_label(*reason)
            )
        }
        Warning::EstimatedBytes { file, number } => {
            format!(
                "  <file> {}: segment {} kept with an estimated size, invalid bytes",
                file + 1,
                number.get()
            )
        }
        Warning::FileWithoutSegments { file } => {
            format!("  <file> {}: no valid segments, file dropped", file + 1)
        }
    }
}

fn reason_label(reason: InvalidSegment) -> &'static str {
    match reason {
        InvalidSegment::Number => "invalid number",
        InvalidSegment::MessageId => "invalid message-id",
        InvalidSegment::NumberOutOfRange => "number too far past the previous segment",
    }
}

fn or_none(value: Option<&str>) -> String {
    value.map_or_else(|| "none".to_owned(), clean)
}

fn list<'a>(items: impl Iterator<Item = &'a str>) -> String {
    let items: Vec<String> = items.map(clean).collect();
    if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(", ")
    }
}

/// NZB text is untrusted: control characters, escape sequences included, never reach a terminal.
fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect()
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    match UNITS.get(unit) {
        Some(&"B") | None => format!("{bytes} B"),
        Some(name) => format!("{value:.1} {name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_bytes_scales_by_1024() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(1023), "1023 B");
        assert_eq!(human_bytes(1024), "1.0 KiB");
        assert_eq!(human_bytes(1536), "1.5 KiB");
        assert_eq!(human_bytes(1024 * 1024), "1.0 MiB");
        assert_eq!(human_bytes(15_210_456), "14.5 MiB");
        assert_eq!(human_bytes(1 << 40), "1.0 TiB");
        assert_eq!(human_bytes(u64::MAX), "16777216.0 TiB");
    }

    #[test]
    fn clean_replaces_control_characters_only() {
        assert_eq!(
            clean("a\u{1b}[31mb\nc\u{7}d"),
            "a\u{fffd}[31mb\u{fffd}c\u{fffd}d"
        );
        assert_eq!(clean("Café \u{2603}"), "Café \u{2603}");
    }

    #[test]
    fn mask_replaces_every_occurrence_of_the_braced_password() {
        assert_eq!(
            mask_password("dir{{pw}}/x{{pw}}.nzb", Some("pw")),
            "dir{{...}}/x{{...}}.nzb"
        );
        assert_eq!(mask_password("x.nzb", None), "x.nzb");
    }
}
