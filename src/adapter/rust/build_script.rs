/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::adapter::rust::manifest::{CargoToml, TomlBuild};
use crate::adapter::rust::types::{DiagnosticFormat, PlannedCompilationUnit};
use crate::core::hash::Sha256;
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::build_script_directives::in_package::{Package, IN_PACKAGE};
use super::build_script_directives::Places;
pub use super::build_script_directives::{
    compute_build_script_key, detect_default_target_triple, get_target_cfgs, BuildScriptDirectives,
};
use super::dag_unit_build_script::script_inputs::collect_script_inputs;

/// Resolves the path to a compilation unit's `build.rs` script if present and enabled.
pub fn resolve_build_script_path(unit: &PlannedCompilationUnit) -> Option<PathBuf> {
    let pkg_dir = unit.manifest_path.parent().unwrap_or(Path::new("."));
    let pkg_toml = CargoToml::from_file(&unit.manifest_path).unwrap_or_default();
    resolve_build_script_path_with_toml(pkg_dir, &pkg_toml)
}

pub fn resolve_build_script_path_with_toml(
    pkg_dir: &Path,
    pkg_toml: &CargoToml,
) -> Option<PathBuf> {
    match pkg_toml.package.as_ref().and_then(|p| p.build.as_ref()) {
        Some(TomlBuild::Disabled(false)) => None,
        Some(TomlBuild::Path(ref rel)) => Some(pkg_dir.join(rel)).filter(|p| p.is_file()),
        _ => [
            pkg_dir.join("build.rs"),
            pkg_dir.join("build").join("build.rs"),
        ]
        .into_iter()
        .find(|p| p.is_file()),
    }
}

/// Attempts to restore cached build script directives from CAS without allocating a staging directory.
pub fn try_restore_build_script(
    unit: &PlannedCompilationUnit,
    release: bool,
    features: &[String],
    cas_artifacts_dir: Option<&Path>,
    extern_crates: &[(String, PathBuf)],
    extra_env: Option<&HashMap<String, String>>,
) -> Result<Option<BuildScriptDirectives>> {
    Ok(try_restore_build_script_with_key(
        unit,
        release,
        features,
        None,
        cas_artifacts_dir,
        extern_crates,
        extra_env,
    )?
    .0)
}

pub(crate) fn try_restore_build_script_with_key(
    unit: &PlannedCompilationUnit,
    release: bool,
    features: &[String],
    target_triple: Option<&str>,
    cas_artifacts_dir: Option<&Path>,
    extern_crates: &[(String, PathBuf)],
    extra_env: Option<&HashMap<String, String>>,
) -> Result<(Option<BuildScriptDirectives>, Option<String>)> {
    let pkg_dir = unit.manifest_path.parent().unwrap_or(Path::new("."));
    let pkg_toml = CargoToml::from_file(&unit.manifest_path).unwrap_or_default();
    let Some(build_rs) = resolve_build_script_path_with_toml(pkg_dir, &pkg_toml) else {
        return Ok((Some(BuildScriptDirectives::default()), None));
    };

    let platform = super::build_script_tool_env::script_platform(unit, target_triple);
    let clean_crate = unit.package_name.replace('-', "_");
    let profile_name = &crate::adapter::rust::profile::profile_dir(release);

    let build_key = compute_build_script_key(
        unit,
        &build_rs,
        release,
        features,
        &platform,
        extra_env,
        extern_crates,
    )?;

    if let Some(directives) = super::build_script_cas::try_restore_build_script_cas(
        cas_artifacts_dir,
        &build_key,
        pkg_dir,
        &super::cargo_config::env_config_dir(unit),
        &pkg_toml,
        profile_name,
        &clean_crate,
        None,
    ) {
        crate::core::metrics::record_build_script_hit();
        if std::env::var_os("MITTS_LOG_COMPILE").is_some() {
            eprintln!(
                "[mitts::build_script] hit {} v{} key={}",
                unit.package_name,
                unit.version,
                &build_key[..build_key.len().min(16)]
            );
        }
        return Ok((Some(directives), Some(build_key)));
    }

    Ok((None, Some(build_key)))
}

/// Executes a crate's `build.rs` build script in an isolated sandbox with CAS caching.
pub fn execute_build_script(
    unit: &PlannedCompilationUnit,
    staging_dir: &Path,
    release: bool,
    features: &[String],
    cas_artifacts_dir: Option<&Path>,
    extern_crates: &[(String, PathBuf)],
    extra_env: Option<&HashMap<String, String>>,
) -> Result<BuildScriptDirectives> {
    execute_build_script_with_key(
        unit,
        staging_dir,
        release,
        features,
        None,
        cas_artifacts_dir,
        extern_crates,
        extra_env,
        None,
        true,
        None,
        &[],
        DiagnosticFormat::Human,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_build_script_with_key(
    unit: &PlannedCompilationUnit,
    staging_dir: &Path,
    release: bool,
    features: &[String],
    target_triple: Option<&str>,
    cas_artifacts_dir: Option<&Path>,
    extern_crates: &[(String, PathBuf)],
    extra_env: Option<&HashMap<String, String>>,
    precomputed_build_key: Option<&str>,
    cache_enabled: bool,
    jobserver_auth: Option<&str>,
    // `rustc-link-search` directories of the build dependencies' build scripts.
    link_searches: &[String],
    diagnostics: DiagnosticFormat,
) -> Result<BuildScriptDirectives> {
    let pkg_dir = unit.manifest_path.parent().unwrap_or(Path::new("."));
    let pkg_toml = CargoToml::from_file(&unit.manifest_path).unwrap_or_default();
    let Some(build_rs) = resolve_build_script_path_with_toml(pkg_dir, &pkg_toml) else {
        return Ok(BuildScriptDirectives::default());
    };

    let target = target_triple
        .map(str::to_string)
        .unwrap_or_else(detect_default_target_triple);
    let platform = super::build_script_tool_env::script_platform(unit, target_triple);
    let clean_crate = unit.package_name.replace('-', "_");
    let profile_name = &crate::adapter::rust::profile::profile_dir(release);

    let build_key = if !cache_enabled {
        "uncached".to_string()
    } else {
        match precomputed_build_key {
            Some(k) => k.to_string(),
            None => {
                let (restored, key_opt) = try_restore_build_script_with_key(
                    unit,
                    release,
                    features,
                    target_triple,
                    cas_artifacts_dir,
                    extern_crates,
                    extra_env,
                )?;
                if let Some(directives) = restored {
                    return Ok(directives);
                }
                match key_opt {
                    Some(k) => k,
                    None => compute_build_script_key(
                        unit,
                        &build_rs,
                        release,
                        features,
                        &platform,
                        extra_env,
                        extern_crates,
                    )?,
                }
            }
        }
    };

    crate::core::metrics::record_build_script_miss();
    if std::env::var_os("MITTS_LOG_COMPILE").is_some() {
        eprintln!(
            "[mitts::build_script] miss {} v{} key={}",
            unit.package_name,
            unit.version,
            &build_key[..build_key.len().min(16)]
        );
    }

    // The key is that of the published package. What the script makes of an edited copy, which
    // the plan did not notice, is for this build only.
    let is_published = !super::inputs::is_immutable_package_dir(pkg_dir, unit.is_workspace)
        || crate::core::cargo_registry_copy::confirm(pkg_dir);

    // 2. Cache miss: compile and execute build.rs
    let out_dir = staging_dir
        .join(profile_name)
        .join("build")
        .join(&clean_crate)
        .join("out");
    fs::create_dir_all(&out_dir)?;

    let bin_path = staging_dir.join("build_script_build");
    super::dag_unit_build_script::compile::compile_build_script_binary(
        super::dag_unit_build_script::compile::BuildScriptCompileArgs {
            unit,
            staging_dir,
            pkg_dir,
            pkg_toml: &pkg_toml,
            build_rs: &build_rs,
            release,
            features,
            cas_artifacts_dir,
            extern_crates,
            extra_env,
            target: &target,
            link_searches,
            platform: &platform,
            diagnostics,
        },
    )?;

    let env_dir = super::cargo_config::env_config_dir(unit);
    let script_inputs =
        collect_script_inputs(&bin_path.with_extension("d"), pkg_dir, &env_dir, extra_env);

    let mut run_cmd = super::build_script_env::configure_build_script_run_cmd(
        &bin_path, pkg_dir, unit, &pkg_toml, &out_dir, &platform, release, features, extra_env,
    );
    super::runtime_library_path::apply_to_script(&mut run_cmd, link_searches);
    // Like Cargo, the script gets the build's job pool, so make, ninja or cc-rs inside it
    // share the `-j` limit with the rest of the build instead of each assuming all of it.
    // Not part of the key: the pool's address is specific to this cache and process.
    // A pool address with whitespace (a cache path with spaces) cannot be carried in the
    // whitespace-separated MAKEFLAGS syntax; the script then gets NUM_JOBS only, as before.
    let _pool_fd = jobserver_auth
        .filter(|a| !a.contains(char::is_whitespace))
        .and_then(|auth| super::build_script_env::set_cargo_makeflags(&mut run_cmd, auth));

    let verbosity = crate::core::verbosity::level();
    if verbosity >= 1 {
        eprintln!(
            "     Running `{}`",
            crate::core::verbosity::render_command(&run_cmd, verbosity >= 2)
        );
    }
    let running = super::unit_watch::track_build_script(unit, &run_cmd, "run");
    let run_status = run_cmd.output().context("Failed to execute build.rs")?;
    drop(running);
    if verbosity >= 2 {
        // Like `cargo -vv`: every line the script printed, tagged with its package.
        let tag = format!("[{} {}]", unit.package_name, unit.version);
        for stream in [&run_status.stdout, &run_status.stderr] {
            for line in String::from_utf8_lossy(stream).lines() {
                eprintln!("{tag} {line}");
            }
        }
    }
    if !run_status.status.success() {
        return Err(super::unit_output::build_script_failure(unit, &build_rs, &run_status).into());
    }

    let stdout_str = String::from_utf8_lossy(&run_status.stdout);
    let mut directives = BuildScriptDirectives::parse_stdout(&stdout_str);
    directives.out_dir = Some(out_dir.clone());
    directives.links = pkg_toml.package.as_ref().and_then(|p| p.links.clone());

    // The values the script ran with: `[env]` of the invocation's configs, then the
    // environment (a workspace whose `[env]` sets `LIBSQLITE3_FLAGS`, which libsqlite3-sys
    // watches).
    directives.watched_env = Some(
        directives
            .rerun_if_env_changed
            .iter()
            .filter_map(|var| {
                super::cargo_config::config_env_lookup(&env_dir, var)
                    .map(|value| (var.clone(), value))
            })
            .collect(),
    );
    let package = Package::new(pkg_dir, unit.is_workspace);
    for file_rel in &directives.rerun_if_changed {
        let p = if Path::new(file_rel).is_absolute() {
            PathBuf::from(file_rel)
        } else {
            pkg_dir.join(file_rel)
        };
        let h = match package.has_unchanged(file_rel) {
            true => IN_PACKAGE.to_string(),
            false => Sha256::digest_path_recursive(&p).unwrap_or_else(|_| "<missing>".to_string()),
        };
        directives
            .rerun_if_changed_hashes
            .insert(file_rel.clone(), h);
    }

    // A cached run stays valid while the script's sources match its dep-info and,
    // without any rerun directive, while no package file changes (Cargo's default).
    // Inputs that cannot be established are never cached.
    let Some(script_inputs) = script_inputs else {
        return Ok(directives);
    };
    directives.script_inputs = script_inputs;
    if directives.rerun_if_changed.is_empty()
        && directives.rerun_if_env_changed.is_empty()
        && super::build_script_keys::build_script_package_is_mutable(unit, pkg_dir)
    {
        match super::build_script_keys::package_inputs_digest(pkg_dir) {
            Ok(digest) => directives.package_inputs_digest = Some(digest),
            Err(_) => return Ok(directives),
        }
    }

    // Publish to CAS metadata and output directory atomically in a single execution entry
    if cache_enabled && is_published {
        directives.places = Some(Places::after_run(&directives, pkg_dir, staging_dir));
        super::build_script_cas::save_build_script_cas(
            cas_artifacts_dir,
            &build_key,
            &mut directives,
            profile_name,
            &clean_crate,
            &out_dir,
        );
    }

    Ok(directives)
}
