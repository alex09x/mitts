/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::adapter::{
    BuildMode, BuildProgressCallback, BuildProgressEvent, RustAdapter, RustBuildOptions,
};
use crate::cli::diagnostic::render_compiler_diagnostics;
use crate::cli::message_format::{self, MessageFormat};
use crate::cli::terminal::TerminalGuard;
use crate::cli::ui::Ui;
use anstream::{eprint, eprintln, println};
use clap::Args;
use std::path::PathBuf;

#[derive(Args, Debug, Clone, Default)]
pub struct ClippyArgs {
    /// Path to Cargo.toml
    #[arg(long)]
    pub manifest_path: Option<PathBuf>,

    #[command(flatten)]
    pub flags: super::build_flags::BuildFlags,

    /// Limit concurrent native build units (same as MITTS_JOBS; the flag wins)
    #[arg(short = 'j', long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    pub jobs: Option<u64>,

    /// Diagnostic output format: human, short, json, or Cargo json-* variants
    #[arg(long, default_value_t = MessageFormat::Human, value_name = "FMT")]
    pub message_format: MessageFormat,

    /// Suppress Mitts progress and success summaries; keep diagnostics and errors
    #[arg(short = 'q', long)]
    pub quiet: bool,

    /// Package to lint with Clippy
    #[arg(skip)]
    pub package: Option<String>,
    /// Packages to lint (repeat for multiple packages)
    #[arg(short = 'p', long = "package", action = clap::ArgAction::Append)]
    pub packages: Vec<String>,

    /// Lint artifacts in release mode
    #[arg(short, long)]
    pub release: bool,

    /// Use the named profile (dev, release, test, bench or a [profile.NAME] with inherits)
    #[arg(long, value_name = "PROFILE-NAME")]
    pub profile: Option<String>,

    /// Directory for all generated artifacts
    #[arg(long)]
    pub target_dir: Option<PathBuf>,

    /// Space or comma separated list of features to activate
    #[arg(short = 'F', long, value_delimiter = ',', num_args = 1..)]
    pub features: Vec<String>,

    /// Do not activate the `default` feature
    #[arg(long)]
    pub no_default_features: bool,

    /// Activate all available features
    #[arg(long)]
    pub all_features: bool,

    /// Do not read from or write to the shared action cache
    #[arg(long)]
    pub no_cache: bool,

    /// Directory for the shared artifact and action cache
    #[arg(long)]
    pub cache_dir: Option<PathBuf>,

    /// Select target triple for cross-compilation
    #[arg(long)]
    pub target: Option<String>,

    /// Require an existing compatible Cargo.lock; do not resolve or write one.
    #[arg(long)]
    pub locked: bool,

    /// Do not use the network to resolve dependencies; use only local sources.
    #[arg(long)]
    pub offline: bool,

    /// Require a compatible Cargo.lock and use only locally available sources.
    #[arg(long)]
    pub frozen: bool,

    /// Keep the fast build lock active with an explicit cache directory (API only)
    #[arg(skip)]
    pub fast_lock: Option<bool>,

    /// -v: every rustc command, cache hits, compiler path, slowest units; -vv: also their environment and build-script output
    #[arg(short, long, action = clap::ArgAction::Count)]
    pub verbose: u8,

    /// Override a Cargo configuration value: TOML KEY=VALUE (e.g. build.jobs=2) or a TOML file
    #[arg(long, action = clap::ArgAction::Append)]
    pub config: Vec<String>,

    /// Exclude packages from being linted
    #[arg(long, value_name = "SPEC", action = clap::ArgAction::Append)]
    pub exclude: Vec<String>,

    /// Lint all packages in the workspace
    #[arg(long, visible_alias = "all")]
    pub workspace: bool,

    /// Lint only this package's library
    #[arg(long)]
    pub lib: bool,

    /// Lint the named binary target (repeatable; combines with other target selectors)
    #[arg(long, value_name = "NAME", action = clap::ArgAction::Append)]
    pub bin: Vec<String>,

    /// Lint all binaries
    #[arg(long)]
    pub bins: bool,

    /// Lint the named test target (repeatable; combines with --bin)
    #[arg(long, value_name = "NAME", action = clap::ArgAction::Append)]
    pub test: Vec<String>,

    /// Lint all tests
    #[arg(long)]
    pub tests: bool,

    /// Lint the named example target (repeatable; combines with other target selectors)
    #[arg(long, value_name = "NAME", action = clap::ArgAction::Append)]
    pub example: Vec<String>,

    /// Lint all examples
    #[arg(long)]
    pub examples: bool,

    /// Lint the named benchmark target (repeatable; combines with other target selectors)
    #[arg(long, value_name = "NAME", action = clap::ArgAction::Append)]
    pub bench: Vec<String>,

    /// Lint all benchmarks
    #[arg(long)]
    pub benches: bool,

    /// Lint all targets
    #[arg(long)]
    pub all_targets: bool,

    /// Do not stop at the first failed unit: skip what depends on it, lint the rest, fail at the end
    #[arg(long)]
    pub keep_going: bool,

    /// Run Clippy only on the given crates, without linting the dependencies (Mitts lints only the selected packages either way)
    #[arg(long)]
    pub no_deps: bool,

    /// Automatically apply lint suggestions in the selected targets (library and binaries by default). Implies --no-deps
    #[arg(long)]
    pub fix: bool,

    /// With --fix: fix code even if the working directory is dirty or has staged changes
    #[arg(long, requires = "fix")]
    pub allow_dirty: bool,

    /// With --fix: fix code even if the working directory has staged changes
    #[arg(long, requires = "fix")]
    pub allow_staged: bool,

    /// With --fix: fix code even if a VCS was not detected
    #[arg(long, requires = "fix")]
    pub allow_no_vcs: bool,

    /// With --fix: fix in local packages even if they have errors
    #[arg(long, requires = "fix")]
    pub broken_code: bool,

    /// Additional arguments passed to clippy-driver (e.g. -D warnings)
    #[arg(last = true)]
    pub extra_args: Vec<String>,
}

mod fix;

pub fn handle_clippy(args: &ClippyArgs) -> i32 {
    if let Err(error) = crate::adapter::rust::cargo_config_cli::set(&args.config) {
        eprintln!("error: {error:#}");
        return 101;
    }
    if args.fix {
        return fix::run(args);
    }

    let mut extra_args = args.extra_args.clone();
    if args.workspace
        && !extra_args
            .iter()
            .any(|a| a == "--workspace" || a == "--all")
    {
        extra_args.push("--workspace".to_string());
    }

    let mut opt = RustBuildOptions {
        manifest_path: crate::cli::manifest_discovery::discover_manifest(&args.manifest_path),
        package: args
            .package
            .clone()
            .or_else(|| args.packages.first().cloned()),
        packages: args
            .packages
            .iter()
            .skip(usize::from(args.package.is_none()))
            .cloned()
            .collect(),
        release: args.release,
        target_dir: args.target_dir.clone(),
        features: args.features.clone(),
        no_default_features: args.no_default_features,
        all_features: args.all_features,
        extra_args,
        no_cache: args.no_cache,
        cache_dir: args.cache_dir.clone(),
        target_triple: args.target.clone(),
        locked: args.locked,
        offline: args.offline,
        frozen: args.frozen,
        fast_lock: args.fast_lock,
        native: true,
        cargo: false,
        verbose: args.verbose,
        mode: BuildMode::Clippy,
        progress: None,
        start_dir: None,
        exclude: args.exclude.clone(),
        lib_only: args.lib || args.all_targets,
        bin_targets: args.bin.clone(),
        all_bins: args.bins || args.all_targets,
        test_targets: args.test.clone(),
        all_tests: args.tests || args.all_targets,
        all_benches: args.benches || args.all_targets,
        bench_targets: args.bench.clone(),
        all_examples: args.examples || args.all_targets,
        example_targets: args.example.clone(),
        keep_going: args.keep_going,
        quiet: args.quiet,
        ..Default::default()
    };
    crate::cli::manifest_discovery::select_workspace_member(&mut opt, args.workspace);
    if let Some(code) = crate::cli::profile_flag::apply_or_exit(&mut opt, args.profile.as_deref()) {
        return code;
    }

    if args.message_format != MessageFormat::Human {
        return message_format::run_non_human_build(&mut opt, args.message_format);
    }

    let start = std::time::Instant::now();
    let profile = &crate::adapter::rust::profile::profile_name(opt.release);
    let is_verbose = opt.verbose > 0 || std::env::var("MITTS_VERBOSE").is_ok();

    if !args.quiet {
        Ui::header(&format!("clippy [{}]", profile));
    }
    let term_guard = TerminalGuard::acquire();
    let progress = if !is_verbose && !args.quiet {
        Some(Ui::create_build_progress(profile))
    } else {
        None
    };

    opt.progress = Some(if args.quiet {
        crate::cli::build::create_quiet_progress_callback()
    } else {
        let progress_clone = progress.clone();
        BuildProgressCallback(std::sync::Arc::new(move |event| match event {
            BuildProgressEvent::InitTotal { total, cached } => {
                if let Some(ref pb) = progress_clone {
                    Ui::set_build_progress_total(pb, total, cached);
                    pb.set_message("Linting...".to_string());
                } else {
                    println!(
                        "[mitts::dag] Initialized DAG: {} units ({} pre-cached)",
                        total, cached
                    );
                }
            }
            BuildProgressEvent::Compiling(crate_name) => {
                if let Some(ref pb) = progress_clone {
                    pb.set_message(format!("• {}", crate_name));
                } else {
                    println!("[mitts::clippy] • {}", crate_name);
                }
            }
            BuildProgressEvent::Running(message) => {
                if let Some(ref pb) = progress_clone {
                    pb.set_message(message);
                }
            }
            BuildProgressEvent::UnitFinished => {
                if let Some(ref pb) = progress_clone {
                    if pb.position() >= pb.length().unwrap_or(0) {
                        pb.set_length(pb.position() + 1);
                    }
                    pb.inc(1);
                    crate::cli::term_progress::set(pb.position(), pb.length());
                }
            }
            BuildProgressEvent::UnitFailed => crate::cli::term_progress::fail(),
            BuildProgressEvent::CompilerMessage(rendered) => {
                if let Some(ref pb) = progress_clone {
                    if pb.is_hidden() {
                        if rendered.ends_with('\n') {
                            eprint!("{}", rendered);
                        } else {
                            eprintln!("{}", rendered);
                        }
                    } else {
                        pb.println(rendered);
                    }
                } else if rendered.ends_with('\n') {
                    eprint!("{}", rendered);
                } else {
                    eprintln!("{}", rendered);
                }
            }
            BuildProgressEvent::Diagnostic(line) => {
                if let Some(ref pb) = progress_clone {
                    if pb.is_hidden() {
                        if line.ends_with('\n') {
                            eprint!("{}", line);
                        } else {
                            eprintln!("{}", line);
                        }
                    } else {
                        pb.println(line);
                    }
                } else if line.ends_with('\n') {
                    eprint!("{}", line);
                } else {
                    eprintln!("{}", line);
                }
            }
        }))
    });

    let build_res = RustAdapter::build(&opt);
    if let Some(ref pb) = progress {
        pb.finish_and_clear();
    }
    drop(term_guard);
    if std::env::var_os("MITTS_TIMINGS").is_some() || is_verbose {
        crate::core::metrics::print_timings(
            start.elapsed(),
            std::time::Duration::ZERO,
            start.elapsed(),
        );
    }

    match build_res {
        Ok((plan, result)) => {
            let dur = format!("{:.2}s", start.elapsed().as_secs_f64());
            if result.success {
                if opt.progress.is_none() && !result.stderr.is_empty() {
                    if result.stderr.ends_with('\n') {
                        eprint!("{}", result.stderr);
                    } else {
                        eprintln!("{}", result.stderr);
                    }
                }
                if args.quiet {
                    return 0;
                }
                Ui::stage_start("📎", &format!("Linted target [{}]", profile));
                if result.cached {
                    if result.action_id == "fast-lock-hit" {
                        Ui::stage_item(
                            true,
                            &Ui::badge_ac_hit(),
                            "Fast build lock verified: 0 project changes detected",
                        );
                        crate::cli::build_summary::print();
                        Ui::finish(profile, &dur, "Up-to-date (no-op)");
                    } else {
                        Ui::stage_item(
                            true,
                            &Ui::badge_ac_hit(),
                            &format!("Restored {} units from the cache", plan.actions.len()),
                        );
                        crate::cli::build_summary::print();
                        Ui::finish(profile, &dur, "100% cache hit, nothing linted");
                    }
                } else {
                    let outcome = crate::cli::build_summary::outcome("linted")
                        .unwrap_or_else(|| format!("{} units", plan.actions.len()));
                    Ui::stage_item(
                        true,
                        &Ui::badge_compile(),
                        &format!("{} units with clippy-driver: {outcome}", plan.actions.len()),
                    );
                    crate::cli::build_summary::print();
                    Ui::finish(profile, &dur, &format!("{outcome}, 0 errors"));
                }
            } else {
                // The progress callback already streamed the compiler's output; printing
                // it again here doubled every diagnostic on a failed lint.
                if opt.progress.is_none() && !result.stderr.is_empty() {
                    if result.stderr.ends_with('\n') {
                        eprint!("{}", result.stderr);
                    } else {
                        eprintln!("{}", result.stderr);
                    }
                }
                if !args.quiet {
                    Ui::stage_start("❌", &format!("Clippy check failed [{}]", profile));
                }
                render_compiler_diagnostics(&result.stderr, is_verbose);
                if !args.quiet {
                    Ui::finish_failed(profile, &dur, "clippy errors or warnings with -D warnings");
                }
            }
            result.exit_code
        }
        Err(err) => {
            Ui::report_error(&err);
            1
        }
    }
}
