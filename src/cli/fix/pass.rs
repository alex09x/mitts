/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The `mitts check` or `mitts clippy` that `mitts fix` runs, first for its suggestions and at the
//! end to show what is left.

use super::FixArgs;
use anyhow::{Context, Result};
use std::io::IsTerminal;
use std::process::{Command, Output};

/// With `json` the diagnostics are for `mitts fix` to read. Without it the user sees the run, and
/// everything asked of the command holds: how much it prints, in which format, the reports.
pub(super) fn run_check(args: &FixArgs, lint_flags: &[String], json: bool) -> Result<Output> {
    let exe = crate::core::process::own_executable().context("locate the mitts executable")?;
    let mut cmd = Command::new(exe);
    cmd.arg(if args.clippy.is_some() {
        "clippy"
    } else {
        "check"
    });
    cmd.args(crate::cli::child_args::child_args());
    let relay = json
        && !args.quiet
        && std::io::stderr().is_terminal()
        && crate::cli::progress_when::progress_shown();
    if json {
        cmd.args(["--message-format", "json"]);
        if relay {
            cmd.arg("--mitts-fix-progress");
        }
    } else {
        if let Some(format) = &args.message_format {
            cmd.args(["--message-format", format]);
        }
        cmd.args((0..args.verbose).map(|_| "--verbose"));
        cmd.args(args.flags.report_args());
    }
    if args.keep_going {
        cmd.arg("--keep-going");
    }
    let selected = args.lib
        || args.bins
        || args.examples
        || args.tests
        || args.benches
        || !args.bin.is_empty()
        || !args.example.is_empty()
        || !args.test.is_empty()
        || !args.bench.is_empty();
    // `cargo fix` defaults to every target; `cargo clippy --fix`, whatever its help
    // says, fixes the default check targets (library and binaries).
    if args.all_targets || (!selected && args.clippy.is_none()) {
        cmd.arg("--all-targets");
    }
    for (flag, on) in [
        ("--lib", args.lib),
        ("--bins", args.bins),
        ("--examples", args.examples),
        ("--tests", args.tests),
        ("--benches", args.benches),
        ("--workspace", args.workspace),
        ("--all-features", args.all_features),
        ("--no-default-features", args.no_default_features),
        ("--release", args.release),
        ("--locked", args.locked),
        ("--offline", args.offline),
        ("--frozen", args.frozen),
        ("--no-cache", args.no_cache),
        ("--quiet", args.quiet || json),
    ] {
        if on {
            cmd.arg(flag);
        }
    }
    for (flag, values) in [
        ("--package", &args.packages),
        ("--exclude", &args.exclude),
        ("--bin", &args.bin),
        ("--example", &args.example),
        ("--test", &args.test),
        ("--bench", &args.bench),
    ] {
        for v in values {
            cmd.args([flag, v]);
        }
    }
    if !args.features.is_empty() {
        cmd.args(["--features", &args.features.join(",")]);
    }
    for (flag, value) in [
        ("--target", args.target.as_ref().map(|t| t.to_string())),
        ("--profile", args.profile.clone()),
        ("--jobs", args.jobs.map(|j| j.to_string())),
        (
            "--manifest-path",
            args.manifest_path.as_ref().map(|p| p.display().to_string()),
        ),
        (
            "--cache-dir",
            args.cache_dir.as_ref().map(|p| p.display().to_string()),
        ),
        (
            "--target-dir",
            args.target_dir.as_ref().map(|p| p.display().to_string()),
        ),
    ] {
        if let Some(v) = value {
            cmd.args([flag, &v]);
        }
    }
    if !lint_flags.is_empty() {
        let mut flags = std::env::var("RUSTFLAGS").unwrap_or_default();
        for f in lint_flags {
            if !flags.is_empty() {
                flags.push(' ');
            }
            flags.push_str(f);
        }
        cmd.env("RUSTFLAGS", flags);
    }
    if let Some(clippy_args) = args.clippy.as_ref().filter(|a| !a.is_empty()) {
        cmd.arg("--");
        cmd.args(clippy_args);
    }
    if relay {
        crate::cli::ui::download::capture(cmd).context("run mitts check")
    } else if json {
        cmd.output().context("run mitts check")
    } else {
        let status = cmd.status().context("run mitts check")?;
        Ok(Output {
            status,
            stdout: Vec::new(),
            stderr: Vec::new(),
        })
    }
}
