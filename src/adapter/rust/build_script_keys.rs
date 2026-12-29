/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::inputs::{hash_package_common_inputs, hash_package_full_inputs};
use super::types::PlannedCompilationUnit;
use crate::core::hash::{bytes_to_hex, Sha256};
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// What a cached build-script result holds. v10: its `cargo:warning=` lines too. v11: scripts
/// run with RUSTUP_TOOLCHAIN and a PATH joined with the platform's separator, so results
/// recorded without them (shadow-rs's empty build_env) are not reused. v13: where the package
/// was and what the script named outside of `OUT_DIR` (`Places`). Also part of the fast build
/// lock's fingerprint, so a lock recorded by an older protocol is stale.
///
/// The script sees some things that are not in the key, and Cargo does not run it again for
/// them either: `NUM_JOBS`, which differs between machines, and `CARGO` and `CARGO_HOME`, which
/// `mitts nextest run` or a CI job may set (issue 434).
pub const PROTOCOL: &str = "build_script_v13";

pub fn get_rustc_verbose_version() -> Result<String> {
    Ok(crate::adapter::rust::compiler_resolve::active_toolchain()?.verbose_version)
}

pub fn compute_build_script_key(
    unit: &PlannedCompilationUnit,
    build_rs: &Path,
    release: bool,
    features: &[String],
    platform: &super::build_script_tool_env::ScriptPlatform,
    extra_env: Option<&HashMap<String, String>>,
    extern_crates: &[(String, PathBuf)],
) -> Result<String> {
    let target = platform.target.as_str();
    let mut hasher = Sha256::new();
    hasher.update(PROTOCOL.as_bytes());
    hasher.update(b":");
    hasher.update(unit.package_id.as_bytes());
    hasher.update(b":");
    hasher.update(unit.package_name.as_bytes());
    hasher.update(b":");
    hasher.update(unit.version.as_bytes());
    hasher.update(b":");
    hasher.update(unit.edition.as_deref().unwrap_or("2015").as_bytes());
    hasher.update(b":");
    let script_bytes = fs::read(build_rs).with_context(|| {
        format!(
            "Failed to read build script source at {}",
            build_rs.display()
        )
    })?;
    hasher.update(&script_bytes);
    // Set or corrected in 0.6.8 (#398): what an earlier version recorded for a script that
    // reads one of them is not reused.
    let script_text = String::from_utf8_lossy(&script_bytes);
    if [
        "CARGO_CRATE_NAME",
        "CARGO_MANIFEST_PATH",
        "CARGO_PKG_LICENSE_FILE",
        "CARGO_PKG_README",
    ]
    .iter()
    .any(|name| script_text.contains(name))
    {
        hasher.update(b":package_vars_v2:");
    }
    hasher.update(if release { b":release:" } else { b":dev:" });
    let profile = super::profile::resolve_unit_profile(
        &unit.manifest_path,
        &unit.package_name,
        unit.is_workspace,
        true,
        release,
        unit.workspace_root.as_deref(),
    )?;
    let prof_stamp = format!(
        ":prof:{}:{}:{:?}:{:?}:{}:{}:",
        profile.opt_level,
        profile.debuginfo,
        profile.codegen_units,
        profile.strip,
        profile.debug_assertions,
        profile.overflow_checks
    );
    hasher.update(prof_stamp.as_bytes());
    let host = super::compiler_resolve::resolve_host_triple();
    if let Some(split) = super::split_debuginfo::effective(&profile, host) {
        hasher.update(format!(":split_debuginfo:{split}:").as_bytes());
    }
    // The script runs with OPT_LEVEL / DEBUG of the package's own profile (see
    // build_script_env), which a different profile or `opt-level` changes.
    let run_profile = super::profile::resolve_unit_profile(
        &unit.manifest_path,
        &unit.package_name,
        unit.is_workspace,
        unit.for_host,
        release,
        unit.workspace_root.as_deref(),
    )?;
    hasher.update(
        format!(
            ":run_env:{}:{}:",
            run_profile.opt_level,
            run_profile.debuginfo.is_on()
        )
        .as_bytes(),
    );
    hasher.update(target.as_bytes());
    // What the script sees of the toolchain beyond the target and the rustc version.
    for (name, value) in super::build_script_tool_env::key_inputs(platform) {
        hasher.update(format!(":tool_env:{name}={value}").as_bytes());
    }
    for variable in crate::core::build_env::rustc_key_env() {
        hasher.update(format!(":{variable}").as_bytes());
    }
    hasher.update(b":rustc:");
    let verbose_rustc = get_rustc_verbose_version()?;
    hasher.update(verbose_rustc.as_bytes());
    if super::compiler_wrappers::wrapper_cache_enabled() {
        let pkg_dir = unit.manifest_path.parent().unwrap_or(Path::new("."));
        let base_dir = unit.workspace_root.as_deref().unwrap_or(pkg_dir);
        let config_dir = super::cargo_config::resolve_config_start_dir(base_dir);
        let ids =
            super::compiler_wrappers::resolve_wrapper_identities(&config_dir, unit.is_workspace)?;
        if let Some(stamp) = super::compiler_wrappers::format_wrapper_identities_stamp(&ids) {
            hasher.update(b":wrapper_id:");
            hasher.update(stamp.as_bytes());
        }
    }

    let log_key_inputs = std::env::var_os("MITTS_LOG_COMPILE").is_some();
    let mut key_log = String::new();
    for (crate_name, artifact_path) in extern_crates {
        hasher.update(b":build_dep:");
        hasher.update(crate_name.as_bytes());
        hasher.update(b"=");
        let digest = Sha256::digest_file(artifact_path).with_context(|| {
            format!(
                "Failed to hash build-dependency artifact '{}' at {}",
                crate_name,
                artifact_path.display()
            )
        })?;
        hasher.update(digest.as_bytes());
        if log_key_inputs {
            key_log.push_str(&format!(" build_dep:{}={}", crate_name, &digest[..16]));
        }
    }

    for f in features {
        hasher.update(b":feat:");
        hasher.update(f.as_bytes());
    }
    let target_suffix = target.replace('-', "_");
    for base in &["CFLAGS", "CXXFLAGS", "ASMFLAGS"] {
        for var in &[
            format!("{}_{}", base, target_suffix),
            format!("TARGET_{}", base),
            base.to_string(),
        ] {
            if let Some(val) = extra_env
                .and_then(|e| e.get(var))
                .cloned()
                .or_else(|| std::env::var(var).ok())
            {
                hasher.update(b":c_flag_env:");
                hasher.update(var.as_bytes());
                hasher.update(b"=");
                hasher.update(val.as_bytes());
            }
        }
    }
    if let Some(env) = extra_env {
        let mut sorted: Vec<_> = env.iter().collect();
        sorted.sort_by_key(|(k, _)| *k);
        for (k, v) in sorted {
            hasher.update(b":env:");
            hasher.update(k.as_bytes());
            hasher.update(b"=");
            hasher.update(v.as_bytes());
            if log_key_inputs {
                key_log.push_str(&format!(" env:{}={}", k, v));
            }
        }
    }
    if log_key_inputs {
        eprintln!(
            "[mitts::build_script_key] {} v{} features={:?}{}",
            unit.package_name, unit.version, features, key_log
        );
    }
    let pkg_dir = unit.manifest_path.parent().with_context(|| {
        format!(
            "Manifest path '{}' has no parent directory",
            unit.manifest_path.display()
        )
    })?;
    if let Some(files) = super::git_checkout::key_mark(&unit.package_id) {
        hasher.update(format!(":{files}").as_bytes());
    }
    if unit.is_workspace && platform.deny_warnings {
        // A cached script result does not carry its compilation diagnostics.
        hasher.update(b":build-warnings-denied");
    }
    if build_script_package_is_mutable(unit, pkg_dir) {
        // A script runs with this checkout's CARGO_MANIFEST_DIR and may write it into its
        // output: Mailcraft's i18n generates `include_str!("<checkout>/po/fr.po")`. In the
        // shared cache another checkout reused that run and compiled the first checkout's
        // files (issue 297). Each checkout runs its own script there; a library whose
        // inputs from the run match (OUT_DIR hash, directives) is still reused.
        if super::member_store::shares_workspace_crates() {
            hasher.update(b":shared_pkg_dir:");
            hasher.update(pkg_dir.to_string_lossy().as_bytes());
        }
        // Manifests, lockfile and Cargo configs only. Package source files reach the
        // run's freshness through the cached entry instead (see `is_fresh`): the
        // script's own dep-info, then its rerun-if directives or, without any, every
        // package file, as Cargo does.
        let base_inputs = hash_package_common_inputs(pkg_dir, None, true).with_context(|| {
            format!(
                "Failed to hash package inputs for '{}' at {}",
                unit.package_name,
                pkg_dir.display()
            )
        })?;
        // Dev-dependencies and test/bench/example targets never reach a build script.
        for (path, digest) in base_inputs
            .into_iter()
            .filter(|(k, _)| k != super::inputs::MANIFEST_TEST_ONLY_LABEL)
        {
            hasher.update(b":ws_input:");
            hasher.update(path.as_bytes());
            hasher.update(b"=");
            hasher.update(digest.as_bytes());
        }
    } else if let Some(build_dir) = build_rs.parent().filter(|p| *p != pkg_dir) {
        let mut build_inputs = Vec::new();
        super::inputs::scan_dir_inputs(build_dir, pkg_dir, &mut build_inputs)?;
        build_inputs.sort_by(|a, b| a.0.cmp(&b.0));
        for (path, digest) in build_inputs {
            hasher.update(b":build_dir_input:");
            hasher.update(path.as_bytes());
            hasher.update(b"=");
            hasher.update(digest.as_bytes());
        }
    }
    Ok(bytes_to_hex(&hasher.finalize()))
}

/// Returns true when a build script's package can change between builds, so its
/// files must be tracked: workspace members and path or git dependencies.
pub fn build_script_package_is_mutable(unit: &PlannedCompilationUnit, pkg_dir: &Path) -> bool {
    let pkg_source = super::features::parse_package_id_source(&unit.package_id);
    let is_registry =
        pkg_source.is_some_and(|s| s.starts_with("registry+") || s.starts_with("sparse+"));
    unit.is_workspace
        || !is_registry
        || !super::inputs::is_immutable_package_dir(pkg_dir, unit.is_workspace)
}

/// Digest of every file in the package, the build-script input set Cargo assumes
/// when a script emits no `rerun-if-changed` / `rerun-if-env-changed` directive.
pub fn package_inputs_digest(pkg_dir: &Path) -> Result<String> {
    let mut hasher = Sha256::new();
    hasher.update(b"pkg_inputs_v3:");
    // The raw manifest too: a script may read any of it, `[package.metadata]` included.
    let manifest = pkg_dir.join("Cargo.toml");
    hasher.update(Sha256::digest_file(&manifest)?.as_bytes());
    // Ordinary units track resolved dependencies individually. A script with
    // no rerun directives also observes lockfile-only edits in its package.
    let lock = pkg_dir.join("Cargo.lock");
    if lock.try_exists()? {
        hasher.update(b"Cargo.lock=");
        hasher.update(Sha256::digest_file(&lock)?.as_bytes());
        hasher.update(b"\n");
    }
    for (path, digest) in hash_package_full_inputs(pkg_dir, None, true)? {
        hasher.update(path.as_bytes());
        hasher.update(b"=");
        hasher.update(digest.as_bytes());
        hasher.update(b"\n");
    }
    Ok(bytes_to_hex(&hasher.finalize()))
}

/// Computes an execution cache key combining the base build_key with sorted rerun-if-changed file hashes
/// and sorted rerun-if-env-changed values.
pub fn compute_execution_key(
    base_key: &str,
    rerun_if_changed_hashes: &HashMap<String, String>,
    envs: &HashMap<String, String>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"exec_v2:");
    hasher.update(base_key.as_bytes());

    let mut sorted_files: Vec<_> = rerun_if_changed_hashes.iter().collect();
    sorted_files.sort_by_key(|(k, _)| *k);
    for (k, v) in sorted_files {
        hasher.update(b":file:");
        hasher.update(k.as_bytes());
        hasher.update(b"=");
        hasher.update(v.as_bytes());
    }

    let mut sorted_envs: Vec<_> = envs.iter().collect();
    sorted_envs.sort_by_key(|(k, _)| *k);
    for (k, v) in sorted_envs {
        hasher.update(b":env:");
        hasher.update(k.as_bytes());
        hasher.update(b"=");
        hasher.update(v.as_bytes());
    }

    bytes_to_hex(&hasher.finalize())
}

/// The host target triple build scripts see as `TARGET`/`HOST` when no `--target` is given:
/// the active rustc's `host:` (`rustc -vV`, probed once), else the triple Mitts itself was
/// built for. Not the `TARGET` of the environment: that is of a build script that has started
/// Mitts, or of some other program. Without the rustc probe every host outside
/// x86_64/aarch64 Linux and macOS (riscv64, powerpc64le, s390x, ...) got the placeholder
/// `host`, which build scripts using cc-rs reject.
pub fn detect_default_target_triple() -> String {
    if let Ok(probed) = super::compiler_resolve::active_toolchain() {
        return probed.host_triple;
    }
    compiled_host_triple()
}

fn compiled_host_triple() -> String {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return "aarch64-apple-darwin".to_string();
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    return "x86_64-apple-darwin".to_string();
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return "x86_64-unknown-linux-gnu".to_string();
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    return "aarch64-unknown-linux-gnu".to_string();
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
    )))]
    return "host".to_string();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lockfile_changes_invalidate_default_script_inputs_only() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='revision'\nversion='0.1.0'\n",
        )?;
        let lock = root.join("Cargo.lock");
        let absent = package_inputs_digest(root)?;
        let ordinary = super::super::inputs::hash_package_base_inputs(root, None, true)?;
        fs::write(&lock, "version = 3\n")?;
        let first = package_inputs_digest(root)?;
        assert_ne!(first, absent);
        assert_eq!(first, package_inputs_digest(root)?);
        fs::write(&lock, "version = 4\n")?;
        assert_ne!(first, package_inputs_digest(root)?);
        assert_eq!(
            ordinary,
            super::super::inputs::hash_package_base_inputs(root, None, true)?
        );
        fs::remove_file(lock)?;
        assert_eq!(absent, package_inputs_digest(root)?);
        Ok(())
    }

    /// Build scripts get the active rustc's host triple, which every host has (riscv64,
    /// powerpc64le, ...), not only the four Mitts was compiled with a constant for.
    #[test]
    fn the_default_triple_is_the_rustc_host() {
        let host = super::super::compiler_resolve::active_toolchain()
            .unwrap()
            .host_triple;
        assert_eq!(detect_default_target_triple(), host);
        assert_ne!(detect_default_target_triple(), "host");
    }
}
