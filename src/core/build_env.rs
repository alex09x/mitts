/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::hash::Sha256;

/// The variables about its package that every unit gets, with a value Mitts knows. Another
/// `CARGO_PKG_*` in the environment is the user's.
pub const PACKAGE_VARS: [&str; 14] = [
    "CARGO_PKG_AUTHORS",
    "CARGO_PKG_DESCRIPTION",
    "CARGO_PKG_HOMEPAGE",
    "CARGO_PKG_LICENSE",
    "CARGO_PKG_LICENSE_FILE",
    "CARGO_PKG_NAME",
    "CARGO_PKG_README",
    "CARGO_PKG_REPOSITORY",
    "CARGO_PKG_RUST_VERSION",
    "CARGO_PKG_VERSION",
    "CARGO_PKG_VERSION_MAJOR",
    "CARGO_PKG_VERSION_MINOR",
    "CARGO_PKG_VERSION_PATCH",
    "CARGO_PKG_VERSION_PRE",
];

/// The value of a variable in the record of a result: its digest, or that there was none.
pub fn recorded(value: Option<&str>) -> String {
    value.map_or("unset".to_string(), |value| {
        Sha256::digest(value.as_bytes())
    })
}

/// The target directory named by the environment, as Cargo reads it: `CARGO_TARGET_DIR`,
/// else `CARGO_BUILD_TARGET_DIR`; an empty value counts as unset. A relative value is
/// resolved against the current directory, as Cargo does.
pub fn env_target_dir() -> Option<std::path::PathBuf> {
    ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"]
        .into_iter()
        .filter_map(std::env::var_os)
        .find(|dir| !dir.is_empty())
        .map(std::path::PathBuf::from)
        .map(|dir| std::path::absolute(&dir).unwrap_or(dir))
}

/// What rustc reads by itself, whatever Mitts tells it.
///
/// Nothing else of the environment is in the keys as it stands there. The flags, the profile, the
/// linker, the target and the wrappers are in them as what they come to, from the variables and the
/// configuration together. So a variable that repeats a default, is meant for another profile or
/// belongs to another program does not empty the cache (issues 438 and 439). Nor is there a list of
/// harmless names, which was never complete. What a crate reads with `env!` rustc reports.
const READ_BY_RUSTC: [&str; 2] = ["RUSTC_BOOTSTRAP", "RUST_TARGET_PATH"];
/// What `clippy-driver` reads beside that. The file in `CLIPPY_CONF_DIR` is among the inputs.
const READ_BY_CLIPPY: [&str; 2] = ["CLIPPY_ARGS", "CLIPPY_DISABLE_DOCS_LINKS"];

/// For the key of every unit.
pub fn rustc_key_env() -> Vec<String> {
    key_env(&READ_BY_RUSTC)
}

/// For the key of a unit that Clippy looks at.
pub fn clippy_key_env() -> Vec<String> {
    key_env(&READ_BY_CLIPPY)
}

fn key_env(names: &[&str]) -> Vec<String> {
    let set = |name: &&str| {
        let value = std::env::var(name).ok().filter(|value| !value.is_empty())?;
        Some(format!("ENV:{name}={value}"))
    };
    names.iter().filter_map(set).collect()
}

/// Whether the name is one of Cargo, rustc or Clippy.
fn is_of_the_toolchain(name: &str) -> bool {
    let names = [
        "RUSTC_BOOTSTRAP",
        "RUSTC_WORKSPACE_WRAPPER",
        "RUSTC_WRAPPER",
        "RUSTDOCFLAGS",
        "RUSTFLAGS",
    ];
    let prefixes = ["CARGO_", "CLIPPY_", "RUST_"];
    names.contains(&name) || prefixes.iter().any(|prefix| name.starts_with(prefix))
}

/// Whether Mitts sets the variable for each unit or command, so what stands in the environment is
/// of the program that has started it.
fn is_of_the_caller(name: &str) -> bool {
    let names = [
        "CARGO_BUILD_TARGET_DIR",
        "CARGO_HOME",
        "CARGO_MAKEFLAGS",
        "CARGO_MANIFEST_DIR",
        "CARGO_MANIFEST_PATH",
        "CARGO_TARGET_DIR",
    ];
    names.contains(&name)
}

/// Whether the variable is about how a command runs and what it shows, or about where packages
/// come from.
fn is_about_the_command(name: &str) -> bool {
    let names = [
        "CARGO_BUILD_JOBS",
        "CARGO_LOG",
        "RUST_BACKTRACE",
        "RUST_LIB_BACKTRACE",
        "RUST_LOG",
        "RUST_LOG_STYLE",
        "RUST_MIN_STACK",
        "RUST_SPANTRACE",
        "RUST_TEST_NOCAPTURE",
        "RUST_TEST_SHUFFLE",
        "RUST_TEST_SHUFFLE_SEED",
        "RUST_TEST_THREADS",
        "RUST_TEST_TIME_DOCTEST",
        "RUST_TEST_TIME_INTEGRATION",
        "RUST_TEST_TIME_UNIT",
    ];
    let prefixes = [
        "CARGO_ALIAS_",
        "CARGO_CACHE_",
        "CARGO_CREDENTIAL_ALIAS_",
        "CARGO_FUTURE_INCOMPAT_REPORT_",
        "CARGO_HTTP_",
        "CARGO_INSTALL_",
        "CARGO_NET_",
        "CARGO_REGISTRIES_",
        "CARGO_REGISTRY_",
        "CARGO_TERM_",
    ];
    names.contains(&name) || prefixes.iter().any(|prefix| name.starts_with(prefix))
}

/// A digest of the variables of the toolchain, for a crate with a procedural macro that the project
/// has declared to be impure: it may read them. Not those that every unit gets another value of,
/// nor the secrets of registries.
pub fn macro_env_digest() -> String {
    let may_be_read = |name: &str| {
        let is_secret = name.ends_with("_TOKEN") || name.ends_with("_SECRET_KEY");
        let is_other = is_of_the_caller(name) || PACKAGE_VARS.contains(&name);
        // What Cargo tells build scripts. rustc has what the caller of Mitts has set.
        let is_of_scripts = ["HOST", "PROFILE", "TARGET"].contains(&name);
        (is_of_the_toolchain(name) || is_of_scripts) && !is_secret && !is_other
    };
    let vars = std::env::vars().filter(|(name, _)| may_be_read(name));
    let vars: std::collections::BTreeMap<String, String> = vars.collect();
    Sha256::digest(format!("{vars:?}").as_bytes())
}

/// The variables that a build without changes looks at. When one has changed, the units are looked
/// at again: their keys say whether it matters.
pub fn collect_relevant_env_vars() -> Vec<(String, String)> {
    relevant_env_vars(std::env::vars())
}

/// Those of `vars`, sorted by name.
fn relevant_env_vars(vars: impl Iterator<Item = (String, String)>) -> Vec<(String, String)> {
    let is_relevant = |name: &str| {
        is_of_the_toolchain(name) && !is_of_the_caller(name) && !is_about_the_command(name)
    };
    let mut relevant: Vec<(String, String)> = vars.filter(|(name, _)| is_relevant(name)).collect();
    relevant.sort();
    relevant
}

/// Computes a deterministic SHA-256 hash of all compiler-relevant environment variables.
pub fn compute_effective_env_hash() -> String {
    let vars = collect_relevant_env_vars();
    let mut payload = String::new();
    for (k, v) in vars {
        payload.push_str(&format!("{}={}\n", k, v));
    }
    Sha256::digest(payload.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a list of pairs, not the process environment: setting RUSTFLAGS here leaked into
    /// every other unit test in the process (and made a fast-lock test see a changed env).
    #[test]
    fn test_collect_relevant_env_vars_filtering() {
        let vars = relevant_env_vars(
            [
                ("RUSTFLAGS", "--cfg foo"),
                ("CARGO_PKG_NAME", "test-pkg"),
                ("MAKEFLAGS", "ignore_me"),
                ("CARGO_TARGET_DIR", "/t"),
                ("PATH", "/bin"),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string())),
        );
        let keys: Vec<&str> = vars.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["CARGO_PKG_NAME", "RUSTFLAGS"]);
    }

    #[test]
    fn a_change_that_may_matter_is_noticed() {
        let is_noticed = |name: &str| {
            let vars = [(name.to_string(), "1".to_string())];
            !relevant_env_vars(vars.into_iter()).is_empty()
        };
        for name in [
            "CARGO_BUILD_JOBS",
            "CARGO_MANIFEST_DIR",
            "CARGO_NET_RETRY",
            "CARGO_REGISTRIES_X_TOKEN",
            "CARGO_TERM_VERBOSE",
            "PATH",
            "RUST_BACKTRACE",
            "TARGET",
        ] {
            assert!(!is_noticed(name), "{name}");
        }
        for name in [
            "CARGO_BUILD_TARGET",
            "CARGO_ENCODED_RUSTFLAGS",
            "CARGO_INCREMENTAL",
            "CARGO_PROFILE_DEV_OPT_LEVEL",
            "CARGO_SOMETHING_NEW",
            "CLIPPY_CONF_DIR",
            "RUSTC_BOOTSTRAP",
            "RUSTC_WRAPPER",
        ] {
            assert!(is_noticed(name), "{name}");
        }
    }

    #[test]
    fn test_compute_effective_env_hash_deterministic() {
        let h1 = compute_effective_env_hash();
        let h2 = compute_effective_env_hash();
        assert_eq!(h1, h2);
        assert_eq!(h1.len(), 64);
    }
}
