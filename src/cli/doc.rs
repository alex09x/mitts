/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts doc` and `mitts rustdoc`: a check build gives every crate's metadata, then
//! rustdoc documents each library (and the selected packages' binaries) into
//! `target/doc`, as Cargo does, several crates at a time. A crate whose rustdoc command is
//! unchanged is not documented again.

use crate::adapter::rust::types::PlannedCompilationUnit;
use crate::adapter::rust::workspace_members::Member;
use crate::adapter::{BuildMode, RustAdapter, RustBuildOptions};
use anyhow::{bail, Result};
use clap::Args;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

mod browser;
mod crate_docs;
mod select;

#[derive(Args, Debug, Clone, Default)]
pub struct DocArgs {
    /// Opens the docs in a browser after the operation
    #[arg(long)]
    pub open: bool,

    #[command(flatten)]
    pub flags: super::build_flags::BuildFlags,

    /// Don't build documentation for dependencies
    #[arg(long)]
    pub no_deps: bool,

    /// Document private items
    #[arg(long)]
    pub document_private_items: bool,

    /// Package to document
    #[arg(short = 'p', long = "package", value_name = "SPEC", action = clap::ArgAction::Append)]
    pub packages: Vec<String>,

    /// Document all packages in the workspace
    #[arg(long, visible_alias = "all")]
    pub workspace: bool,

    /// Exclude packages from the build
    #[arg(long, value_name = "SPEC", action = clap::ArgAction::Append)]
    pub exclude: Vec<String>,

    /// Document only this package's library
    #[arg(long)]
    pub lib: bool,

    /// Document only the specified binary
    #[arg(long, value_name = "NAME", action = clap::ArgAction::Append)]
    pub bin: Vec<String>,

    /// Document all binaries
    #[arg(long)]
    pub bins: bool,

    /// Document only the specified example
    #[arg(long, value_name = "NAME", action = clap::ArgAction::Append)]
    pub example: Vec<String>,

    /// Document all examples
    #[arg(long)]
    pub examples: bool,

    /// Document only the specified test target (`mitts rustdoc`)
    #[arg(long, value_name = "NAME", action = clap::ArgAction::Append)]
    pub test: Vec<String>,

    /// Document all targets that have `test = true` set
    #[arg(long)]
    pub tests: bool,

    /// Document only the specified bench target
    #[arg(long, value_name = "NAME", action = clap::ArgAction::Append)]
    pub bench: Vec<String>,

    /// Document all targets that have `bench = true` set
    #[arg(long)]
    pub benches: bool,

    /// Document all targets
    #[arg(long)]
    pub all_targets: bool,

    /// The output type for the documentation: html, or json (needs a nightly rustdoc)
    #[arg(long, value_parser = ["html", "json"])]
    pub output_format: Option<String>,

    /// Space or comma separated list of features to activate
    #[arg(short = 'F', long, value_delimiter = ',', num_args = 1..)]
    pub features: Vec<String>,

    /// Activate all available features
    #[arg(long)]
    pub all_features: bool,

    /// Do not activate the `default` feature
    #[arg(long)]
    pub no_default_features: bool,

    /// Build for the target triple
    #[arg(long)]
    pub target: Option<String>,

    /// Directory for all generated artifacts
    #[arg(long)]
    pub target_dir: Option<PathBuf>,

    /// Build artifacts in release mode, with optimizations
    #[arg(short, long)]
    pub release: bool,

    /// Build artifacts with the specified profile
    #[arg(long, value_name = "PROFILE-NAME")]
    pub profile: Option<String>,

    /// Number of parallel jobs
    #[arg(short = 'j', long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    pub jobs: Option<u64>,

    /// Do not abort the build as soon as there is an error
    #[arg(long)]
    pub keep_going: bool,

    /// Path to Cargo.toml
    #[arg(long)]
    pub manifest_path: Option<PathBuf>,

    /// Directory for the shared artifact and action cache
    #[arg(long)]
    pub cache_dir: Option<PathBuf>,

    /// Require Cargo.lock is up to date
    #[arg(long)]
    pub locked: bool,

    /// Run without accessing the network
    #[arg(long)]
    pub offline: bool,

    /// Equivalent to specifying both --locked and --offline
    #[arg(long)]
    pub frozen: bool,

    /// Override a Cargo configuration value
    #[arg(long, action = clap::ArgAction::Append)]
    pub config: Vec<String>,

    /// Do not print Mitts log messages
    #[arg(short, long)]
    pub quiet: bool,

    /// Use verbose output
    #[arg(short, long, action = clap::ArgAction::Count)]
    pub verbose: u8,

    /// Error format: human, short, json (passed to the check build)
    #[arg(long, default_value_t = crate::cli::message_format::MessageFormat::Human, value_name = "FMT")]
    pub message_format: crate::cli::message_format::MessageFormat,

    /// Extra arguments for rustdoc (`mitts rustdoc` only)
    #[arg(last = true)]
    pub extra_args: Vec<String>,
}

pub fn handle_doc(args: &DocArgs) -> i32 {
    report(run(args, false))
}

pub fn handle_rustdoc(args: &DocArgs) -> i32 {
    report(run(args, true))
}

fn report(result: Result<i32>) -> i32 {
    match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error:#}");
            101
        }
    }
}

fn status(word: &str, message: &str) {
    eprintln!("{word:>12} {message}");
}

fn options(args: &DocArgs) -> RustBuildOptions {
    let mut opt = RustBuildOptions {
        manifest_path: super::manifest_discovery::discover_manifest(&args.manifest_path),
        package: args.packages.first().cloned(),
        packages: args.packages.iter().skip(1).cloned().collect(),
        release: args.release,
        target_dir: args.target_dir.clone(),
        features: args.features.clone(),
        no_default_features: args.no_default_features,
        all_features: args.all_features,
        cache_dir: args.cache_dir.clone(),
        target_triple: args.target.clone(),
        locked: args.locked,
        offline: args.offline,
        frozen: args.frozen,
        native: true,
        verbose: args.verbose,
        mode: BuildMode::Check,
        exclude: args.exclude.clone(),
        lib_only: args.lib,
        bin_targets: args.bin.clone(),
        all_bins: args.bins || args.all_targets,
        example_targets: args.example.clone(),
        all_examples: args.examples || args.all_targets,
        test_targets: args.test.clone(),
        all_tests: args.tests || args.all_targets,
        bench_targets: args.bench.clone(),
        all_benches: args.benches || args.all_targets,
        keep_going: args.keep_going,
        quiet: true,
        // rustdoc needs every crate's metadata path: a fast-lock hit reports none.
        fast_lock: Some(false),
        ..Default::default()
    };
    if args.workspace {
        opt.extra_args.push("--workspace".to_string());
    }
    opt
}

/// The directories of the packages the command is for.
fn selected_dirs(opt: &RustBuildOptions, whole_workspace: bool) -> Vec<PathBuf> {
    let Ok(workspace) = super::metadata::Workspace::around(&opt.manifest_path) else {
        return Vec::new();
    };
    let named: Vec<&str> = opt.selected_package_names().collect();
    let selected = |member: &Member| match named.is_empty() {
        _ if whole_workspace => true,
        true => workspace.default.contains(&member.name),
        false => named
            .iter()
            .any(|spec| super::package_specs::is_named(member, spec)),
    };
    let members = workspace.members.iter();
    members
        .filter(|member| !opt.exclude.contains(&member.name) && selected(member))
        .map(|member| member.dir.clone())
        .collect()
}

fn run(args: &DocArgs, single: bool) -> Result<i32> {
    let is_pattern = |spec: &String| super::package_specs::is_pattern(spec);
    if single && args.packages.iter().any(is_pattern) {
        bail!("glob patterns on package selection are not supported.");
    }
    crate::adapter::rust::cargo_config_cli::set(&args.config)?;
    let mut opt = options(args);
    super::manifest_discovery::select_workspace_member(&mut opt, args.workspace);
    if !args.names_targets() {
        opt.example_targets = select::documented_examples(&selected_dirs(&opt, args.workspace));
        // Naming an example leaves the binaries out of the plan.
        opt.all_bins = !opt.example_targets.is_empty();
    }
    if let Some(code) = super::profile_flag::apply_or_exit(&mut opt, args.profile.as_deref()) {
        return Ok(code);
    }
    if single && (args.workspace || args.packages.len() > 1) {
        bail!("`mitts rustdoc` documents one package; select it with -p");
    }
    opt.progress = Some(super::build_progress::compiler_output_only());
    let (plan, result) = RustAdapter::build(&opt)?;
    // The build has shown what failed.
    if !result.success {
        return Ok(result.exit_code.max(1));
    }
    let mut explain_opt = opt.clone();
    explain_opt.progress = None;
    let explanation = RustAdapter::explain_plan(&explain_opt)?;
    let rustdoc = crate::adapter::rust::compiler_resolve::resolve_rustdoc();
    let start_dir = opt
        .manifest_path
        .as_ref()
        .and_then(|m| m.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    // The target the plan built for: `--target`, else `CARGO_BUILD_TARGET` / `build.target`.
    let effective_target = crate::adapter::rust::key_flags::resolve_explicit_target(&opt);
    let flags_target = effective_target.clone().unwrap_or_default();
    let rustdocflags =
        crate::adapter::rust::cargo_config_tools::rustdocflags(&start_dir, &flags_target)?;

    let started = std::time::Instant::now();
    let docs =
        crate_docs::Rustdoc::new(args, single, &plan, rustdoc, rustdocflags, effective_target);
    std::fs::create_dir_all(docs.out.join(".mitts-stamps"))?;
    let linked = |unit: &PlannedCompilationUnit| docs.linked(unit);
    let units = select::selected(
        &explanation.units,
        args,
        (!args.no_deps && !single).then_some(&linked),
    );
    let failures = document_all(&docs, &units, &opt)?;
    if !failures.is_empty() {
        for failure in &failures {
            eprintln!("error: {failure:#}");
        }
        return Ok(101);
    }
    let generated: Vec<PathBuf> = units
        .iter()
        .filter(|unit| unit.is_primary)
        .map(|unit| docs.index(unit))
        .collect();
    if !args.quiet {
        let profile = crate::adapter::rust::profile::profile_name(opt.release);
        status(
            "Finished",
            &format!(
                "`{profile}` profile target(s) in {:.2}s",
                started.elapsed().as_secs_f64()
            ),
        );
        match generated.as_slice() {
            [] => {}
            [one] => status("Generated", &one.display().to_string()),
            [first, rest @ ..] => status(
                "Generated",
                &format!(
                    "{} and {} other file{}",
                    first.display(),
                    rest.len(),
                    if rest.len() == 1 { "" } else { "s" }
                ),
            ),
        }
    }
    if args.open {
        let Some(index) = generated.first() else {
            bail!("cannot open specified crate's documentation: no documentation generated");
        };
        browser::open(index, args.quiet);
    }
    Ok(0)
}

/// Runs rustdoc for the units, as many at a time as a build runs compilers, and gives the
/// failures. After one no other crate is begun, unless `--keep-going` asks for it.
fn document_all(
    docs: &crate_docs::Rustdoc<'_>,
    units: &[PlannedCompilationUnit],
    opt: &RustBuildOptions,
) -> Result<Vec<anyhow::Error>> {
    let jobs = crate::core::jobs::limit()?;
    let cache_root = crate::core::cache_root::resolve(opt.cache_dir.as_deref());
    let pool = crate::core::JobserverPool::acquire_or_create_lazy(&cache_root, jobs);
    let own_place = AtomicBool::new(true);
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    let show = |text: &str| {
        if !text.is_empty() {
            super::build_progress::print_above(None, text);
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..jobs.min(units.len()) {
            scope.spawn(|| loop {
                if !docs.args.keep_going && !failures.lock().unwrap().is_empty() {
                    break;
                }
                let Some(unit) = units.get(next.fetch_add(1, Ordering::Relaxed)) else {
                    break;
                };
                let done = pool
                    .acquire_place(&own_place)
                    .and_then(|_place| docs.document(unit, &show));
                if let Err(failure) = done {
                    failures.lock().unwrap().push(failure);
                }
            });
        }
    });
    Ok(failures.into_inner().unwrap())
}
