/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

pub mod custom;
pub mod debuginfo;
mod ingest;
pub mod unstable;
pub use custom::{custom_profile, profile_dir, profile_name, set_custom_profile};
pub use debuginfo::DebugInfo;
use ingest::ingest_profiles_from_toml;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Default)]
pub struct ResolvedProfiles {
    pub profiles: HashMap<String, toml::Table>,
    pub package_overrides: HashMap<(String, String), toml::Table>,
    pub wildcard_overrides: HashMap<String, toml::Table>,
    pub build_overrides: HashMap<String, toml::Table>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitProfileSettings {
    pub debuginfo: DebugInfo,
    pub opt_level: String,
    pub panic: Option<String>,
    pub codegen_units: Option<u32>,
    pub lto: Option<String>,
    pub strip: Option<String>,
    pub overflow_checks: bool,
    pub debug_assertions: bool,
    /// Profile `incremental` (Cargo: on for `dev`/`test`, off for `release`/`bench`;
    /// `CARGO_INCREMENTAL=0|1` overrides). Cargo applies it to workspace units only.
    pub incremental: bool,
    /// Profile `split-debuginfo` as written (`off`, `packed`, `unpacked`); the value rustc
    /// gets also depends on the target (see `split_debuginfo::effective`).
    pub split_debuginfo: Option<String>,
    /// `codegen-backend`, `rustflags` and `trim-paths` (nightly Cargo features).
    pub unstable: unstable::UnstableSettings,
}

type ProfileCacheKey = (PathBuf, String, u64);
static PROFILE_CACHE: OnceLock<Mutex<HashMap<ProfileCacheKey, ResolvedProfiles>>> = OnceLock::new();

fn compute_profile_files_stamp(ws_root: &Path) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let root_toml = ws_root.join("Cargo.toml");
    let config_dir = super::cargo_config::resolve_config_start_dir(ws_root);
    let mut files = vec![root_toml];
    files.extend(super::cargo_config::discover_cargo_config_files(
        &config_dir,
    ));
    for f in files {
        f.hash(&mut hasher);
        if let Ok(meta) = std::fs::metadata(&f) {
            meta.len().hash(&mut hasher);
            if let Ok(mtime) = meta.modified() {
                if let Ok(dur) = mtime.duration_since(std::time::UNIX_EPOCH) {
                    dur.as_nanos().hash(&mut hasher);
                }
            }
        }
    }
    hasher.finish()
}

/// Deep merges `override_tbl` into `base` key-by-key.
fn merge_table(base: &mut toml::Table, override_tbl: &toml::Table) {
    for (k, v) in override_tbl {
        if let Some(existing_v) = base.get_mut(k) {
            if let (Some(b_sub), Some(o_sub)) = (existing_v.as_table_mut(), v.as_table()) {
                merge_table(b_sub, o_sub);
            } else {
                *existing_v = v.clone();
            }
        } else {
            base.insert(k.clone(), v.clone());
        }
    }
}

/// Resolves all supported profile settings for a compilation unit and rejects unsupported keys.
///
/// The `dev` or `release` profile; `mitts test` units resolve through
/// [`resolve_unit_profile_for`] with the `test` / `bench` profile instead.
pub fn resolve_unit_profile(
    manifest_path: &Path,
    pkg_name: &str,
    is_workspace: bool,
    for_host: bool,
    release: bool,
    ws_root: Option<&Path>,
) -> anyhow::Result<UnitProfileSettings> {
    resolve_unit_profile_for(
        manifest_path,
        pkg_name,
        is_workspace,
        for_host,
        release,
        false,
        ws_root,
    )
}

/// Like [`resolve_unit_profile`], for the profile Cargo selects: `dev` / `release`, or with
/// `test` the `test` / `bench` profile, which inherits every setting of its base profile
/// (top level, package and build overrides, `CARGO_PROFILE_*` environment) and overrides
/// the keys it sets itself.
pub fn resolve_unit_profile_for(
    manifest_path: &Path,
    pkg_name: &str,
    is_workspace: bool,
    for_host: bool,
    release: bool,
    test: bool,
    ws_root: Option<&Path>,
) -> anyhow::Result<UnitProfileSettings> {
    let effective_ws_root = ws_root.map(|p| p.to_path_buf()).or_else(|| {
        if is_workspace || manifest_path.is_file() {
            Some(super::compiler_resolve::find_workspace_root(manifest_path))
        } else {
            None
        }
    });

    let default_base_name = if release { "release" } else { "dev" };
    // A custom profile replaces dev/release and, like Cargo's `--profile`, test/bench too.
    let custom = custom_profile();
    let profile_name: &str = match (custom.as_deref(), test, release) {
        (Some(name), _, _) => name,
        (None, true, true) => "bench",
        (None, true, false) => "test",
        (None, false, _) => default_base_name,
    };

    let loaded = if let Some(ws) = &effective_ws_root {
        let stamp = compute_profile_files_stamp(ws);
        let cache_key = (ws.clone(), profile_name.to_string(), stamp);
        let cache = PROFILE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        let mut guard = cache.lock().unwrap();
        if let Some(p) = guard.get(&cache_key) {
            p.clone()
        } else {
            let res = load_workspace_and_config_profiles(ws, profile_name)?;
            guard.insert(cache_key, res.clone());
            res
        }
    } else {
        ResolvedProfiles::default()
    };

    // Root (`dev` / `release`) first, the selected profile last; dev, release, test, bench
    // and custom profiles take the same path.
    let chain: Vec<String> = custom::chain(&loaded, profile_name)?;
    let base_name = chain[0].as_str();
    let base_release = base_name == "release";
    // Cargo's dev default is full debug info; Mitts' is line tables (see `debuginfo`).
    let default_debug = if base_release || for_host {
        DebugInfo::None
    } else {
        DebugInfo::LineTablesOnly
    };
    let default_opt = if base_release && !for_host { "3" } else { "0" };
    let default_assertions = !base_release;

    let clean_name = pkg_name.replace('-', "_");
    let pkg_tbl = custom::merged_chain_tables(&chain, |n| {
        loaded
            .package_overrides
            .get(&(n.to_string(), pkg_name.to_string()))
            .or_else(|| {
                loaded
                    .package_overrides
                    .get(&(n.to_string(), clean_name.clone()))
            })
    });
    let wild_tbl = (!is_workspace)
        .then(|| custom::merged_chain_tables(&chain, |n| loaded.wildcard_overrides.get(n)))
        .flatten();
    let bo_tbl = for_host
        .then(|| custom::merged_chain_tables(&chain, |n| loaded.build_overrides.get(n)))
        .flatten();
    let top_tbl = custom::merged_chain_tables(&chain, |n| loaded.profiles.get(n));
    let (pkg_tbl, wild_tbl, bo_tbl, top_tbl) = (
        pkg_tbl.as_ref(),
        wild_tbl.as_ref(),
        bo_tbl.as_ref(),
        top_tbl.as_ref(),
    );

    // `CARGO_PROFILE_<NAME>_<KEY>`, the selected profile first, then each one it inherits.
    let profile_env = |env_suffix: &str| -> Option<String> {
        chain.iter().rev().find_map(|name| {
            let upper = name.to_uppercase().replace('-', "_");
            read_env_non_empty(&format!("CARGO_PROFILE_{upper}_{env_suffix}"))
        })
    };
    let parse_env = |s: String| s.parse::<toml::Value>().unwrap_or(toml::Value::String(s));

    // Package overrides first, then the build override: its environment form
    // (`CARGO_PROFILE_<NAME>_BUILD_OVERRIDE_<KEY>`) is configuration, which wins over the
    // manifest's, as in Cargo.
    let resolve_overridable =
        |key: &str, env_suffix: &str, inherit_top_for_host: bool| -> Option<toml::Value> {
            let package = pkg_tbl
                .and_then(|t| t.get(key))
                .or_else(|| wild_tbl.and_then(|t| t.get(key)));
            if let Some(v) = package {
                return Some(v.clone());
            }
            if for_host {
                if let Some(s) = profile_env(&format!("BUILD_OVERRIDE_{env_suffix}")) {
                    return Some(parse_env(s));
                }
            }
            if let Some(v) = bo_tbl.and_then(|t| t.get(key)) {
                return Some(v.clone());
            }
            if !for_host || inherit_top_for_host {
                if let Some(s) = profile_env(env_suffix) {
                    return Some(parse_env(s));
                }
                if let Some(v) = top_tbl.and_then(|t| t.get(key)) {
                    return Some(v.clone());
                }
            }
            None
        };

    let debuginfo = resolve_overridable("debug", "DEBUG", false)
        .map(|v| parse_debug_value(&v, default_debug))
        .unwrap_or(default_debug);
    let opt_level = resolve_overridable("opt-level", "OPT_LEVEL", false)
        .and_then(|v| parse_opt_level_value(&v))
        .unwrap_or_else(|| default_opt.to_string());
    let codegen_units = resolve_overridable("codegen-units", "CODEGEN_UNITS", false)
        .and_then(|v| v.as_integer())
        .filter(|i| *i >= 1)
        .map(|i| i as u32);
    let strip = resolve_overridable("strip", "STRIP", true)
        .and_then(|v| parse_strip_value(&v))
        .or_else(|| {
            // Cargo's default when debug info is off: without it the debug sections of the
            // precompiled std stay in the program (#384). Not on Windows, where it would cost
            // the backtraces, and not for build scripts and proc macros: nobody ships them.
            let turns_debug_on = |table: &toml::Table| {
                let debug = table.get("debug");
                debug.is_some_and(|v| parse_debug_value(v, DebugInfo::None) != DebugInfo::None)
            };
            let overridden = chain.iter().any(|name| {
                let packages = loaded.package_overrides.iter();
                packages
                    .filter(|((profile, _), _)| profile == name)
                    .map(|(_, table)| table)
                    .chain(loaded.wildcard_overrides.get(name))
                    .any(turns_debug_on)
            });
            let applies =
                !cfg!(windows) && !for_host && debuginfo == DebugInfo::None && !overridden;
            applies.then(|| "debuginfo".to_string())
        });
    let split_debuginfo = resolve_overridable("split-debuginfo", "SPLIT_DEBUGINFO", true)
        .and_then(|v| v.as_str().map(String::from))
        .filter(|s| matches!(s.as_str(), "off" | "packed" | "unpacked"));
    let overflow_checks = resolve_overridable("overflow-checks", "OVERFLOW_CHECKS", true)
        .and_then(|v| v.as_bool())
        .unwrap_or(default_assertions);
    let debug_assertions = resolve_overridable("debug-assertions", "DEBUG_ASSERTIONS", true)
        .and_then(|v| v.as_bool())
        .unwrap_or(default_assertions);

    let incremental = match read_env_non_empty("CARGO_INCREMENTAL").as_deref() {
        Some("0") => false,
        Some("1") => true,
        _ => super::cargo_config_tools::incremental().unwrap_or_else(|| {
            resolve_overridable("incremental", "INCREMENTAL", true)
                .and_then(|v| v.as_bool())
                .unwrap_or(!base_release)
        }),
    };

    let panic = (!for_host)
        .then(|| {
            profile_env("PANIC")
                .or_else(|| top_tbl.and_then(|t| t.get("panic")?.as_str().map(String::from)))
        })
        .flatten();

    let lto = (!for_host)
        .then(|| {
            // A variable decides alone: `CARGO_PROFILE_RELEASE_LTO=false` turns off the
            // manifest's `lto = "thin"` and must not be taken for "not set".
            match profile_env("LTO") {
                Some(value) => parse_lto_value(&toml::Value::String(value)),
                None => top_tbl.and_then(|t| t.get("lto")).and_then(parse_lto_value),
            }
        })
        .flatten();

    let unstable = unstable::resolve(|key, env| resolve_overridable(key, env, true));

    Ok(UnitProfileSettings {
        unstable,
        debuginfo,
        opt_level,
        panic,
        codegen_units,
        lto,
        strip,
        overflow_checks,
        debug_assertions,
        incremental,
        split_debuginfo,
    })
}

pub fn resolve_unit_debuginfo(
    manifest_path: &Path,
    pkg_name: &str,
    is_workspace: bool,
    for_host: bool,
    release: bool,
    ws_root: Option<&Path>,
) -> anyhow::Result<DebugInfo> {
    resolve_unit_profile(
        manifest_path,
        pkg_name,
        is_workspace,
        for_host,
        release,
        ws_root,
    )
    .map(|p| p.debuginfo)
}

fn read_env_non_empty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn parse_debug_str(s: &str) -> Option<DebugInfo> {
    DebugInfo::parse_str(s)
}

pub fn parse_debug_value(val: &toml::Value, default_val: DebugInfo) -> DebugInfo {
    DebugInfo::from_toml(val).unwrap_or(default_val)
}

fn parse_opt_level_value(val: &toml::Value) -> Option<String> {
    match val {
        toml::Value::Integer(i) if (0..=3).contains(i) => Some(i.to_string()),
        toml::Value::String(s) if matches!(s.as_str(), "0" | "1" | "2" | "3" | "s" | "z") => {
            Some(s.clone())
        }
        _ => None,
    }
}

fn parse_lto_value(val: &toml::Value) -> Option<String> {
    match val {
        toml::Value::Boolean(false) => None,
        toml::Value::Boolean(true) => Some("fat".to_string()),
        toml::Value::String(s) => match s.as_str() {
            "false" => None,
            "off" => Some("off".to_string()),
            "true" | "fat" | "yes" => Some("fat".to_string()),
            "thin" => Some("thin".to_string()),
            _ => None,
        },
        _ => None,
    }
}

fn parse_strip_value(val: &toml::Value) -> Option<String> {
    match val {
        toml::Value::Boolean(false) => Some("none".to_string()),
        toml::Value::Boolean(true) => Some("symbols".to_string()),
        toml::Value::String(s) => match s.as_str() {
            "false" | "none" => Some("none".to_string()),
            "true" | "symbols" => Some("symbols".to_string()),
            "debuginfo" => Some("debuginfo".to_string()),
            _ => None,
        },
        _ => None,
    }
}

fn load_workspace_and_config_profiles(
    ws_root: &Path,
    active_profile: &str,
) -> anyhow::Result<ResolvedProfiles> {
    let config_dir = super::cargo_config::resolve_config_start_dir(ws_root);
    let mut files = Vec::new();
    // The `library` workspace of `-Z build-std` keeps profiles Cargo ignores: std is built
    // with the project's profiles.
    if !super::build_std::is_library_package(ws_root) {
        files.push(ws_root.join("Cargo.toml"));
    }
    files.extend(super::cargo_config::discover_cargo_config_files(
        &config_dir,
    ));
    let mut documents = Vec::new();
    for path in files.into_iter().filter(|p| p.is_file()) {
        let content = std::fs::read_to_string(&path)
            .map_err(|e| anyhow::anyhow!("Failed to read {}: {}", path.display(), e))?;
        let val: toml::Table = content
            .parse()
            .map_err(|e| anyhow::anyhow!("Failed to parse {}: {}", path.display(), e))?;
        documents.push((path, toml::Value::Table(val)));
    }
    // Every profile the active one inherits from is validated, not only the active one:
    // its settings are applied too. The chain needs every file first.
    let mut unvalidated = ResolvedProfiles::default();
    for (path, val) in &documents {
        ingest_profiles_from_toml(val, &mut unvalidated, path, &HashSet::new())?;
    }
    let validate: HashSet<String> = custom::chain(&unvalidated, active_profile)
        .unwrap_or_else(|_| vec![active_profile.to_string()])
        .into_iter()
        .collect();
    let mut resolved = ResolvedProfiles::default();
    for (path, val) in &documents {
        ingest_profiles_from_toml(val, &mut resolved, path, &validate)?;
    }
    Ok(resolved)
}
