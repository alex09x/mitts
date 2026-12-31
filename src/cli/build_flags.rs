/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Options of the commands that compile (`build`, `check`, `test`, `run`, `doc`, `fix`,
//! `install`, ...), as in Cargo, where they are options of those commands and not global:
//! `mitts fmt --help` or `mitts gc --help` does not list them.

use clap::{Args, ValueEnum};

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Linker {
    Mitts,
}

pub(super) fn apply_linker(
    opt: &mut crate::adapter::RustBuildOptions,
    linker: Option<Linker>,
) -> Result<(), i32> {
    if linker.is_some() {
        opt.native_linker = Some(std::sync::Arc::new(
            crate::adapter::rust::native_linker::NativeLinker::prepare().map_err(|error| {
                anstream::eprintln!("error: {error:#}");
                if opt.effective_diagnostic_format().is_json() {
                    super::message_format::emit_build_finished(false);
                }
                101
            })?,
        ));
    }
    Ok(())
}

#[derive(Args, Debug, Clone, Default)]
pub struct BuildFlags {
    /// Private progress records for the parent running the fix loop.
    #[arg(long, hide = true)]
    pub mitts_fix_progress: bool,

    /// Write a per-unit timing report to target/cargo-timings (html by default; html,json)
    #[arg(long, value_name = "FMTS", num_args = 0..=1, require_equals = true, default_missing_value = "html")]
    pub timings: Option<String>,

    /// Report every compiler or build-script process still running after DURATION (30s, 10m, 1h; off = never; default 5m)
    #[arg(long, value_name = "DURATION")]
    pub slow_units: Option<String>,

    /// Build even when a package's `rust-version` is newer than the rustc in use
    #[arg(long)]
    pub ignore_rust_version: bool,

    /// Print a report of future-incompatibility warnings at the end of the build
    #[arg(long)]
    pub future_incompat_report: bool,
}

impl BuildFlags {
    /// The options that report on a build, for a Mitts process that does the building.
    /// (`--ignore-rust-version` is among [`super::child_args::child_args`].)
    pub fn report_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        for (flag, value) in [
            ("--timings", &self.timings),
            ("--slow-units", &self.slow_units),
        ] {
            args.extend(value.as_ref().map(|value| format!("{flag}={value}")));
        }
        if self.future_incompat_report {
            args.push("--future-incompat-report".to_string());
        }
        args
    }
}
