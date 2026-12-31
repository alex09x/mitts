/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use clap::{Args, Parser, Subcommand};
use std::ffi::OsString;
use std::path::PathBuf;

const MITTS_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("MITTS_GIT_SHA"), ")");

#[derive(Parser, Debug)]
#[command(name = "mitts")]
#[command(author = "Alexander Panasenko <alex@prod.codes>")]
#[command(version = MITTS_VERSION)]
#[command(
    about = "Rust-first build and package tooling with a shared artifact cache",
    after_help = "Toolchain:\n  mitts +TOOLCHAIN <COMMAND>  Use that rustup toolchain, like cargo +nightly (sets RUSTUP_TOOLCHAIN)\n  mitts -C DIR <COMMAND>      Run as if Mitts was started in DIR\n\nEnvironment Variables:\n  MITTS_JOBS=N          Limit concurrent native build units to a positive integer (-j/--jobs N overrides it)\n  MITTS_TIMINGS=1       Enable sub-millisecond phase timings and I/O metrics on stderr\n  MITTS_SLOW_UNITS=DURATION Report units still running after DURATION, with their command (default 5m; off = never; --slow-units wins)\n  MITTS_LINK_TIMING=0   Do not measure link times (Mitts otherwise runs the cc-style linker driver for rustc)\n  MITTS_NO_REFLINK=1    Disable CoW reflink (FICLONE/clonefile) to force byte copying\n  MITTS_NO_HARDLINK=1   Disable intra-workspace zero-copy hardlinks\n  MITTS_VERIFY_RESTORE=1 Re-hash every cache object before restoring it\n  MITTS_CACHE_IO_BUDGET=N Cache readers allowed at once (0 = unbounded; default 1 on macOS)\n  MITTS_STORE_HARDLINKS=0|1 Store objects reach target/ by reflink, else read-only hardlink (default); 0 = copy instead, 1 = always link\n  MITTS_GIT=<path>      git binary used to clone git dependencies (default: git on PATH)\n  MITTS_INDEX_TTL_SECS=N  How long cached sparse-index entries are trusted when online (default 900)\n  MITTS_NET_RETRY=N     Retries of a registry request after a network error, 408, 429 or 5xx, after 1, 3 and 5 s (default 3; 0 = none)\n  MITTS_FAST_LOCK=0|1   Fast build lock with an explicit --cache-dir (default: on only for the default cache root)"
)]
pub struct Cli {
    /// Coloring of Mitts' output: auto, always or never (default: CARGO_TERM_COLOR, else auto)
    #[arg(long, global = true, value_name = "WHEN")]
    pub color: Option<color::ColorWhen>,

    /// Unstable Cargo flags: `-Z unstable-options` is accepted; rustc's -Z flags go in RUSTFLAGS
    #[arg(short = 'Z', global = true, value_name = "FLAG", action = clap::ArgAction::Append)]
    pub unstable: Vec<String>,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Any other NAME runs `cargo-NAME` from $CARGO_HOME/bin or PATH, as Cargo does
    #[command(external_subcommand)]
    External(Vec<OsString>),

    /// Compile the local package and its dependencies into the isolated Mitts target
    #[command(
        after_help = "Use -j N, or set MITTS_JOBS=N, to limit concurrent native build units. N must be a positive integer; the flag wins over the variable."
    )]
    Build(BuildArgs),

    /// Run native rustc queries for the selected package target
    Rustc(rustc::RustcArgs),

    /// Check a package to catch errors without producing binary artifacts
    #[command(
        after_help = "Use -j N, or set MITTS_JOBS=N, to limit concurrent native build units. N must be a positive integer; the flag wins over the variable."
    )]
    Check(CheckArgs),

    /// Run Clippy lints over local packages in the workspace
    #[command(
        after_help = "Use -j N, or set MITTS_JOBS=N, to limit concurrent native build units. N must be a positive integer; the flag wins over the variable."
    )]
    Clippy(ClippyArgs),

    /// Format Rust source files in the workspace using rustfmt
    Fmt(FmtArgs),

    /// Compile and run the benchmark targets of a package in the bench profile
    #[command(
        after_help = "Builds [[bench]] and benches/ targets with the release profile plus [profile.bench] and runs each with `--bench` (a libtest or harness = false benchmark such as Criterion measures instead of testing). Select targets with --bench NAME; BENCHNAME and arguments after `--` go to the benchmark binaries. Library and binary unit tests and documentation tests are not run. Use -j N, or set MITTS_JOBS=N, to limit concurrent native build units."
    )]
    Bench(BenchArgs),

    /// Execute unit and integration tests of a package
    #[command(
        after_help = "Use -j N, or set MITTS_JOBS=N, to limit concurrent native build units. N must be a positive integer; the flag wins over the variable."
    )]
    Test(TestArgs),

    /// Generate code coverage using LLVM source-based coverage tools
    Coverage(CoverageArgs),

    /// Cargo-compatible llvm-cov wrapper command
    LlvmCov(CoverageArgs),

    /// Run a binary of the local package
    Run(RunArgs),

    /// Explain the effective build plan, compilation units, and cache eligibility
    Explain(ExplainArgs),

    /// Print a target-filtered package and dependency graph as JSON
    #[command(
        after_help = "Format 1 includes packages, workspace members, resolve.root, resolve.nodes, dependency kinds, and selected features. The graph describes active native build units for the requested platform and features."
    )]
    Metadata(MetadataArgs),

    /// Fetch dependencies into the global source store
    Fetch(FetchArgs),

    /// Create a source package archive
    #[command(
        after_help = "Git packages currently require a clean repository with the package at its root. Include/exclude patterns are supported; include can select ignored files. Nested workspace packages and symlinked directories are not yet supported.\n\nExamples:\n  mitts package --locked\n  mitts package --offline --cache-dir /path/to/cache\n  mitts package --no-verify"
    )]
    Package(PackageArgs),

    /// Publish a source package to crates.io
    #[command(
        after_help = "Publishes to crates.io using CARGO_REGISTRY_TOKEN. The default operation creates and verifies a package; --archive accepts a previously prepared archive.\n\nExamples:\n  mitts publish --dry-run\n  mitts publish --locked\n  mitts publish --archive target/package/name-version.crate"
    )]
    Publish(PublishArgs),

    /// Prune old or unreferenced CAS objects according to storage quotas
    Gc(GcArgs),

    /// Remove generated artifacts and fast build lock for the workspace
    Clean(CleanArgs),

    /// Build CMake C/C++ projects with the shared cache (experimental, Linux)
    Cmake(cmake::CmakeArgs),

    /// Create a new Cargo package
    New(project_new::NewArgs),

    /// Create a new Cargo package in an existing directory
    Init(project_new::NewArgs),

    /// Print a JSON representation of a Cargo.toml file's location
    LocateProject(project_info::LocateProjectArgs),

    /// Print a fully qualified package specification
    Pkgid(project_info::PkgidArgs),

    /// Show version information
    Version(project_info::VersionArgs),

    /// Put a `cargo` that runs Mitts into a directory to place ahead of Cargo on PATH
    Shim(cargo_shim::ShimArgs),

    /// Generate the lockfile for a package
    GenerateLockfile(lock_cmds::GenerateLockfileArgs),

    /// Update dependencies as recorded in the local lock file
    Update(lock_cmds::UpdateArgs),

    /// Display a tree visualization of a dependency graph
    #[command(version = MITTS_VERSION, display_name = "mitts")]
    Tree(tree::TreeArgs),

    /// Add dependencies to a Cargo.toml manifest file
    Add(manifest_edit::AddArgs),

    /// Remove dependencies from a Cargo.toml manifest file
    #[command(visible_alias = "rm")]
    Remove(manifest_edit::RemoveArgs),

    /// Build a package's documentation
    #[command(visible_alias = "d")]
    Doc(doc::DocArgs),

    /// Build a package's documentation, using specified custom flags
    Rustdoc(doc::DocArgs),

    /// Automatically fix lint warnings reported by rustc
    Fix(fix::FixArgs),

    /// Vendor all dependencies for a project locally
    Vendor(vendor::VendorArgs),

    /// Search packages in the registry
    Search(registry_cmds::SearchArgs),

    /// Display information about a package
    Info(registry_cmds::InfoArgs),

    /// Log in to a registry
    Login(registry_cmds::LoginArgs),

    /// Remove an API token from the registry locally
    Logout(registry_cmds::LogoutArgs),

    /// Manage the owners of a crate on the registry
    Owner(registry_cmds::OwnerArgs),

    /// Remove a pushed crate from the index
    Yank(registry_cmds::YankArgs),

    /// Install a Rust binary
    Install(install::InstallArgs),

    /// Remove a Rust binary
    Uninstall(install::UninstallArgs),

    /// Generate and display various kinds of reports
    Report(future_incompat::ReportArgs),
}

/// `mitts 0.4.0 (<commit>)`, as `--version` prints it.
pub fn version_string() -> &'static str {
    MITTS_VERSION
}

#[derive(Args, Debug, Clone, Default)]
pub struct CleanArgs {
    /// Path to Cargo.toml
    #[arg(long)]
    pub manifest_path: Option<PathBuf>,

    /// Directory for all generated artifacts
    #[arg(long)]
    pub target_dir: Option<PathBuf>,

    /// Clean release artifacts only
    #[arg(short, long)]
    pub release: bool,

    /// Clean the shared global artifact and action cache as well
    #[arg(long)]
    pub cache: bool,

    /// Directory for the shared artifact and action cache
    #[arg(long)]
    pub cache_dir: Option<PathBuf>,

    /// Package to clean artifacts for (repeatable)
    #[arg(short = 'p', long = "package", value_name = "SPEC", action = clap::ArgAction::Append)]
    pub packages: Vec<String>,

    /// Clean artifacts of the workspace members only
    #[arg(long)]
    pub workspace: bool,

    /// Whether or not to clean just the documentation directory
    #[arg(long)]
    pub doc: bool,

    /// Display what would be deleted without deleting anything
    #[arg(short = 'n', long)]
    pub dry_run: bool,

    /// Clean artifacts of the specified profile
    #[arg(long, value_name = "PROFILE-NAME", conflicts_with = "release")]
    pub profile: Option<String>,

    /// Target triple to clean output for
    #[arg(long)]
    pub target: Option<String>,

    /// Do not print Mitts log messages
    #[arg(short, long)]
    pub quiet: bool,

    /// Use verbose output
    #[arg(short, long, action = clap::ArgAction::Count)]
    pub verbose: u8,

    /// Require Cargo.lock is up to date (accepted for Cargo compatibility)
    #[arg(long)]
    pub locked: bool,

    /// Run without accessing the network (accepted for Cargo compatibility)
    #[arg(long)]
    pub offline: bool,

    /// Equivalent to specifying both --locked and --offline
    #[arg(long)]
    pub frozen: bool,
}

impl Commands {
    /// The options of a command that compiles (`--timings`, `--slow-units`, ...); `None` for
    /// the others, which do not take them.
    pub fn build_flags(&self) -> Option<&build_flags::BuildFlags> {
        Some(match self {
            Commands::Build(args) => &args.flags,
            Commands::Rustc(args) => &args.build_args.flags,
            Commands::Check(args) => &args.flags,
            Commands::Clippy(args) => &args.flags,
            Commands::Test(args) => &args.flags,
            Commands::Bench(args) => &args.flags,
            Commands::Coverage(args) | Commands::LlvmCov(args) => &args.flags,
            Commands::Run(args) => &args.build_args.flags,
            Commands::Doc(args) | Commands::Rustdoc(args) => &args.flags,
            Commands::Fix(args) => &args.flags,
            Commands::Install(args) => &args.flags,
            _ => return None,
        })
    }

    /// `--ignore-rust-version`: an option of the commands that compile and of the ones that
    /// resolve new lock entries (`update`, `generate-lockfile`, `add`), as in Cargo.
    pub fn ignore_rust_version(&self) -> bool {
        match self {
            Commands::Update(args) => args.common.ignore_rust_version,
            Commands::GenerateLockfile(args) => args.ignore_rust_version,
            Commands::Add(args) => args.ignore_rust_version,
            _ => self.build_flags().is_some_and(|f| f.ignore_rust_version),
        }
    }

    /// The `-j/--jobs` value, for the commands that take one and when it was given.
    pub fn jobs(&self) -> Option<usize> {
        let jobs = match self {
            Commands::Build(args) => args.jobs,
            Commands::Rustc(args) => args.build_args.jobs,
            Commands::Check(args) => args.jobs,
            Commands::Clippy(args) => args.jobs,
            Commands::Test(args) => args.jobs,
            Commands::Bench(args) => args.jobs,
            Commands::Coverage(args) | Commands::LlvmCov(args) => args.jobs,
            Commands::Run(args) => args.build_args.jobs,
            Commands::Doc(args) | Commands::Rustdoc(args) => args.jobs,
            Commands::Cmake(args) => match &args.command {
                cmake::CmakeCommand::Build(build) => build.jobs,
                cmake::CmakeCommand::Ninja { .. } => None,
            },
            _ => None,
        };
        jobs.and_then(|n| usize::try_from(n).ok())
    }

    /// How many times `-v` was given to a command that takes it.
    pub fn verbose(&self) -> u8 {
        match self {
            Commands::Build(args) => args.verbose,
            Commands::Rustc(args) => args.build_args.verbose,
            Commands::Check(args) => args.verbose,
            Commands::Clippy(args) => args.verbose,
            Commands::Test(args) => args.verbose,
            Commands::Bench(args) => args.verbose,
            Commands::Coverage(args) | Commands::LlvmCov(args) => args.verbose,
            Commands::Run(args) => args.build_args.verbose,
            Commands::Doc(args) | Commands::Rustdoc(args) => args.verbose,
            _ => 0,
        }
    }

    /// For the commands that build with the shared cache: their `--cache-dir` (`Some(None)`
    /// when the default cache is used). `None` for the others.
    pub fn cache_use(&self) -> Option<Option<PathBuf>> {
        match self {
            Commands::Build(args) => Some(args.cache_dir.clone()),
            Commands::Rustc(args) => Some(args.build_args.cache_dir.clone()),
            Commands::Check(args) => Some(args.cache_dir.clone()),
            Commands::Clippy(args) => Some(args.cache_dir.clone()),
            Commands::Test(args) => Some(args.cache_dir.clone()),
            Commands::Bench(args) => Some(args.cache_dir.clone()),
            Commands::Coverage(args) | Commands::LlvmCov(args) => Some(args.cache_dir.clone()),
            Commands::Run(args) => Some(args.build_args.cache_dir.clone()),
            Commands::Doc(args) | Commands::Rustdoc(args) => Some(args.cache_dir.clone()),
            Commands::Cmake(args) => match &args.command {
                cmake::CmakeCommand::Build(build) if !build.no_cache => {
                    Some(build.cache_dir.clone())
                }
                _ => None,
            },
            _ => None,
        }
    }
}

#[derive(Args, Debug, Clone, Default)]
pub struct BuildArgs {
    /// Path to Cargo.toml
    #[arg(long)]
    pub manifest_path: Option<PathBuf>,

    #[command(flatten)]
    pub flags: build_flags::BuildFlags,

    /// Select the experimental linker for native Linux x86-64 or Apple Silicon executables
    #[arg(long, value_enum)]
    pub linker: Option<build_flags::Linker>,

    /// Limit concurrent native build units (same as MITTS_JOBS; the flag wins)
    #[arg(short = 'j', long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    pub jobs: Option<u64>,

    /// Package to build
    #[arg(skip)]
    pub package: Option<String>,

    /// Packages to build (repeat for multiple packages)
    #[arg(short = 'p', long = "package", action = clap::ArgAction::Append)]
    pub packages: Vec<String>,

    /// Build artifacts in release mode, with optimizations
    #[arg(short, long)]
    pub release: bool,

    /// Build with the named profile (dev, release, test, bench or a [profile.NAME] with inherits)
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

    /// Require an existing compatible Cargo.lock; do not resolve or write one.
    #[arg(long)]
    pub locked: bool,

    /// Do not use the network to resolve dependencies; use only local sources.
    #[arg(long)]
    pub offline: bool,

    /// Require a compatible Cargo.lock and use only locally available sources.
    #[arg(long)]
    pub frozen: bool,

    /// Select target triple; outputs go under target/<triple>
    #[arg(long)]
    pub target: Option<String>,

    /// Build a named example target (repeatable; output under target/<profile>/examples)
    #[arg(long = "example", action = clap::ArgAction::Append)]
    pub example: Vec<String>,

    /// Build all example targets
    #[arg(long)]
    pub examples: bool,

    /// Build the named benchmark target (repeatable)
    #[arg(long = "bench", value_name = "NAME", action = clap::ArgAction::Append)]
    pub bench: Vec<String>,

    /// Build all benchmark targets
    #[arg(long)]
    pub benches: bool,

    /// Do not stop at the first failed unit: skip what depends on it, build the rest, fail at the end
    #[arg(long)]
    pub keep_going: bool,

    /// Suppress Mitts progress and success summaries; keep errors and program output
    #[arg(short, long)]
    pub quiet: bool,

    /// Diagnostic output format: human, short, json, or Cargo json-* variants
    #[arg(long, default_value_t = crate::cli::message_format::MessageFormat::Human, value_name = "FMT")]
    pub message_format: crate::cli::message_format::MessageFormat,

    /// Override library crate types (for example, staticlib; use with --lib)
    #[arg(long = "crate-type", action = clap::ArgAction::Append)]
    pub crate_types: Vec<String>,

    /// Keep the fast build lock active with an explicit cache directory (API only)
    #[arg(skip)]
    pub fast_lock: Option<bool>,

    /// Force native rustc DAG compilation (zero intermediate target bloat)
    #[arg(long)]
    pub native: bool,

    /// Force fallback to Cargo execution engine
    #[arg(long)]
    pub cargo: bool,

    /// -v: every rustc command, cache hits, compiler path, slowest units; -vv: also their environment and build-script output
    #[arg(short, long, action = clap::ArgAction::Count)]
    pub verbose: u8,

    /// Override a Cargo configuration value: TOML KEY=VALUE (e.g. build.jobs=2) or a TOML file
    #[arg(long, action = clap::ArgAction::Append)]
    pub config: Vec<String>,

    /// Exclude packages from being built
    #[arg(long, value_name = "SPEC", action = clap::ArgAction::Append)]
    pub exclude: Vec<String>,

    /// Build the named binary target (repeatable; combines with other target selectors)
    #[arg(long = "bin", action = clap::ArgAction::Append)]
    pub bin: Vec<String>,

    /// Build all binary targets
    #[arg(long)]
    pub bins: bool,

    /// Build only this package's library
    #[arg(long)]
    pub lib: bool,

    /// Build all packages in the workspace
    #[arg(long, visible_alias = "all")]
    pub workspace: bool,

    /// Build the named test target without running it (repeatable)
    #[arg(long = "test", value_name = "NAME", action = clap::ArgAction::Append)]
    pub test: Vec<String>,

    /// Build all test targets without running them
    #[arg(long)]
    pub tests: bool,

    /// Build all targets: lib, bins, tests, benches and examples
    #[arg(long)]
    pub all_targets: bool,

    /// Copy final artifacts to this directory (unstable in Cargo: needs -Z unstable-options)
    #[arg(long, visible_alias = "out-dir", value_name = "PATH")]
    pub artifact_dir: Option<PathBuf>,

    /// Additional arguments passed to the underlying builder
    #[arg(last = true)]
    pub extra_args: Vec<String>,
}

#[derive(Args, Debug, Clone, Default)]
pub struct RunArgs {
    #[command(flatten)]
    pub build_args: BuildArgs,

    /// Arguments for the binary
    #[arg(skip)]
    pub trailing_args: Vec<String>,
}

#[derive(Args, Debug, Clone, Default)]
pub struct ExplainArgs {
    /// Path to Cargo.toml
    #[arg(long)]
    pub manifest_path: Option<PathBuf>,

    /// Package to explain
    #[arg(skip)]
    pub package: Option<String>,
    /// Packages to explain (repeat for multiple packages)
    #[arg(short = 'p', long = "package", action = clap::ArgAction::Append)]
    pub packages: Vec<String>,

    /// Check release mode profile
    #[arg(short, long)]
    pub release: bool,

    /// Space or comma separated list of features to activate
    #[arg(short = 'F', long, value_delimiter = ',', num_args = 1..)]
    pub features: Vec<String>,

    /// Do not activate the `default` feature
    #[arg(long)]
    pub no_default_features: bool,

    /// Activate all available features
    #[arg(long)]
    pub all_features: bool,

    /// Directory for the shared artifact and action cache
    #[arg(long)]
    pub cache_dir: Option<PathBuf>,

    /// Output explanation in JSON format
    #[arg(long)]
    pub json: bool,

    /// Write derived compilation unit ActionKeys (JSON) to a file
    #[arg(long, value_name = "FILE")]
    pub keys: Option<PathBuf>,

    /// Save each unit's cache key with the features, flags, sources and dependencies it comes from
    #[arg(long, value_name = "FILE")]
    pub snapshot: Option<PathBuf>,

    /// Compare with a saved --snapshot: which units keep their key and why the others changed
    #[arg(long, value_name = "FILE")]
    pub compare: Option<PathBuf>,
}

#[derive(Args, Debug, Clone, Default)]
pub struct MetadataArgs {
    /// Path to Cargo.toml
    #[arg(long)]
    pub manifest_path: Option<PathBuf>,

    /// Package whose dependency graph should be selected
    #[arg(short, long)]
    pub package: Option<String>,

    /// Space or comma separated list of features to activate
    #[arg(short = 'F', long, value_delimiter = ',', num_args = 1..)]
    pub features: Vec<String>,

    /// Do not activate the `default` feature
    #[arg(long)]
    pub no_default_features: bool,

    /// Activate all available features
    #[arg(long)]
    pub all_features: bool,

    /// Filter dependencies for a target triple
    #[arg(long)]
    pub filter_platform: Option<String>,

    /// Require an existing compatible Cargo.lock
    #[arg(long)]
    pub locked: bool,

    /// Resolve using local index and source data only
    #[arg(long)]
    pub offline: bool,

    /// Combine locked and offline resolution
    #[arg(long)]
    pub frozen: bool,

    /// Metadata JSON format version
    #[arg(long, default_value_t = 1)]
    pub format_version: u32,

    /// Directory for the shared artifact and source cache
    #[arg(long)]
    pub cache_dir: Option<PathBuf>,

    /// Output information only about the workspace members and don't fetch dependencies
    #[arg(long)]
    pub no_deps: bool,

    /// Do not print Mitts log messages
    #[arg(short, long)]
    pub quiet: bool,

    /// Use verbose output
    #[arg(short, long, action = clap::ArgAction::Count)]
    pub verbose: u8,
}

#[derive(Args, Debug, Clone, Default)]
pub struct FetchArgs {
    /// Path to Cargo.toml
    #[arg(long)]
    pub manifest_path: Option<PathBuf>,

    /// Directory for the global source store
    #[arg(long)]
    pub cache_dir: Option<PathBuf>,

    /// Run in offline mode without network access
    #[arg(long)]
    pub offline: bool,

    /// Require Cargo.lock and cache to be up to date
    #[arg(long)]
    pub locked: bool,

    /// Require Cargo.lock to be unchanged
    #[arg(long)]
    pub frozen: bool,

    /// Fetch only what a build for this target triple uses (repeatable); without it,
    /// every package in Cargo.lock
    #[arg(long, action = clap::ArgAction::Append)]
    pub target: Vec<String>,

    /// Do not print Mitts log messages
    #[arg(short, long)]
    pub quiet: bool,

    /// Use verbose output
    #[arg(short, long, action = clap::ArgAction::Count)]
    pub verbose: u8,
}

#[derive(Args, Debug, Clone, Default)]
pub struct GcArgs {
    /// Directory for the shared artifact and action cache
    #[arg(long)]
    pub cache_dir: Option<PathBuf>,

    /// Maximum cache size in bytes (old test/binary versions first, then least recently used)
    #[arg(long)]
    pub max_bytes: Option<u64>,

    /// Prune CAS objects older than specified seconds
    #[arg(long)]
    pub max_age_secs: Option<u64>,
}

pub mod argv_config;
pub mod bench;
pub mod build;
pub mod build_flags;
pub mod build_progress;
pub mod build_summary;
pub mod cache_dir_arg;
pub mod cargo_shim;
pub mod check;
pub mod child_args;
pub mod clippy;
pub mod cmake;
pub mod color;
pub mod coverage;
pub mod coverage_report;
pub mod coverage_tools;
pub mod coverage_types;
pub mod doc;
pub mod explain_compare;
pub mod external;
pub mod fix;
pub mod fmt;
pub mod future_incompat;
pub mod git_status;
pub mod handlers;
pub mod highlight;
pub mod install;
pub mod lock_cmds;
pub mod manifest_discovery;
pub mod manifest_edit;
pub mod message_format;
pub mod metadata;
mod metadata_deps;
mod metadata_inherit;
mod package;
mod package_archive;
mod package_directory;
mod package_external;
mod package_inherit;
mod package_lock;
mod package_manifest;
mod package_patterns;
mod package_siblings;
mod package_specs;
mod package_targets;
mod package_verify;
pub mod profile_flag;
pub mod progress_when;
pub mod project_info;
pub mod project_new;
pub mod registry_api;
pub mod registry_cmds;
mod registry_metadata;
mod registry_protocol;
mod registry_upload;
pub mod run;
pub mod rustc;
pub mod term_progress;
pub mod terminal;
pub mod test;
pub mod test_doctest;
pub mod test_parallel;
pub mod test_runner;
pub mod tree;
pub mod tree_features;
pub mod tree_graph;
pub mod ui;
pub mod vendor;

pub use bench::{handle_bench, BenchArgs};
pub use build::handle_build;
pub use check::{handle_check, CheckArgs};
pub use clippy::{handle_clippy, ClippyArgs};
pub use coverage::{handle_coverage, CoverageArgs};
pub use fmt::{handle_fmt, FmtArgs};
pub use handlers::{handle_clean, handle_explain, handle_fetch, handle_gc};
pub use metadata::handle_metadata;
pub use package::{handle_package, handle_publish, PackageArgs, PublishArgs};
pub use run::handle_run;
pub use rustc::handle_rustc;
pub use terminal::TerminalGuard;
pub use test::{handle_test, TestArgs};
pub use ui::Ui;
