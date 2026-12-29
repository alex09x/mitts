/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! How the compiler output of one unit reaches the user: freshly compiled, replayed from the
//! action cache, or produced by Clippy for a build script. Every failure is shown from here,
//! once, the way Cargo words it; commands add nothing to it.

pub(super) mod failed;

use super::compiler_resolve::RustcOutput;
use super::dag_cache::ExecutionContext;
use super::diagnostic_dedupe::first_time;
use super::types::{
    BuildProgressEvent, DiagnosticFormat, PlannedCompilationUnit, RustBuildOptions,
};

/// The text shown for `raw`. Human and short modes show each diagnostic once per build, like
/// Cargo; JSON modes wrap every diagnostic in a record for `unit` and keep the output order.
pub fn shown_text(ctx: &ExecutionContext, unit: &PlannedCompilationUnit, raw: &str) -> String {
    match ctx.opt.effective_diagnostic_format() {
        DiagnosticFormat::Json | DiagnosticFormat::JsonShort | DiagnosticFormat::JsonAnsi => {
            super::diagnostics_json::wrap(unit, raw)
        }
        DiagnosticFormat::Short => super::diagnostic_dedupe::dedupe_short(raw),
        DiagnosticFormat::Human => super::diagnostic_dedupe::dedupe(raw),
    }
}

/// The future-incompatibility records of this process's build, `(package id, JSON)`.
static FUTURE_INCOMPAT: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// The records collected so far, emptied.
pub fn take_future_incompat_records() -> Vec<(String, String)> {
    std::mem::take(&mut *FUTURE_INCOMPAT.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Takes the future-incompatibility records out of a unit's output (fresh or replayed) and
/// keeps them for the build's report; in text modes the JSON diagnostics a dependency was
/// compiled with are rendered back as text.
fn take_future_incompat(unit: &PlannedCompilationUnit, raw: &str, fmt: DiagnosticFormat) -> String {
    let text_mode = matches!(fmt, DiagnosticFormat::Human | DiagnosticFormat::Short);
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        if line.contains("\"$message_type\":\"future_incompat\"") {
            FUTURE_INCOMPAT
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((unit.package_id.clone(), line.to_string()));
            continue;
        }
        if text_mode && !unit.is_workspace {
            if let Some(rendered) = super::pipelining::parse_rustc_rendered_diagnostic(line) {
                out.push_str(&rendered);
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    if !raw.ends_with('\n') && out.ends_with('\n') {
        out.pop();
    }
    out
}

/// Why a unit failed, in words ready for the user.
#[derive(Debug, thiserror::Error)]
#[error("{text}")]
pub struct UnitFailure {
    text: String,
    /// The user has seen what the compiler said: nothing is left to show.
    shown: bool,
}

impl UnitFailure {
    /// A failure the user has not seen yet; `text` is what they get to read.
    pub fn new(text: String) -> Self {
        Self { text, shown: false }
    }

    /// A failure whose compiler output [`publish_failed`] has shown.
    pub fn shown(text: String) -> Self {
        Self { text, shown: true }
    }
}

/// Records `raw` as compiler output of `unit`, which compiled or came from the cache, and
/// shows it.
pub fn publish(ctx: &ExecutionContext, unit: &PlannedCompilationUnit, raw: &str) {
    let raw = take_future_incompat(unit, raw, ctx.opt.effective_diagnostic_format());
    let raw = ctx.opt.build_warnings.apply(raw);
    let shown = shown_text(ctx, unit, &raw);
    if shown.is_empty() {
        return;
    }
    ctx.compiler_messages.lock().unwrap().push(shown.clone());
    show(ctx.opt, shown);
}

/// Shows what a compiler that failed on `unit` said, and that the unit did not compile.
pub fn publish_failed(ctx: &ExecutionContext, unit: &PlannedCompilationUnit, output: &RustcOutput) {
    // The library and its test can fail with the same diagnostic. Keep the
    // decision to show it and the callback together, or the other worker
    // can print its closing line before the first worker prints the error.
    let _order = ctx
        .compiler_messages
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let fmt = ctx.opt.effective_diagnostic_format();
    let raw = take_future_incompat(unit, &output.stderr, fmt);
    let (mut text, counts) = if fmt.is_json() {
        (shown_text(ctx, unit, &raw), failed::json_counts(&raw))
    } else {
        let parts = failed::split(&raw);
        let mut text = shown_text(ctx, unit, parts.diagnostics);
        // `For more information about this error, ...`: once for all the crates that have it.
        if !parts.notes.is_empty() && first_time(parts.notes) {
            text.push_str(parts.notes);
        }
        (text, parts.counts.map(str::to_string))
    };
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    // As Cargo: an ordinary exit code says nothing the diagnostics have not. A compiler the
    // system killed for want of memory has said nothing at all, and neither has a wrapper
    // that ended without a word.
    let explained =
        matches!(output.status.code(), Some(0..=127)) && !output.stderr.trim().is_empty();
    let cause = (!explained || crate::core::verbosity::level() >= 1).then(|| {
        format!(
            "process didn't exit successfully: `{}` ({})",
            output.command_line,
            exit_text(output.status)
        )
    });
    let closing = failed::closing_line(unit, counts.as_deref(), cause.as_deref());
    if first_time(&closing) {
        text.push_str(&closing);
    }
    show(ctx.opt, text);
}

/// Shows why `unit` failed unless a compiler has said it already: a build script that ended
/// with an error, a full disk.
pub fn publish_error(ctx: &ExecutionContext, unit: &PlannedCompilationUnit, error: &anyhow::Error) {
    let text = match error.downcast_ref::<UnitFailure>() {
        Some(failure) if failure.shown => return,
        Some(failure) => format!("error: {}\n", failure.text),
        None => failed::closing_line(unit, None, Some(&format!("{error:#}"))),
    };
    show_error(ctx.opt, text);
}

/// Shows an error of the build itself. Every unit of a package fails with its build script:
/// the same text is shown once.
pub fn show_error(opt: &RustBuildOptions, text: String) {
    if first_time(&text) {
        show(opt, text);
    }
}

fn show(opt: &RustBuildOptions, text: String) {
    if text.is_empty() {
        return;
    }
    if let Some(ref callback) = opt.progress {
        callback.0(BuildProgressEvent::CompilerMessage(text));
    }
}

/// How a process ended: `exit status: 3`, `signal: 9 (SIGKILL)`, a Windows status by name.
pub fn exit_text(status: std::process::ExitStatus) -> String {
    super::runtime_library_path::abnormal_exit(status.code()).unwrap_or_else(|| status.to_string())
}

/// `failed to run custom build command for ...`, with what the script printed, as Cargo
/// shows it (its `cargo:warning=` lines, on stdout, included).
pub fn build_script_failure(
    unit: &PlannedCompilationUnit,
    build_rs: &std::path::Path,
    output: &std::process::Output,
) -> UnitFailure {
    let package_dir = unit
        .manifest_path
        .parent()
        .unwrap_or(std::path::Path::new(""));
    let mut cause = format!(
        "process didn't exit successfully: `{}` ({})",
        build_rs
            .strip_prefix(package_dir)
            .unwrap_or(build_rs)
            .display(),
        exit_text(output.status)
    );
    for (name, stream) in [("stdout", &output.stdout), ("stderr", &output.stderr)] {
        let printed = String::from_utf8_lossy(stream);
        if !printed.trim().is_empty() {
            cause.push_str(&format!("\n--- {name}\n{}", printed.trim_end()));
        }
    }
    let place = if from_registry_or_git(unit) {
        String::new()
    } else {
        format!(" ({})", package_dir.display())
    };
    UnitFailure::new(format!(
        "failed to run custom build command for `{} v{}{place}`{}",
        unit.package_name,
        unit.version,
        failed::caused_by(&cause)
    ))
}

/// Whether the unit's package was downloaded: its warnings and its place on this disk are no
/// news to the user.
pub fn from_registry_or_git(unit: &PlannedCompilationUnit) -> bool {
    !unit.is_workspace
        && super::features::parse_package_id_source(&unit.package_id).is_some_and(|source| {
            ["registry+", "sparse+", "git+"]
                .iter()
                .any(|kind| source.starts_with(kind))
        })
}
