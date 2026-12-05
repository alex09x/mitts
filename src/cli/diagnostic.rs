/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use anstream::eprintln;
use miette::{Diagnostic, NamedSource, SourceSpan};
use std::fs;
use std::path::Path;
use thiserror::Error;

/// Structured compiler diagnostic formatted for miette rendering.
#[derive(Debug, Error)]
#[error("{header}")]
pub struct CompilerDiagnostic {
    pub header: String,
    pub code: Option<String>,
    pub src: Option<NamedSource<String>>,
    pub span: Option<SourceSpan>,
    pub label: Option<String>,
    pub help: Option<String>,
}

impl Diagnostic for CompilerDiagnostic {
    fn code<'a>(&'a self) -> Option<Box<dyn std::fmt::Display + 'a>> {
        self.code
            .as_ref()
            .map(|c| Box::new(c) as Box<dyn std::fmt::Display>)
    }

    fn severity(&self) -> Option<miette::Severity> {
        Some(miette::Severity::Error)
    }

    fn help<'a>(&'a self) -> Option<Box<dyn std::fmt::Display + 'a>> {
        self.help
            .as_ref()
            .map(|h| Box::new(h) as Box<dyn std::fmt::Display>)
    }

    fn source_code(&self) -> Option<&dyn miette::SourceCode> {
        self.src.as_ref().map(|s| s as &dyn miette::SourceCode)
    }

    fn labels(&self) -> Option<Box<dyn Iterator<Item = miette::LabeledSpan> + '_>> {
        if let (Some(span), Some(ref label)) = (self.span, &self.label) {
            Some(Box::new(std::iter::once(miette::LabeledSpan::new(
                Some(label.clone()),
                span.offset(),
                span.len(),
            ))))
        } else {
            None
        }
    }
}

/// Parses raw stderr output and renders structured miette reports.
pub fn render_compiler_diagnostics(stderr: &str, is_verbose: bool) {
    if stderr.trim().is_empty() {
        return;
    }

    let diagnostics = parse_diagnostics(stderr);
    if diagnostics.is_empty() {
        let diag = CompilerDiagnostic {
            header: "Compilation encountered errors".to_string(),
            code: Some("mitts::compiler::failed".to_string()),
            src: None,
            span: None,
            label: None,
            help: Some(stderr.trim().to_string()),
        };
        eprintln!("{:?}", miette::Report::new(diag));
        return;
    }

    for (diag, cmd, cwd) in diagnostics {
        eprintln!("{:?}", miette::Report::new(diag));
        if is_verbose {
            if let Some(c) = cmd {
                eprintln!("  \x1b[2mcommand: {}\x1b[0m", c);
            }
            if let Some(w) = cwd {
                eprintln!("  \x1b[2mcwd: {}\x1b[0m", w);
            }
            eprintln!();
        }
    }
}

/// Parses stderr into individual CompilerDiagnostic entries with command and cwd metadata.
fn parse_diagnostics(stderr: &str) -> Vec<(CompilerDiagnostic, Option<String>, Option<String>)> {
    let mut results = Vec::new();
    let sections = split_unit_sections(stderr);

    for (unit_info, cmd, cwd, body) in sections {
        let (package, version, kind, target) = parse_unit_id(&unit_info);
        let entries = parse_rustc_errors(&body);

        if entries.is_empty() {
            let diag = CompilerDiagnostic {
                header: format!(
                    "Failed to compile {} v{} [{}:{}]",
                    package, version, kind, target
                ),
                code: Some("mitts::rustc::failed".to_string()),
                src: None,
                span: None,
                label: None,
                help: if body.trim().is_empty() {
                    None
                } else {
                    Some(body.trim().to_string())
                },
            };
            results.push((diag, cmd, cwd));
        } else {
            for (code, msg, loc, help) in entries {
                let (src, span, label) = if let Some((file, line, col)) = &loc {
                    resolve_source_span(file, *line, *col, cwd.as_deref())
                } else {
                    (None, None, None)
                };
                // A source that cannot be read still has a location to show, with rustc's
                // help line (most errors have one) after it.
                let (msg, help) = match &loc {
                    Some((file, line, col)) if span.is_none() => {
                        let located = format!("{file}:{line}:{col}: {msg}");
                        let help = help.map(|h| format!("{located}\n{h}"));
                        (located, help)
                    }
                    _ => (msg, help),
                };

                let diag = CompilerDiagnostic {
                    header: format!(
                        "Failed to compile {} v{} [{}:{}]",
                        package, version, kind, target
                    ),
                    code: Some(format!("rustc::{}", code)),
                    src,
                    span,
                    label: label.or(Some(msg.clone())),
                    help: help.or_else(|| if span.is_none() { Some(msg) } else { None }),
                };
                results.push((diag, cmd.clone(), cwd.clone()));
            }
        }
    }

    results
}

fn split_unit_sections(stderr: &str) -> Vec<(String, Option<String>, Option<String>, String)> {
    let mut sections = Vec::new();
    let marker = "rustc failed for unit '";

    if !stderr.contains(marker) {
        sections.push((
            "unknown@0.0.0::lib:unknown".to_string(),
            None,
            None,
            stderr.to_string(),
        ));
        return sections;
    }

    for part in stderr.split(marker) {
        if part.trim().is_empty() {
            continue;
        }
        let Some((unit_id, rest)) = part.split_once('\'') else {
            continue;
        };

        let mut cmd = None;
        let mut cwd = None;
        let mut body_lines = Vec::new();

        for line in rest.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("command:") {
                cmd = Some(
                    trimmed
                        .strip_prefix("command:")
                        .unwrap_or("")
                        .trim()
                        .to_string(),
                );
            } else if trimmed.starts_with("cwd:") {
                cwd = Some(
                    trimmed
                        .strip_prefix("cwd:")
                        .unwrap_or("")
                        .trim()
                        .to_string(),
                );
            } else if !trimmed.starts_with("(exit code") {
                body_lines.push(line);
            }
        }

        sections.push((unit_id.to_string(), cmd, cwd, body_lines.join("\n")));
    }

    sections
}

fn parse_unit_id(unit_id: &str) -> (String, String, String, String) {
    let clean_id = unit_id.strip_suffix(":host").unwrap_or(unit_id);
    let (pkg_ver, target_part) = clean_id.split_once("::").unwrap_or((clean_id, "lib:"));
    let (pkg, ver) = pkg_ver.split_once('@').unwrap_or((pkg_ver, ""));
    let (kind, target) = target_part.split_once(':').unwrap_or((target_part, pkg));
    (
        pkg.to_string(),
        ver.to_string(),
        kind.to_string(),
        target.to_string(),
    )
}

type ParsedRustcError = (
    String,
    String,
    Option<(String, usize, usize)>,
    Option<String>,
);

/// The error being read: its code and message, its own location and its `= help:` and
/// `= note:` lines.
#[derive(Default)]
struct PendingError {
    code: String,
    msg: String,
    loc: Option<(String, usize, usize)>,
    help: Option<String>,
    notes: Vec<String>,
}

impl PendingError {
    /// The help text shown under the error: rustc's help line, then the notes.
    fn finish(self) -> ParsedRustcError {
        let mut help = self.help;
        for note in self.notes {
            let text = help.get_or_insert_with(String::new);
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&note);
        }
        (self.code, self.msg, self.loc, help)
    }
}

/// The errors in rustc's human output. rustc starts each diagnostic, warnings included,
/// on an unindented `error`/`warning` line; what follows belongs to that diagnostic. A
/// warning's location and notes are not the error's (#236), and of an error's own `-->`
/// lines only the first is where it is: the rest are its notes' (`function defined here`).
fn parse_rustc_errors(body: &str) -> Vec<ParsedRustcError> {
    let mut errors = Vec::new();
    // None before the first error and while a warning is read.
    let mut current: Option<PendingError> = None;
    // `= note:` text, and the indented lines that continue it: a linker failure says what
    // went wrong only there (`LINK : fatal error LNK1181: cannot open input file ...`), and
    // dropping it left hyperfine's Windows failure without a cause.
    let mut in_note = false;

    for line in body.lines() {
        let trimmed = line.trim();
        let is_error = line.starts_with("error[") || line.starts_with("error:");
        if is_error || line.starts_with("warning[") || line.starts_with("warning:") {
            errors.extend(current.take().map(PendingError::finish));
            in_note = false;
            if let Some(rest) = line.strip_prefix("error[") {
                let (code, msg) = rest.split_once("]: ").unwrap_or((rest, ""));
                current = Some(PendingError {
                    code: code.to_string(),
                    msg: msg.trim().to_string(),
                    ..PendingError::default()
                });
            } else if let Some(msg) = line.strip_prefix("error:") {
                current = Some(PendingError {
                    code: "error".to_string(),
                    msg: msg.trim().to_string(),
                    ..PendingError::default()
                });
            }
            continue;
        }
        let Some(error) = current.as_mut() else {
            continue;
        };
        if in_note {
            let continues = line.starts_with(char::is_whitespace) && !trimmed.starts_with("= ");
            if continues && !trimmed.is_empty() {
                error.notes.push(clip(trimmed));
                continue;
            }
            in_note = false;
        }
        if let Some(loc) = trimmed.strip_prefix("--> ") {
            if error.loc.is_none() {
                error.loc = parse_location(loc.trim());
            }
        } else if let Some(help) = trimmed.strip_prefix("= help: ") {
            error.help = Some(help.trim().to_string());
        } else if let Some(note) = trimmed.strip_prefix("= note: ") {
            error.notes.push(format!("note: {}", clip(note.trim())));
            in_note = true;
        }
    }
    errors.extend(current.map(PendingError::finish));
    errors
}

/// `path:line:column` from a `-->` line; the path may hold a `:` of its own (`C:\...`).
fn parse_location(loc: &str) -> Option<(String, usize, usize)> {
    let (rest, col) = loc.rsplit_once(':')?;
    let (path, line) = rest.rsplit_once(':')?;
    Some((path.to_string(), line.parse().ok()?, col.parse().ok()?))
}

/// A note line as shown: the linker's own command line can run to tens of kilobytes.
fn clip(line: &str) -> String {
    const MAX: usize = 400;
    if line.len() <= MAX {
        return line.to_string();
    }
    let mut end = MAX;
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    format!("{} …", &line[..end])
}

fn resolve_source_span(
    file_str: &str,
    line_num: usize,
    col_num: usize,
    cwd: Option<&str>,
) -> (
    Option<NamedSource<String>>,
    Option<SourceSpan>,
    Option<String>,
) {
    let p = Path::new(file_str);
    let resolved = if p.is_absolute() {
        p.to_path_buf()
    } else if let Some(base) = cwd {
        Path::new(base).join(p)
    } else {
        p.to_path_buf()
    };

    let Ok(content) = fs::read_to_string(&resolved) else {
        return (None, None, None);
    };

    let mut byte_offset = 0;
    let mut span_len = 1;
    for (idx, l) in content.lines().enumerate() {
        if idx + 1 == line_num {
            let col_offset = col_num.saturating_sub(1);
            byte_offset += col_offset;
            span_len = l.len().saturating_sub(col_offset).max(1);
            break;
        }
        byte_offset += l.len() + 1;
    }

    let span = SourceSpan::new(byte_offset.into(), span_len);
    let src = NamedSource::new(resolved.display().to_string(), content);
    (Some(src), Some(span), None)
}

#[cfg(test)]
#[path = "diagnostic_tests.rs"]
mod tests;
