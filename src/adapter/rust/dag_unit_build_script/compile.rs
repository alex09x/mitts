/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::adapter::rust::compiler_args::diagnostics::{format_args, is_somebody_elses};
use crate::adapter::rust::compiler_resolve::RustcOutput;
use crate::adapter::rust::manifest::{CargoToml, TomlDependency};
use crate::adapter::rust::types::{DiagnosticFormat, PlannedCompilationUnit};
use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// What rustc said about a build script that does not compile.
#[derive(Debug, thiserror::Error)]
#[error("Failed to compile build.rs for '{package}': {}", .output.stderr)]
pub struct ScriptNotCompiled {
    package: String,
    pub output: RustcOutput,
}

pub struct BuildScriptCompileArgs<'a> {
    pub unit: &'a PlannedCompilationUnit,
    /// Where the executable (`build_script_build`) and its dep-info go.
    pub staging_dir: &'a Path,
    pub pkg_dir: &'a Path,
    pub pkg_toml: &'a CargoToml,
    pub build_rs: &'a Path,
    pub release: bool,
    pub features: &'a [String],
    pub cas_artifacts_dir: Option<&'a Path>,
    pub extern_crates: &'a [(String, PathBuf)],
    pub extra_env: Option<&'a HashMap<String, String>>,
    pub target: &'a str,
    /// `rustc-link-search` directories of the build dependencies' build scripts, as Cargo
    /// passes them to the build script's link: a build dependency on windows-sys needs
    /// `windows.0.52.0.lib` from windows_x86_64_msvc's directory (hyperfine on Windows).
    pub link_searches: &'a [String],
    /// The host linker and RUSTFLAGS the script is compiled with (both in its key).
    pub platform: &'a crate::adapter::rust::build_script_tool_env::ScriptPlatform,
    /// The format the user asked diagnostics in (`--message-format`).
    pub diagnostics: DiagnosticFormat,
}

pub fn compile_build_script_binary(args: BuildScriptCompileArgs<'_>) -> Result<()> {
    let (major, minor, patch, pre) =
        crate::adapter::rust::compiler_resolve::parse_version_parts(&args.unit.version);

    let compiler = crate::adapter::rust::compiler::resolve_rustc();
    let base_dir = args.unit.workspace_root.as_deref().unwrap_or(args.pkg_dir);
    let config_dir = crate::adapter::rust::cargo_config::resolve_config_start_dir(base_dir);
    let mut compile_cmd = crate::adapter::rust::compiler_wrappers::compiler_command(
        &compiler,
        &config_dir,
        args.unit.is_workspace,
    )?;
    compile_cmd.current_dir(args.pkg_dir);
    if let Ok(tc) = std::env::var("RUSTUP_TOOLCHAIN") {
        compile_cmd.env("RUSTUP_TOOLCHAIN", tc);
    }
    compile_cmd.envs(crate::adapter::rust::cargo_config::load_cargo_config_env(
        &config_dir,
    ));
    let s_str = args.staging_dir.to_string_lossy();
    let s_clean = s_str.trim_end_matches('/');
    compile_cmd.arg(format!("--remap-path-prefix={}/=/mitts/build_rs/", s_clean));
    compile_cmd.arg(format!("--remap-path-prefix={}=/mitts/build_rs", s_clean));
    let profile = crate::adapter::rust::profile::resolve_unit_profile(
        &args.unit.manifest_path,
        &args.unit.package_name,
        args.unit.is_workspace,
        true,
        args.release,
        args.unit.workspace_root.as_deref(),
    )?;
    if profile.opt_level != "0" {
        compile_cmd.args(["-C", &format!("opt-level={}", profile.opt_level)]);
    }
    let ed = args.unit.edition.as_deref().unwrap_or("2015");
    let cgu = profile.codegen_units.unwrap_or(256);
    compile_cmd.args(["--crate-name", "build_script_build"]);
    compile_cmd.arg(args.build_rs).args([
        "--crate-type",
        "bin",
        "--edition",
        ed,
        "-C",
        &format!("debuginfo={}", profile.debuginfo),
        "-C",
        "embed-bitcode=no",
        "-C",
        &format!("codegen-units={cgu}"),
    ]);
    if let Some(ref sm) = profile.strip.as_ref().filter(|s| s.as_str() != "none") {
        compile_cmd.args(["-C", &format!("strip={sm}")]);
    }
    let host = crate::adapter::rust::compiler_resolve::resolve_host_triple();
    if let Some(split) = crate::adapter::rust::split_debuginfo::effective(&profile, host) {
        compile_cmd.args(["-C", &format!("split-debuginfo={split}")]);
    }
    match (profile.opt_level != "0", profile.debug_assertions) {
        (true, true) => {
            compile_cmd.args(["-C", "debug-assertions=on"]);
        }
        (false, false) => {
            compile_cmd.args(["-C", "debug-assertions=off"]);
        }
        _ => {}
    }
    if profile.overflow_checks != profile.debug_assertions {
        let v = if profile.overflow_checks { "on" } else { "off" };
        compile_cmd.args(["-C", &format!("overflow-checks={v}")]);
    }
    let c_bin = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    compile_cmd
        .args(["--emit=dep-info,link", "--out-dir"])
        .arg(args.staging_dir)
        .args(format_args(args.diagnostics))
        .env("CARGO_MANIFEST_DIR", args.pkg_dir)
        .env("CARGO_MANIFEST_PATH", &args.unit.manifest_path)
        .env("CARGO_CRATE_NAME", "build_script_build")
        .envs([
            ("CARGO", &c_bin),
            ("CARGO_PKG_NAME", &args.unit.package_name),
            ("CARGO_PKG_VERSION", &args.unit.version),
            ("CARGO_PKG_VERSION_MAJOR", &major),
            ("CARGO_PKG_VERSION_MINOR", &minor),
            ("CARGO_PKG_VERSION_PATCH", &patch),
            ("CARGO_PKG_VERSION_PRE", &pre),
        ]);
    // Derive macros such as clap's `#[command(about)]` read the package description
    // while the build script itself is compiled (lsd does exactly that).
    let mut pkg_meta = std::collections::HashMap::new();
    crate::adapter::rust::unit_env::insert_manifest_pkg_metadata(
        &mut pkg_meta,
        &args.unit.manifest_path,
    );
    compile_cmd.envs(pkg_meta);

    if args.unit.is_workspace {
        let ws_root = crate::adapter::rust::compiler::find_workspace_root(args.pkg_dir);
        if args.pkg_dir.starts_with(&ws_root) {
            let ws_clean = ws_root.to_string_lossy();
            let ws_trimmed = ws_clean.trim_end_matches('/');
            compile_cmd.arg(format!("--remap-path-prefix={ws_trimmed}/="));
            compile_cmd.arg(format!("--remap-path-prefix={ws_trimmed}="));
        }
    }

    if let Some(ref links) = args
        .pkg_toml
        .package
        .as_ref()
        .and_then(|p| p.links.as_ref())
    {
        compile_cmd.env("CARGO_MANIFEST_LINKS", links);
    }
    if let Some(extra) = args.extra_env {
        for (k, v) in extra {
            compile_cmd.env(k, v);
        }
    }
    for feat in args.features {
        compile_cmd.args(["--cfg", &format!("feature=\"{feat}\"")]);
        compile_cmd.env(
            format!("CARGO_FEATURE_{}", feat.to_uppercase().replace('-', "_")),
            "1",
        );
    }
    // Toolchains before 1.80 reject `--check-cfg` (dashmap pins 1.70).
    let check_cfg = crate::adapter::rust::compiler_resolve::active_toolchain_supports_check_cfg();
    if check_cfg {
        compile_cmd.args(["--check-cfg", "cfg(docsrs,test)"]);
    }
    let all_features = args.pkg_toml.feature_check_cfg_values();
    let q: Vec<String> = all_features.iter().map(|f| format!("\"{f}\"")).collect();
    if check_cfg {
        compile_cmd.args([
            "--check-cfg",
            &format!("cfg(feature, values({}))", q.join(", ")),
        ]);
    }
    if let Some(ref lints_val) = args.pkg_toml.lints {
        for cc in crate::adapter::rust::manifest_inherit::extract_check_cfg_from_lints(lints_val) {
            if check_cfg {
                compile_cmd.args(["--check-cfg", &cc]);
            }
        }
        for lf in crate::adapter::rust::manifest_inherit::extract_lint_flags_from_lints(lints_val) {
            compile_cmd.arg(lf);
        }
    }
    // The script of a dependency is as little the user's code as its crate (#424).
    if is_somebody_elses(args.unit, args.pkg_dir) {
        compile_cmd.args(["--cap-lints", "allow"]);
    }
    compile_cmd.env("CARGO_CFG_FEATURE", args.features.join(","));
    for (crate_name, artifact_path) in args.extern_crates {
        let rlib = artifact_path.with_extension("rlib");
        let effective = if rlib.is_file() { &rlib } else { artifact_path };
        compile_cmd.args([
            "--extern",
            &format!("{}={}", crate_name.replace('-', "_"), effective.display()),
        ]);
    }
    for dir in args.link_searches {
        compile_cmd.args(["-L", dir]);
    }
    if let Some(bdeps) = crate::adapter::rust::build_deps::active_dir() {
        compile_cmd.args(["-L", &format!("dependency={}", bdeps.display())]);
    } else if let Some(artifacts) = args.cas_artifacts_dir {
        compile_cmd.args(["-L", &format!("dependency={}", artifacts.display())]);
    }
    // As Cargo: `target.<host>.linker` first, then RUSTFLAGS (only without `--target`),
    // so a `-C linker` in RUSTFLAGS wins.
    if let Some(linker) = args.platform.compile_linker() {
        compile_cmd.args(["-C", &format!("linker={linker}")]);
    }
    compile_cmd.args(args.platform.compile_flags());
    let is_dep_active = |name: &str, val: &TomlDependency| -> bool {
        !matches!(val, TomlDependency::Detailed(d) if d.optional == Some(true))
            || args.features.iter().any(|f| {
                f == name
                    || f == &format!("dep:{name}")
                    || f == &format!("dep:{}", name.replace('-', "_"))
            })
    };
    let targets = args.pkg_toml.target.iter().filter(|(target, _)| {
        crate::adapter::rust::target_filter::eval_base_target_cfg(target, Some(args.target))
            .unwrap_or(false)
    });
    let tables = targets.map(|(_, tables)| &tables.build_dependencies);
    let tables = std::iter::once(&args.pkg_toml.build_dependencies).chain(tables);
    for (dep, val) in tables.flatten().filter(|(k, v)| is_dep_active(k, v)) {
        let package = match val {
            TomlDependency::Detailed(d) => d.package_name.as_ref().unwrap_or(dep),
            TomlDependency::Simple(_) => dep,
        };
        // Named by its key or by its library, which can have another name than the package.
        let ids = args.unit.dependencies.iter().filter(|id| {
            let name = id.split('@').next();
            name.is_some_and(|name| name == package)
        });
        let libraries = ids.filter_map(|id| id.trim_end_matches(":host").rsplit(':').next());
        let mut names = libraries.chain([dep.as_str()]).map(|n| n.replace('-', "_"));
        let has = |name: String| {
            let mut externs = args.extern_crates.iter();
            externs.any(|(c, _)| c.replace('-', "_") == name)
        };
        if !names.any(has) {
            bail!(
                "Active build-dependency '{dep}' for '{}' was not resolved in extern_crates",
                args.unit.package_name
            );
        }
    }

    let verbosity = crate::core::verbosity::level();
    let command_line = crate::core::verbosity::render_command(&compile_cmd, verbosity >= 2);
    if verbosity >= 1 {
        eprintln!("     Running `{command_line}`");
    }
    let running =
        crate::adapter::rust::unit_watch::track_build_script(args.unit, &compile_cmd, "compile");
    let compiled = compile_cmd.output().context("Failed to compile build.rs")?;
    drop(running);
    if compiled.status.success() && args.unit.is_workspace && args.platform.deny_warnings {
        let messages = String::from_utf8_lossy(&compiled.stderr);
        if messages
            .lines()
            .any(crate::adapter::rust::build_warnings::warning)
        {
            bail!(
                "{messages}\n{}",
                crate::adapter::rust::build_warnings::DENIED
            );
        }
    }
    if !compiled.status.success() {
        return Err(ScriptNotCompiled {
            package: args.unit.package_name.clone(),
            output: RustcOutput {
                success: false,
                exit_code: 101,
                status: compiled.status,
                stdout: String::from_utf8_lossy(&compiled.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&compiled.stderr).into_owned(),
                command_line,
                working_dir: Some(args.pkg_dir.to_path_buf()),
                primary_output: None,
                metadata_output: None,
                link_time: None,
            },
        }
        .into());
    }
    Ok(())
}
