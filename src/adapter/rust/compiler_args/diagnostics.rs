/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Extra compiler flag forwarding and diagnostic format arguments (`--message-format`).

use crate::adapter::rust::compiler::RustcInvocation;
use crate::adapter::rust::key_flags::is_host_triple;
use crate::adapter::rust::types::{
    BuildMode, DiagnosticFormat, JSON_DIAGNOSTICS_ARG, JSON_DIAG_ANSI_ARG, JSON_DIAG_SHORT_ARG,
    SHORT_DIAGNOSTICS_ARG,
};
use std::path::Path;
use std::process::Command;

pub(crate) fn is_diagnostic_marker_arg(arg: &str) -> bool {
    matches!(
        arg,
        JSON_DIAGNOSTICS_ARG | SHORT_DIAGNOSTICS_ARG | JSON_DIAG_SHORT_ARG | JSON_DIAG_ANSI_ARG
    )
}

pub(crate) fn resolve_diagnostic_format(extra_compiler_args: &[String]) -> DiagnosticFormat {
    if extra_compiler_args
        .iter()
        .any(|arg| arg == SHORT_DIAGNOSTICS_ARG)
    {
        DiagnosticFormat::Short
    } else if extra_compiler_args
        .iter()
        .any(|arg| arg == JSON_DIAG_SHORT_ARG)
    {
        DiagnosticFormat::JsonShort
    } else if extra_compiler_args
        .iter()
        .any(|arg| arg == JSON_DIAG_ANSI_ARG)
    {
        DiagnosticFormat::JsonAnsi
    } else if extra_compiler_args
        .iter()
        .any(|arg| arg == JSON_DIAGNOSTICS_ARG)
    {
        DiagnosticFormat::Json
    } else {
        DiagnosticFormat::Human
    }
}

/// The extra compiler arguments a unit actually gets: no `--workspace`/`--all` or
/// diagnostic markers, no `--target` / coverage instrumentation for host units, and the
/// caller's own flags only for primary targets.
pub(crate) fn forwarded_extra_args(
    inv: &RustcInvocation,
    is_host: bool,
    is_primary_target: bool,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < inv.extra_compiler_args.len() {
        let arg = &inv.extra_compiler_args[i];
        let next = inv.extra_compiler_args.get(i + 1).map(String::as_str);
        if arg == "--workspace" || arg == "--all" || is_diagnostic_marker_arg(arg) {
            i += 1;
        } else if arg == "--target" || (arg == "-C" && next == Some("instrument-coverage")) {
            if !is_host && !(arg == "--target" && next.is_some_and(is_host_triple)) {
                out.push(arg.clone());
                out.extend(next.map(String::from));
            }
            i += 2;
        } else if arg.starts_with("--target=") || arg == "-Cinstrument-coverage" {
            if !is_host && !arg.strip_prefix("--target=").is_some_and(is_host_triple) {
                out.push(arg.clone());
            }
            i += 1;
        } else if is_primary_target {
            out.push(arg.clone());
            i += 1;
        } else if matches!(
            arg.as_str(),
            "-A" | "-W" | "-D" | "-F" | "-C" | "-Z" | "-L" | "-l" | "--cfg" | "--check-cfg"
        ) && next.is_some()
        {
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

/// Whether `unit` belongs to a registry or git package, whose lints Cargo caps: for the crate
/// and for its build script. A hand-edited registry copy is one too (it is tracked like a path
/// dependency but still is not the user's code).
pub(crate) fn is_somebody_elses(
    unit: &crate::adapter::rust::types::PlannedCompilationUnit,
    pkg_dir: &Path,
) -> bool {
    let source = crate::adapter::rust::features::parse_package_id_source(&unit.package_id);
    let is_published = source.is_some_and(|source| {
        let kinds = ["registry+", "sparse+", "git+"];
        kinds.iter().any(|kind| source.starts_with(kind))
    });
    (is_published && !unit.is_workspace)
        || crate::adapter::rust::inputs::is_immutable_package_dir(pkg_dir, unit.is_workspace)
        || (!unit.is_workspace && !unit.manifest_path.is_file())
}

pub(crate) fn append_extra_and_diagnostic_args(
    cmd: &mut Command,
    inv: &RustcInvocation,
    pkg_dir: &Path,
    is_host: bool,
    is_primary_target: bool,
) -> bool {
    cmd.args(forwarded_extra_args(inv, is_host, is_primary_target));

    if is_somebody_elses(inv.unit, pkg_dir) {
        cmd.args(["--cap-lints", "allow"]);
    }

    let is_pipelined_lib = crate::adapter::rust::planner_units::is_library_kind(&inv.unit.kind)
        && inv.mode != BuildMode::Check
        && inv.mode != BuildMode::Clippy;
    let diag_format = resolve_diagnostic_format(inv.extra_compiler_args);
    // Like Cargo, dependencies report future-incompatibility lints (a JSON record, even
    // with capped lints) on every build; the build's report is assembled from them.
    let dependency = !inv.unit.is_workspace;

    if is_pipelined_lib {
        let future = if dependency { ",future-incompat" } else { "" };
        match diag_format {
            DiagnosticFormat::Human | DiagnosticFormat::Json => {
                cmd.args(["--error-format=json", &format!("--json=artifacts{future}")]);
            }
            DiagnosticFormat::Short | DiagnosticFormat::JsonShort => {
                cmd.args([
                    "--error-format=json",
                    &format!("--json=artifacts,diagnostic-short{future}"),
                ]);
            }
            DiagnosticFormat::JsonAnsi => {
                cmd.args([
                    "--error-format=json",
                    &format!("--json=artifacts,diagnostic-rendered-ansi{future}"),
                ]);
            }
        }
    } else if dependency {
        // JSON so the future-incompatibility record can be read; the diagnostics are
        // rendered back as text where text is shown (`unit_output`).
        match diag_format {
            DiagnosticFormat::Human | DiagnosticFormat::Json => {
                cmd.args([JSON_DIAGNOSTICS_ARG, "--json=future-incompat"]);
            }
            DiagnosticFormat::Short | DiagnosticFormat::JsonShort => {
                cmd.args([
                    JSON_DIAGNOSTICS_ARG,
                    "--json=diagnostic-short,future-incompat",
                ]);
            }
            DiagnosticFormat::JsonAnsi => {
                cmd.args([
                    JSON_DIAGNOSTICS_ARG,
                    "--json=diagnostic-rendered-ansi,future-incompat",
                ]);
            }
        }
    } else {
        cmd.args(format_args(diag_format));
    }

    is_pipelined_lib
}

/// The arguments that make a compiler write its diagnostics in `format`.
pub(crate) fn format_args(format: DiagnosticFormat) -> &'static [&'static str] {
    match format {
        DiagnosticFormat::Human => &["--color=never"],
        DiagnosticFormat::Short => &[SHORT_DIAGNOSTICS_ARG, "--color=never"],
        DiagnosticFormat::Json => &[JSON_DIAGNOSTICS_ARG],
        DiagnosticFormat::JsonShort => &[JSON_DIAGNOSTICS_ARG, JSON_DIAG_SHORT_ARG],
        DiagnosticFormat::JsonAnsi => &[JSON_DIAGNOSTICS_ARG, JSON_DIAG_ANSI_ARG],
    }
}
