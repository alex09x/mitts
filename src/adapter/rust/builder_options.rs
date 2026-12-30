/*
 * Mitts Build — Rust build orchestration
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::super::types::RustBuildOptions;
use crate::core::hash::Sha256;
use std::path::Path;

/// Computes a deterministic SHA-256 hash of all build-affecting `RustBuildOptions` fields.
pub fn compute_options_hash(
    opt: &RustBuildOptions,
    target_dir: &Path,
    manifest_path: &Path,
) -> String {
    let mut bin_targets = opt.bin_targets.clone();
    bin_targets.sort();
    let mut exclude = opt.exclude.clone();
    exclude.sort();
    let mut test_targets = opt.test_targets.clone();
    test_targets.sort();
    let mut example_targets = opt.example_targets.clone();
    example_targets.sort();
    let mut features = opt.features.clone();
    features.sort();
    let mut packages: Vec<_> = opt.selected_package_names().collect();
    packages.sort_unstable();
    packages.dedup();

    let mut payload = format!(
        "jobs={}|compiler_protocol={}|manifest={}|target_dir={}|target={:?}|crate_types={:?}|start_dir={:?}|release={}|mode={:?}|no_cache={}|native={}|cargo={}|pkgs={:?}|exclude={:?}|bins={:?}|all_bins={}|examples={:?}|lib_only={}|doc_only={}|tests={:?}|all_tests={}|all_benches={}|all_examples={}|features={:?}|all_features={}|no_default_features={}|extra_args={:?}|diag_format={:?}|cache_dir={:?}",
        crate::core::jobs::limit().unwrap_or(0),
        super::super::compiler_remap::KEY_FLAG,
        manifest_path.display(),
        target_dir.display(),
        opt.target_triple,
        opt.crate_types,
        opt.start_dir,
        opt.release,
        opt.mode,
        opt.no_cache,
        opt.native,
        opt.cargo,
        packages,
        exclude,
        bin_targets,
        opt.all_bins,
        example_targets,
        opt.lib_only,
        opt.doc_only,
        test_targets,
        opt.all_tests,
        opt.all_benches,
        opt.all_examples,
        features,
        opt.all_features,
        opt.no_default_features,
        opt.extra_args,
        opt.effective_diagnostic_format(),
        opt.cache_dir,
    );
    // Only successful builds record a fast lock. In deny mode that proves all
    // diagnostics (including cache hits) passed the policy. Never borrow a lock
    // from a more permissive run. The unit keys themselves can still be reused.
    use super::super::build_warnings::Policy;
    payload.push_str(match &opt.build_warnings {
        Policy::Deny(_) => "|warnings=deny",
        Policy::Warn => "|warnings=warn",
        Policy::Allow => "|warnings=allow",
    });
    if super::super::remote::enabled() {
        payload.push_str("|s3_source_remap_v2");
    }
    // Another version of Mitts may build a project differently, so its record is not taken: the
    // build is planned again, and only what has another key now is compiled.
    payload.push_str(&format!(
        "|mitts={}+{}|artifact_layout=v2|build_script_protocol={}",
        env!("CARGO_PKG_VERSION"),
        env!("MITTS_GIT_SHA"),
        super::super::build_script_keys::PROTOCOL
    ));
    // A build that skipped the rust-version check must not answer for one that does not.
    if super::super::rust_version::is_ignored() {
        payload.push_str("|ignore_rust_version");
    }
    // Earlier fast locks could report success without recording a wasm cdylib.
    if target_dir
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("wasm32-") || name.starts_with("wasm64-"))
    {
        payload.push_str("|wasm-cdylib-v1");
    }
    if opt.test_all_examples {
        payload.push_str("|test_all_examples");
    }
    if let Some(linker) = &opt.native_linker {
        payload.push_str("|native_linker=");
        payload.push_str(linker.key());
    }
    let config_overrides = super::super::cargo_config_cli::stamp();
    if !config_overrides.is_empty() {
        payload.push_str(&format!("|config_overrides={config_overrides}"));
    }
    if let Some(profile) = &opt.profile {
        payload.push_str(&format!("|custom_profile={profile}"));
    }
    if !opt.bench_targets.is_empty() {
        let mut benches = opt.bench_targets.clone();
        benches.sort();
        benches.dedup();
        payload.push_str(&format!("|bench_targets={benches:?}"));
    }
    if super::super::compiler_wrappers::wrapper_cache_enabled() {
        let project_dir = manifest_path.parent().unwrap_or(Path::new("."));
        let config_dir = super::super::cargo_config::resolve_config_start_dir_with_opt(
            project_dir,
            opt.start_dir.as_deref(),
        );
        if let Ok(ids) =
            super::super::compiler_wrappers::resolve_wrapper_identities(&config_dir, true)
        {
            if let Some(stamp) =
                super::super::compiler_wrappers::format_wrapper_identities_stamp(&ids)
            {
                payload.push_str(&format!("|rustc_wrapper_identity={stamp}"));
            }
        }
        if let Some(dir) = super::super::wrapper_outputs::declared_dir() {
            payload.push_str(&format!("|rustc_wrapper_outputs={}", dir.display()));
        }
    }
    Sha256::digest(payload.as_bytes())
}
