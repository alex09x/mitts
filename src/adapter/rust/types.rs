/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::core::action::ToolchainInfo;
use miette::Diagnostic;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Compiler marker arguments that distinguish diagnostic output formats in the action cache.
pub const JSON_DIAGNOSTICS_ARG: &str = "--error-format=json";
pub const SHORT_DIAGNOSTICS_ARG: &str = "--error-format=short";
pub const JSON_DIAG_SHORT_ARG: &str = "--json=diagnostic-short";
pub const JSON_DIAG_ANSI_ARG: &str = "--json=diagnostic-rendered-ansi";

/// Compiler diagnostic encoding requested by `--message-format`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DiagnosticFormat {
    #[default]
    Human,
    Short,
    Json,
    JsonShort,
    JsonAnsi,
}

impl DiagnosticFormat {
    pub fn is_json(self) -> bool {
        matches!(self, Self::Json | Self::JsonShort | Self::JsonAnsi)
    }
}

#[derive(Debug, Clone, thiserror::Error, Diagnostic)]
pub enum RustAdapterError {
    #[error("Manifest not found at {0}")]
    #[diagnostic(
        code(mitts::rust::manifest_not_found),
        help(
            "Ensure Cargo.toml exists at the specified path or run from a valid project directory."
        )
    )]
    ManifestNotFound(PathBuf),

    #[error("Unsupported build option: {0}")]
    #[diagnostic(
        code(mitts::rust::unsupported_option),
        help("Run 'mitts build --help' to see supported options.")
    )]
    UnsupportedOption(String),

    #[error("Cargo execution failed with exit code {0}")]
    #[diagnostic(
        code(mitts::rust::cargo_failed),
        help("Check the compiler diagnostic output above for details.")
    )]
    CargoFailed(i32),

    #[error("Metadata or compiler query failed: {0}")]
    #[diagnostic(
        code(mitts::rust::metadata_failed),
        help(
            "Ensure the Rust toolchain is installed and reachable. If the message names a dependency, \
             check that Cargo.toml and Cargo.lock agree."
        )
    )]
    MetadataFailed(String),
}

/// In [`PlannedCompilationUnit::cache_eligibility`] of a unit with `env!(concat!(..))` and the
/// like: which variables it reads is known when rustc has compiled it.
pub const COMPUTED_ENV: &str = "the name of an env!/option_env! variable is computed";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlannedCompilationUnit {
    #[serde(default)]
    pub package_id: String,
    pub package_name: String,
    pub version: String,
    pub target_name: String,
    pub kind: String,
    pub src_path: PathBuf,
    #[serde(default)]
    pub manifest_path: PathBuf,
    pub cache_eligibility: String,
    #[serde(default)]
    pub is_workspace: bool,
    #[serde(default)]
    pub is_primary: bool,
    #[serde(default)]
    pub env_vars: Vec<String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
    #[serde(default)]
    pub edition: Option<String>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub for_host: bool,
    #[serde(default)]
    pub workspace_root: Option<PathBuf>,
    /// Built with `-C linker-plugin-lto`: every consumer runs LTO, so object code would be
    /// thrown away (see `lto_plan`).
    #[serde(default)]
    pub lto_bitcode_only: bool,
    /// Part of the standard library built by `-Z build-std` (see `build_std`). Its id
    /// carries `std-` before the kind, so a crates.io package the library uses (`libc`)
    /// never shares an id with the project's own copy of it.
    #[serde(default)]
    pub is_std: bool,
    /// Set for unit tests, whose `target_name` is one Mitts gives them (see `crate_names`),
    /// and for examples and benchmarks compiled as tests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tested: Option<Tested>,
    /// In a plan of `mitts rustc`: needed by the selected target, which alone gets the extra
    /// arguments.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub only_linked: bool,
    /// `mitts test` compiles the unit otherwise than `mitts build` (see `test_compile`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tested_otherwise: bool,
    /// The crate types of an example that is a library (see `library_example`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub library_example: Vec<String>,
}

/// What a test executable that is no integration test belongs to: the unit tests of a library
/// or binary, by its name in the manifest, or an example or a benchmark.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tested {
    Library(String),
    Binary(String),
    Example,
    Bench,
}

impl PlannedCompilationUnit {
    pub fn unit_id(&self) -> String {
        let std = if self.is_std { "std-" } else { "" };
        if self.for_host {
            format!(
                "{}::{std}{}:{}:host",
                self.package_id, self.kind, self.target_name
            )
        } else {
            format!(
                "{}::{std}{}:{}",
                self.package_id, self.kind, self.target_name
            )
        }
    }

    /// Whether the unit was asked for, not only needed by one that was.
    pub fn is_primary_target(&self) -> bool {
        self.is_primary
            && !self.only_linked
            && (!self.for_host
                || matches!(
                    self.kind.as_str(),
                    "proc-macro" | "custom-build" | "build-script"
                ))
    }

    /// The mode the unit is keyed and compiled in: for `clippy`, rustc compiles a unit that is
    /// only a dependency exactly as for `check`, and for `test` it compiles a unit as for
    /// `build` unless the profiles differ.
    pub fn effective_mode(&self, mode: BuildMode) -> BuildMode {
        match mode {
            BuildMode::Clippy if !self.is_primary_target() => BuildMode::Check,
            BuildMode::Test if !self.tested_otherwise => BuildMode::Build,
            _ => mode,
        }
    }

    /// Whether `unit_id` names a unit of the standard library built by `-Z build-std`.
    pub fn is_std_id(unit_id: &str) -> bool {
        unit_id
            .split("::")
            .nth(1)
            .is_some_and(|rest| rest.starts_with("std-"))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EffectivePlanExplanation {
    pub manifest_path: PathBuf,
    pub target_directory: PathBuf,
    pub profile: String,
    pub toolchain: ToolchainInfo,
    pub units: Vec<PlannedCompilationUnit>,
    /// Runtime-only input snapshot, omitted from the plan's wire format.
    #[serde(skip)]
    pub manifest_snapshot: super::manifest_snapshot::ManifestSnapshot,
}

#[derive(Clone)]
pub struct BuildProgressCallback(pub std::sync::Arc<dyn Fn(BuildProgressEvent) + Send + Sync>);

impl std::fmt::Debug for BuildProgressCallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BuildProgressCallback")
    }
}

#[derive(Debug, Clone)]
pub enum BuildProgressEvent {
    InitTotal {
        total: usize,
        cached: usize,
    },
    Compiling(String),
    /// The processes running now with their times (`• melodia_ui 11m02s, zbus 3s`), for
    /// the progress line only.
    Running(String),
    UnitFinished,
    /// A unit failed; the progress shown to the terminal turns to the error state.
    UnitFailed,
    CompilerMessage(String),
    Diagnostic(String),
    /// What a compiler wrote to its stdout, which is where it goes.
    CompilerStdout(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BuildMode {
    #[default]
    Build,
    Check,
    Clippy,
    Test,
}

#[derive(Debug, Clone, Default)]
pub struct RustBuildOptions {
    pub manifest_path: Option<PathBuf>,
    pub package: Option<String>,
    /// Additional package selectors, resolved together with `package` in one graph.
    pub packages: Vec<String>,
    /// The versions `-p name@version` asked for, by name. `package`/`packages` hold names
    /// only once `with_package_specs_split` ran: code across the planner compares them with
    /// package names, and `tokio@1.43.0` matched none (tokio-util lost every dependency).
    pub package_versions: Vec<(String, String)>,
    /// `release` profile, or for a custom profile: whether it derives from `release`.
    pub release: bool,
    /// A custom profile (`--profile NAME`, not `dev` / `release`); its outputs go to
    /// `target/NAME`. One run builds one profile (see `profile::custom`).
    pub profile: Option<String>,
    pub target_dir: Option<PathBuf>,
    pub features: Vec<String>,
    pub no_default_features: bool,
    pub all_features: bool,
    pub extra_args: Vec<String>,
    pub no_cache: bool,
    pub cache_dir: Option<PathBuf>,
    pub offline: bool,
    pub locked: bool,
    pub frozen: bool,
    pub example_targets: Vec<String>,
    pub target_triple: Option<String>,
    /// `mitts rustc`: `extra_args` and `crate_types` are for the one target that is selected.
    pub for_one_target: bool,
    pub crate_types: Vec<String>,
    pub quiet: bool,
    /// Ask rustc for JSON diagnostics and report them as Cargo-shaped records
    /// (`mitts check|clippy --message-format=json`). Part of the action key.
    pub json_diagnostics: bool,
    /// Compiler diagnostic encoding selected by `--message-format`. Part of the action key.
    pub diagnostic_format: DiagnosticFormat,
    /// Whether the fast build lock may answer a no-op build. `None` keeps it active only
    /// for the default store; `Some(true)` keeps it active with an explicit `cache_dir` too.
    pub fast_lock: Option<bool>,
    pub native: bool,
    pub cargo: bool,
    pub verbose: u8,
    pub mode: BuildMode,
    pub progress: Option<BuildProgressCallback>,
    pub start_dir: Option<PathBuf>,
    pub test_targets: Vec<String>,
    pub all_tests: bool,
    pub all_benches: bool,
    /// Benchmark targets selected by name (`mitts bench --bench NAME`).
    pub bench_targets: Vec<String>,
    pub all_examples: bool,
    pub bin_targets: Vec<String>,
    pub all_bins: bool,
    pub lib_only: bool,
    pub doc_only: bool,
    /// Set on the doctest planner's own plan of the library and its unit tests: the plain
    /// library stays a root under `lib_only` there, since doctests link it. Never from the CLI.
    pub doctest_plan: bool,
    pub exclude: Vec<String>,
    /// `--keep-going`: a failed unit skips only the units that depend on it; the rest still runs
    /// and the build fails at the end. Not part of any key: it does not change what a unit produces.
    pub keep_going: bool,
    /// The plan is only inspected (`metadata`, `tree`, `explain`), nothing is compiled:
    /// `package.rust-version` is not enforced, as in Cargo.
    pub inspect_only: bool,
    /// `mitts test --examples` and `--all-targets` run every example harness.
    /// `--tests` alone selects only examples with `test = true`.
    pub test_all_examples: bool,
    /// Store the project's own crates in the shared cache instead of the target's store
    /// (`member_store`); `MITTS_SHARE_WORKSPACE_CRATES=1` sets it for every command.
    pub share_workspace_crates: bool,
    /// The staged experimental linker selected for this build's executables.
    pub native_linker: Option<std::sync::Arc<super::native_linker::NativeLinker>>,
}

impl RustBuildOptions {
    /// These options with every `-p name@version` split: the name in `package`/`packages`,
    /// the version in `package_versions`. Idempotent.
    pub fn with_package_specs_split(&self) -> RustBuildOptions {
        let mut opt = self.clone();
        let mut split = |spec: &mut String| {
            if let Some((name, version)) = spec.split_once('@') {
                let (name, version) = (name.to_string(), version.to_string());
                opt.package_versions.push((name.clone(), version));
                *spec = name;
            }
        };
        let mut package = opt.package.take();
        if let Some(spec) = package.as_mut() {
            split(spec);
        }
        let mut packages = std::mem::take(&mut opt.packages);
        for spec in &mut packages {
            split(spec);
        }
        opt.package = package;
        opt.packages = packages;
        opt
    }

    /// The version `-p name@version` asked for `name`, if any.
    pub fn requested_version(&self, name: &str) -> Option<&str> {
        self.package_versions
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn selected_package_names(&self) -> impl Iterator<Item = &str> {
        self.package
            .iter()
            .chain(self.packages.iter())
            .map(String::as_str)
    }

    /// Whether benchmark targets are part of the selection: all of them or some by name.
    pub fn selects_benches(&self) -> bool {
        self.all_benches || !self.bench_targets.is_empty()
    }
}

impl RustBuildOptions {
    pub fn effective_diagnostic_format(&self) -> DiagnosticFormat {
        if self.diagnostic_format != DiagnosticFormat::Human {
            self.diagnostic_format
        } else if self.json_diagnostics {
            DiagnosticFormat::Json
        } else {
            DiagnosticFormat::Human
        }
    }

    pub fn effective_compiler_args(&self) -> Vec<String> {
        let mut args = if let Some(target) = self.target_triple.as_deref() {
            let mut args = vec!["--target".to_string(), target.to_string()];
            args.extend(self.extra_args.iter().cloned());
            args
        } else {
            self.extra_args.clone()
        };
        // Every unit reports diagnostics in the selected format, and the marker arguments keep
        // these actions apart in the action cache so cached runs replay matching output.
        match self.effective_diagnostic_format() {
            DiagnosticFormat::Human => {}
            DiagnosticFormat::Short => {
                args.push(SHORT_DIAGNOSTICS_ARG.to_string());
            }
            DiagnosticFormat::Json => {
                args.push(JSON_DIAGNOSTICS_ARG.to_string());
            }
            DiagnosticFormat::JsonShort => {
                args.push(JSON_DIAGNOSTICS_ARG.to_string());
                args.push(JSON_DIAG_SHORT_ARG.to_string());
            }
            DiagnosticFormat::JsonAnsi => {
                args.push(JSON_DIAGNOSTICS_ARG.to_string());
                args.push(JSON_DIAG_ANSI_ARG.to_string());
            }
        }
        args
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum EnvMacroDiscovery {
    /// Successfully discovered static environment variable names read by env!/option_env!
    Tracked(Vec<String>),
    /// Encountered untracked or dynamic env!/option_env! macro whose variable name cannot be statically resolved
    UntrackedDynamic,
}
