/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::compiler::{RustcInvocation, Setup};
use super::compiler_resolve::{find_workspace_root, resolve_clippy_driver, resolve_rustc};
use super::types::BuildMode;
use crate::adapter::rust::compiler_remap::append_path_remaps;
use anyhow::Result;
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) mod crate_types;
pub(crate) mod diagnostics;
pub(crate) mod incremental;
pub(crate) mod linker;
pub(crate) mod source_path;
mod trim_paths;
use std::process::Command;

/// Prepares and configures the `Command` for a `RustcInvocation`. Returns it with the name
/// rustc gives an executable of the unit (without the target's suffix) and whether the unit is
/// a library that pipelines.
pub fn build_compiler_command(inv: &RustcInvocation) -> Result<(Command, String, bool)> {
    build_compiler_command_with(inv, Setup::default())
}

pub(super) fn build_compiler_command_with(
    inv: &RustcInvocation,
    setup: Setup<'_>,
) -> Result<(Command, String, bool)> {
    for opt_name in ["--config", "--profile"] {
        let eq = format!("{opt_name}=");
        if inv
            .extra_compiler_args
            .iter()
            .any(|a| a == opt_name || a.starts_with(&eq))
        {
            anyhow::bail!("Unsupported option: {opt_name} is not yet supported in mitts");
        }
    }

    let clean_crate = super::crate_names::crate_name(inv.unit);
    let role = super::crate_names::file_name_role(inv.unit);
    let edition = inv.unit.edition.as_deref().unwrap_or("2015");
    let profile = super::profile::resolve_unit_profile_for(
        &inv.unit.manifest_path,
        &inv.unit.package_name,
        inv.unit.is_workspace,
        inv.unit.for_host,
        inv.release,
        inv.mode == BuildMode::Test,
        inv.unit.workspace_root.as_deref(),
    )?;
    // rustc names an incremental session after the crate's StableCrateId, which includes
    // `-C metadata`. A metadata derived from the action key changes with every edit and
    // would start a fresh session each time, so incremental units get a stable one, added
    // below once the target rustflags are known; every incremental unit gets one, so two
    // targets named alike (a bin and its test) never share a session.
    let short_key = super::build_deps::unit_metadata_short_key(inv.action_key);
    let is_host_kind = matches!(
        inv.unit.kind.as_str(),
        "proc-macro" | "custom-build" | "build-script"
    );
    let is_primary_target = inv.unit.is_primary_target();
    // The session is the unit's only while this process holds it; the identity always is.
    let is_incremental = incremental::applies(inv.unit, &profile);
    let incremental_dir = incremental::held_session(inv.out_dir).filter(|_| is_incremental);
    let compiler_bin = if inv.mode == BuildMode::Clippy && is_primary_target {
        resolve_clippy_driver()
    } else {
        resolve_rustc()
    };

    let base_dir = inv
        .unit
        .workspace_root
        .as_deref()
        .unwrap_or_else(|| inv.unit.manifest_path.parent().unwrap_or(Path::new(".")));
    let config_dir = super::cargo_config::resolve_config_start_dir(base_dir);
    let mut cmd = crate::adapter::rust::compiler_wrappers::compiler_command(
        &compiler_bin,
        &config_dir,
        inv.unit.is_workspace,
    )?;
    cmd.args(["--crate-name", &clean_crate]);

    let actual_src = if inv.unit.src_path.is_file() {
        inv.unit.src_path.clone()
    } else {
        let cache_root = crate::core::cache_root::resolve(inv.cache_root);
        let rel = if inv.unit.kind == "bin" || inv.unit.kind == "example" {
            "main.rs"
        } else {
            "lib.rs"
        };
        let store_src = cache_root
            .join(crate::core::cache_root::SOURCES_DIR)
            .join(format!("{}-{}", inv.unit.package_name, inv.unit.version))
            .join("src")
            .join(rel);
        if store_src.is_file() {
            store_src
        } else {
            inv.unit.src_path.clone()
        }
    };
    let pkg_dir = inv.unit.manifest_path.parent().unwrap_or(Path::new("."));
    let cwd = source_path::working_dir(inv, pkg_dir);
    cmd.arg(source_path::rustc_input(
        &actual_src,
        &cwd,
        source_path::workspace_around(inv.unit).is_some(),
    ));
    cmd.args(["--edition", edition]);

    let is_build_script = matches!(inv.unit.kind.as_str(), "custom-build" | "build-script");
    let is_bin = matches!(inv.unit.kind.as_str(), "bin" | "example")
        && inv.unit.library_example.is_empty()
        || is_build_script;
    let is_test = inv.unit.kind == "test" || inv.unit.kind == "custom-test";
    let is_proc_macro = inv.unit.kind == "proc-macro";
    let native_crate_types = crate_types::of(inv.unit);
    let is_check_only = (inv.mode == BuildMode::Check || inv.mode == BuildMode::Clippy)
        && (!inv.unit.for_host || (inv.mode == BuildMode::Clippy && is_build_script));

    let meta_arg = format!("metadata={short_key}");
    let file_suffix = |key: &str| match role {
        Some(role) => format!("-{role}-{key}"),
        None => format!("-{key}"),
    };
    let extra_fn_arg = format!("extra-filename={}", file_suffix(&short_key));
    let mut executable = clean_crate.clone();
    // Units whose output names carry the metadata suffix (`-C extra-filename`).
    let keyed_output = if is_test {
        is_check_only
    } else {
        is_proc_macro || is_check_only || (!is_bin && native_crate_types.is_empty())
    };
    let meta_pair: Vec<&str> = if is_incremental {
        Vec::new()
    } else {
        vec!["-C", &meta_arg, "-C", &extra_fn_arg]
    };
    let check_or_link_emit = if is_check_only {
        "--emit=dep-info,metadata"
    } else {
        "--emit=dep-info,link"
    };
    if is_test {
        if inv.unit.kind == "custom-test" {
            cmd.args(["--crate-type", "bin", "--cfg", "test"]);
        } else {
            cmd.arg("--test");
        }
        cmd.args([check_or_link_emit, "--extern", "proc_macro"]);
        if is_check_only {
            cmd.args(&meta_pair);
        } else if role.is_some() && !is_incremental {
            cmd.args(["-C", &extra_fn_arg]);
            executable.push_str(&file_suffix(&short_key));
        }
    } else if is_proc_macro {
        cmd.args([
            "--crate-type",
            "proc-macro",
            "--extern",
            "proc_macro",
            "-C",
            "prefer-dynamic",
            check_or_link_emit,
        ]);
        cmd.args(&meta_pair);
    } else if is_check_only {
        let ct = if is_bin { "bin" } else { "rlib" };
        cmd.args(["--crate-type", ct, "--emit=dep-info,metadata"]);
        cmd.args(&meta_pair);
    } else if is_bin {
        cmd.args(["--crate-type", "bin", "--emit=dep-info,link"]);
    } else if !native_crate_types.is_empty() {
        for crate_type in &native_crate_types {
            cmd.args(["--crate-type", crate_type]);
        }
        cmd.arg("--emit=dep-info,link");
    } else {
        cmd.args(["--crate-type", "rlib", "--emit=dep-info,metadata,link"]);
        cmd.args(&meta_pair);
    }
    cmd.args(["--out-dir", &inv.out_dir.to_string_lossy()]);
    if let Some(ref dir) = incremental_dir {
        fs::create_dir_all(dir)?;
        cmd.args(["-C", &format!("incremental={}", dir.display())]);
    }

    if profile.opt_level != "0" || (inv.release && !inv.unit.for_host) {
        cmd.args(["-C", &format!("opt-level={}", profile.opt_level)]);
    }
    cmd.args(["-C", &format!("debuginfo={}", profile.debuginfo)]);
    // `lto = "off"` turns off even rustc's local ThinLTO; Cargo passes `-C lto=off` to every
    // target unit (libraries included) ahead of `embed-bitcode=no`. Host units get only
    // `embed-bitcode=no`, as under `lto = false`.
    let lto_off = profile.lto.as_deref() == Some("off") && !inv.unit.for_host;
    if lto_off {
        cmd.args(["-C", "lto=off"]);
    }
    if !matches!(profile.lto.as_deref(), Some("thin") | Some("fat")) {
        cmd.args(["-C", "embed-bitcode=no"]);
    } else if inv.unit.lto_bitcode_only && inv.mode == BuildMode::Build && !is_check_only {
        // Every consumer runs LTO, which regenerates this library's code from bitcode; Cargo
        // skips the object code here too (`lto_plan`).
        cmd.args(["-C", "linker-plugin-lto"]);
    }
    if let Some(ref p) = profile
        .panic
        .as_ref()
        .filter(|_| !inv.unit.for_host && !is_proc_macro && !is_test && inv.mode != BuildMode::Test)
    {
        cmd.args(["-C", &format!("panic={p}")]);
        if p.as_str() == "immediate-abort" {
            cmd.args(["-Z", "unstable-options"]);
        }
    }
    if let Some(cgu) = profile.codegen_units {
        cmd.args(["-C", &format!("codegen-units={cgu}")]);
    }
    // LTO happens where the final artifact is linked: binaries, and test executables under
    // a `[profile.test] lto` setting. rustc runs LTO only for executables, cdylibs and
    // staticlibs, and rejects `-C lto` when a unit also emits an rlib or dylib. Cargo passes
    // no LTO flag for such a mixed unit, and so does Mitts.
    let is_lto_target = super::pipelining::is_linking_kind(&inv.unit.kind);
    let all_outputs_support_lto = native_crate_types
        .iter()
        .all(|crate_type| matches!(*crate_type, "cdylib" | "staticlib"));
    if let Some(ref lto_mode) = profile.lto.as_ref().filter(|_| {
        !lto_off
            && !inv.unit.for_host
            && is_lto_target
            && all_outputs_support_lto
            && matches!(inv.mode, BuildMode::Build | BuildMode::Test)
    }) {
        cmd.args(["-C", &format!("lto={lto_mode}")]);
    }
    let is_linked = is_bin || is_test || is_proc_macro || !native_crate_types.is_empty();
    if let Some(ref strip_mode) = profile
        .strip
        .as_ref()
        .filter(|s| is_linked && s.as_str() != "none")
    {
        cmd.args(["-C", &format!("strip={strip_mode}")]);
    }
    if profile.opt_level != "0" && profile.debug_assertions {
        cmd.args(["-C", "debug-assertions=on"]);
    } else if profile.opt_level == "0" && !profile.debug_assertions {
        cmd.args(["-C", "debug-assertions=off"]);
    }
    if profile.overflow_checks != profile.debug_assertions {
        let v = if profile.overflow_checks { "on" } else { "off" };
        cmd.args(["-C", &format!("overflow-checks={v}")]);
    }

    cmd.args(profile.unstable.rustc_args());

    fs::create_dir_all(inv.out_dir)?;
    // Cargo's `trim-paths` remaps first: Mitts' own (staging and output directories, the
    // workspace) come after and win where both match, so cached outputs stay portable.
    if let Some(scope) = &profile.unstable.trim_paths {
        trim_paths::append(&mut cmd, inv, scope, pkg_dir);
    }
    append_path_remaps(inv, &clean_crate, &mut cmd, pkg_dir, setup);

    // Toolchains before 1.80 reject `--check-cfg`; Cargo of that era did not pass it either.
    let check_cfg = super::compiler_resolve::active_toolchain_supports_check_cfg();
    if check_cfg {
        cmd.args(["--check-cfg", "cfg(docsrs,test)"]);
    }
    if let Ok(toml) = super::manifest::CargoToml::from_file(&inv.unit.manifest_path) {
        if let Some(ref lints_val) = toml.lints {
            for cc in super::manifest_inherit::extract_check_cfg_from_lints(lints_val) {
                if check_cfg {
                    cmd.args(["--check-cfg", &cc]);
                }
            }
            cmd.args(super::manifest_inherit::extract_lint_flags_from_lints(
                lints_val,
            ));
        }
        let all_features = toml.feature_check_cfg_values();
        let quoted: Vec<String> = all_features.iter().map(|f| format!("\"{f}\"")).collect();
        if check_cfg {
            cmd.args([
                "--check-cfg",
                &format!("cfg(feature, values({}))", quoted.join(", ")),
            ]);
        }
    } else if check_cfg {
        cmd.args(["--check-cfg", "cfg(feature, values(any()))"]);
    }
    for feat in inv.features {
        cmd.args(["--cfg", &format!("feature=\"{feat}\"")]);
    }

    if let Some(dir) = inv.directives {
        // Cargo's `pass_l_flag`: `rustc-link-lib` goes to the package's library (and its
        // unit tests) only; the package's binaries get it through that rlib. Passed to the
        // binary as well, starship's version resource was linked twice (CVT1100 duplicate
        // resource, LNK1123). A package without a library passes it to every target.
        let pass_l_flag = unit_is_library_target(inv.unit)
            || !super::pipelining::package_has_lib_target(&inv.unit.manifest_path);
        for (flag, vals) in [
            ("--cfg", &dir.cfgs),
            ("--check-cfg", &dir.check_cfgs),
            ("-l", &dir.link_libs),
            ("-L", &dir.link_searches),
        ] {
            if flag == "--check-cfg" && !check_cfg {
                continue;
            }
            if flag == "-l" && !pass_l_flag {
                continue;
            }
            for v in vals {
                cmd.args([flag, v]);
            }
        }
        for f in &dir.flags {
            cmd.args(f.split_whitespace());
        }
        // `rustc-link-arg-examples` is for examples that are programs.
        let link_kind = match inv.unit.library_example.is_empty() {
            true => inv.unit.kind.as_str(),
            false => "library example",
        };
        for a in dir.link_args_for(link_kind, &inv.unit.target_name) {
            cmd.args(["-C", &format!("link-arg={a}")]);
        }
    }

    for (slot, (dep_crate, dep_path)) in inv.extern_crates.iter().enumerate() {
        let stable = if incremental_dir.is_some() && inv.dest_binary.is_some() {
            incremental::stable_rlib(inv.out_dir, dep_path, slot)
        } else {
            None
        };
        let dep_path = stable.as_deref().unwrap_or(dep_path);
        let arg = format!("{}={}", dep_crate.replace('-', "_"), dep_path.display());
        cmd.args(["--extern", &arg]);
    }
    // `-Z build-std` (Cargo): `noprelude` externs need `-Z unstable-options`; the library's
    // own crates are built with `-Z force-unstable-if-unmarked` and `RUSTC_BOOTSTRAP=1`.
    if inv
        .extern_crates
        .iter()
        .any(|(name, _)| name.starts_with("noprelude:"))
    {
        cmd.args(["-Z", "unstable-options"]);
    }
    if inv.unit.is_std && !inv.unit.for_host {
        cmd.args(["-Z", "force-unstable-if-unmarked"]);
        cmd.env("RUSTC_BOOTSTRAP", "1");
    }
    if let Some(deps) = inv.deps_dir {
        cmd.args([
            "-L",
            &format!("dependency={}", physical_search_dir(deps).display()),
        ]);
        if let Some(cas_root) = deps
            .parent()
            .filter(|_| is_check_only && deps.file_name().is_some_and(|n| n == "artifacts"))
        {
            let meta_deps = cas_root.join("artifacts-meta");
            let _ = fs::create_dir_all(&meta_deps);
            cmd.args(["-L", &format!("dependency={}", meta_deps.display())]);
        }
    }
    cmd.current_dir(&cwd);
    cmd.envs(super::unit_env::compute_unit_rustc_env_with_target(
        inv.unit,
        inv.directives,
        inv.jobserver_auth,
        inv.target_dir,
        inv.release,
    ));
    cmd.env("RUSTC", &compiler_bin);
    if super::wrapper_outputs::declared_dir().is_some() {
        let wrapper_out = super::wrapper_outputs::unit_out_dir(inv.out_dir);
        fs::create_dir_all(&wrapper_out)?;
        cmd.env(super::wrapper_outputs::OUT_DIR_ENV, wrapper_out);
    }
    if let Some(tc) = compiler_bin
        .ancestors()
        .nth(2)
        .filter(|_| {
            compiler_bin
                .to_string_lossy()
                .contains(".rustup/toolchains")
        })
        .and_then(|p| p.file_name())
    {
        cmd.env("RUSTUP_TOOLCHAIN", tc);
    }

    let base_dir = inv.unit.workspace_root.as_deref().unwrap_or(cwd.as_path());
    let config_start_dir = super::cargo_config::resolve_config_start_dir(base_dir);
    let explicit_target = super::key_flags::resolve_explicit_target_from_args_and_dir(
        inv.extra_compiler_args,
        &config_start_dir,
    );

    let config_flags = super::cargo_config::load_cargo_config_rustflags(
        &config_start_dir,
        explicit_target.as_deref(),
    )?;
    let target_rustflags: Vec<String> =
        if super::key_flags::receives_target_rustflags(inv.unit, explicit_target.as_deref()) {
            if let Ok(encoded) = std::env::var("CARGO_ENCODED_RUSTFLAGS") {
                encoded
                    .split('\x1f')
                    .filter(|f| !f.is_empty())
                    .map(String::from)
                    .collect()
            } else if let Ok(flags) = std::env::var("RUSTFLAGS") {
                flags.split_whitespace().map(String::from).collect()
            } else {
                config_flags
            }
        } else {
            Vec::new()
        };
    // Profile `split-debuginfo` (and Cargo's `unpacked` default on Apple targets) goes before
    // RUSTFLAGS, as with Cargo, so a `-C split-debuginfo` there or on the command line wins.
    let unit_triple = explicit_target
        .as_deref()
        .filter(|_| !(inv.unit.for_host || is_host_kind))
        .unwrap_or_else(|| super::compiler_resolve::resolve_host_triple());
    let profile_split = super::split_debuginfo::effective(&profile, unit_triple);
    if let Some(ref split) = profile_split {
        cmd.args(["-C", &format!("split-debuginfo={split}")]);
    }
    // A library that also builds native types (`lib` + `cdylib`) gets the unit's crate
    // identity, as under Cargo, and the key in its file names where Cargo puts it there.
    let native_library =
        !native_crate_types.is_empty() && !is_bin && !is_test && !is_proc_macro && !is_check_only;
    let native_library_suffixed = native_library
        && crate_types::suffixed(
            &native_crate_types,
            crate_types::is_path_package(inv.unit),
            unit_triple,
        );
    if native_library && !is_incremental {
        cmd.args(["-C", &meta_arg]);
        if native_library_suffixed {
            cmd.args(["-C", &extra_fn_arg]);
        }
    }
    // The linker goes before RUSTFLAGS, as Cargo's `-C linker` does, so a `-C linker` in
    // RUSTFLAGS wins over `target.<triple>.linker`.
    let passed_rustflags = linker::apply(
        &mut cmd,
        inv,
        &config_start_dir,
        explicit_target.as_deref(),
        &target_rustflags,
        is_check_only,
        setup.native_linker,
    )?;
    cmd.args(&passed_rustflags);
    let forwarded_args = diagnostics::forwarded_extra_args(
        inv,
        inv.unit.for_host || is_host_kind,
        is_primary_target,
    );
    let final_split = super::split_debuginfo::last_in(&forwarded_args)
        .or_else(|| super::split_debuginfo::last_in(&target_rustflags))
        .or(profile_split);
    // Unpacked DWARF: the objects record where their `.dwo` files are. Point that at the
    // unit's directory in the shared cache, which no worktree owns (#321); the unit key
    // names its root (`split_dwarf_dir`).
    if super::split_debuginfo::unpacked_dwarf(final_split.as_deref(), unit_triple) {
        let cache_root = inv
            .cache_root
            .map(Path::to_path_buf)
            .unwrap_or_else(crate::core::cache_root::default_root);
        let dir = super::split_dwarf_dir::unit_dir(&cache_root, inv.action_key);
        // A unit of an immutable package while S3 is on spells it with a padded root (its key
        // says so), which import swaps for the reader's. A host library may be linked into a
        // target binary too; a proc macro, keyed by its bytes, binds them with the placeholder
        // in place of the root (`remote::bound_hash`).
        let recorded = super::remote::portable_dwarf(inv.unit)
            .then(|| super::split_dwarf_dir::recorded_dir(&cache_root, inv.action_key))
            .flatten()
            .unwrap_or_else(|| dir.to_string_lossy().into_owned());
        if super::split_debuginfo::remappable(Path::new(&recorded)) {
            super::compiler_remap::append_aliases(&mut cmd, inv.out_dir, &recorded);
        }
    }
    if is_incremental {
        // The arguments rustc really gets for this unit, filtered as the action key is.
        let unit_is_host = inv.unit.for_host || is_host_kind;
        let forwarded = diagnostics::forwarded_extra_args(inv, unit_is_host, is_primary_target);
        let stable = incremental::stable_metadata_key(
            inv,
            &profile,
            inv.unit.effective_mode(inv.mode),
            &forwarded,
            &target_rustflags,
            explicit_target.as_deref(),
        );
        cmd.args(["-C", &format!("metadata={stable}")]);
        if keyed_output || native_library_suffixed || role.is_some() {
            cmd.args(["-C", &format!("extra-filename={}", file_suffix(&stable))]);
            if role.is_some() {
                executable.push_str(&file_suffix(&stable));
            }
        }
    }

    let is_host = inv.unit.for_host
        || matches!(
            inv.unit.kind.as_str(),
            "proc-macro" | "custom-build" | "build-script"
        );
    let has_cli_t = inv
        .extra_compiler_args
        .iter()
        .any(|a| a == "--target" || a.starts_with("--target="));
    let is_named = |target: &&String| !super::key_flags::is_host_triple(target);
    if let Some(target) = explicit_target.as_ref().filter(is_named) {
        if !is_host && !has_cli_t {
            cmd.args(["--target", target]);
        }
    }
    super::compiler_remap::append_install_name(inv, &mut cmd);
    let is_pipelined_lib = diagnostics::append_extra_and_diagnostic_args(
        &mut cmd,
        inv,
        pkg_dir,
        is_host,
        is_primary_target,
    );
    Ok((cmd, executable, is_pipelined_lib))
}

/// Whether a unit compiles the package's library target: the library itself, in any crate
/// type, or its unit tests (`<pkg>_unit_test`).
fn unit_is_library_target(unit: &super::types::PlannedCompilationUnit) -> bool {
    let library_kind = unit.kind.split(',').map(str::trim).any(|k| {
        matches!(
            k,
            "lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro"
        )
    });
    library_kind || (unit.kind == "test" && unit.target_name.ends_with("_unit_test"))
}

/// The directory as the linker should see it for `-L dependency=`.
///
/// On macOS `ld` records the path of a transitive rlib (found through `-L`) in the N_OSO stabs
/// exactly as the search directory is spelled, while it resolves the path of a direct
/// `--extern`. `-oso_prefix` is the physical checkout root (see `compiler_remap`), so a
/// directory spelled through a symlink (`/var/...` for `/private/var/...`, as `TempDir` and
/// many CI workspaces do) left the checkout path in the binary on macOS 15's linker.
fn physical_search_dir(dir: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf())
    } else {
        dir.to_path_buf()
    }
}
