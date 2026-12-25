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

/// Collects all compiler-relevant environment variable pairs (CARGO_*, RUST_*, etc.).
/// Excludes non-compilation workspace or layout variables like CARGO_MANIFEST_DIR, CARGO_TARGET_DIR.
pub fn collect_relevant_env_vars() -> Vec<(String, String)> {
    relevant_env_vars(std::env::vars())
}

/// Those of [`collect_relevant_env_vars`] that go into the key of every unit. A name that is not
/// known here stays in, for a procedural macro may read it.
pub fn collect_unit_key_env_vars() -> Vec<(String, String)> {
    let vars = collect_relevant_env_vars().into_iter();
    vars.filter(|(name, _)| !is_in_unit_keys_otherwise(name))
        .collect()
}

/// Whether the variable is about how a command runs and what it shows, or about where packages
/// come from: it changes nothing that rustc makes. With `RUST_BACKTRACE`, which CI often sets,
/// or a registry's token in the keys, a cache was good only for the same settings (issue 434).
fn has_no_effect(name: &str) -> bool {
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

/// A digest of the variables that [`collect_unit_key_env_vars`] leaves out. A procedural macro that
/// the project has declared to be impure may read them. Not those that every unit gets another
/// value of, nor the secrets of registries.
pub fn macro_env_digest() -> String {
    let is_left_out = |name: &str| {
        let is_secret = name.ends_with("_TOKEN") || name.ends_with("_SECRET_KEY");
        let is_known = PACKAGE_VARS.contains(&name) || name == "CARGO_TERM_COLOR";
        (has_no_effect(name) || is_in_unit_keys_otherwise(name)) && !is_secret && !is_known
    };
    let vars = std::env::vars().filter(|(name, _)| is_left_out(name));
    let vars: std::collections::BTreeMap<String, String> = vars.collect();
    Sha256::digest(format!("{vars:?}").as_bytes())
}

/// Whether the variable has an effect that the key of each unit names by itself. Incremental
/// compilation is for members only (`INCREMENTAL=1`). Every unit gets the [`PACKAGE_VARS`] of its
/// own package; those of the environment are of a program that `mitts run` or a test started,
/// and which builds something in turn, as `xtask` does. A crate that reads `CARGO_BIN_EXE_*` of
/// the environment has it among its inputs, as rustc says.
fn is_in_unit_keys_otherwise(name: &str) -> bool {
    let is_incremental = name == "CARGO_INCREMENTAL"
        || name == "CARGO_BUILD_INCREMENTAL"
        || (name.starts_with("CARGO_PROFILE_") && name.ends_with("_INCREMENTAL"));
    is_incremental || PACKAGE_VARS.contains(&name) || name.starts_with("CARGO_BIN_EXE_")
}

/// The compiler-relevant pairs of `vars`, sorted by name.
fn relevant_env_vars(vars: impl Iterator<Item = (String, String)>) -> Vec<(String, String)> {
    let mut relevant: Vec<(String, String)> = vars
        .filter(|(k, _)| {
            if k == "CARGO_MANIFEST_DIR"
                || k == "CARGO_MANIFEST_PATH"
                || k == "CARGO_TARGET_DIR"
                || k == "CARGO_BUILD_TARGET_DIR"
                || k == "CARGO_TERM_COLOR"
                || k == "CARGO_MAKEFLAGS"
                || k == "MAKEFLAGS"
                || k == "CARGO_HOME"
                || k == "CARGO"
                || has_no_effect(k)
            {
                false
            } else {
                k.starts_with("CARGO_")
                    || k.starts_with("RUST_")
                    || k.starts_with("CLIPPY_")
                    || k == "RUSTFLAGS"
                    || k == "CARGO_ENCODED_RUSTFLAGS"
                    || k == "RUSTC_WRAPPER"
                    || k == "RUSTC_WORKSPACE_WRAPPER"
                    || k == "RUSTDOCFLAGS"
                    || k == "TARGET"
                    || k == "HOST"
                    || k == "PROFILE"
            }
        })
        .collect();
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
    fn what_rustc_does_not_see_is_not_in_the_keys() {
        let kept = |name: &str| {
            let vars = [(name.to_string(), "1".to_string())];
            !relevant_env_vars(vars.into_iter()).is_empty()
        };
        for name in [
            "RUST_BACKTRACE",
            "RUST_TEST_THREADS",
            "CARGO_TERM_VERBOSE",
            "CARGO_NET_RETRY",
            "CARGO_REGISTRIES_X_TOKEN",
            "CARGO_REGISTRY_TOKEN",
            "CARGO_BUILD_JOBS",
        ] {
            assert!(!kept(name), "{name}");
        }
        // The record of the last build has to notice this one, the keys of units say it already.
        for name in ["CARGO_INCREMENTAL", "CARGO_PROFILE_DEV_INCREMENTAL"] {
            assert!(kept(name) && is_in_unit_keys_otherwise(name), "{name}");
        }
        for name in [
            "CARGO_ENCODED_RUSTFLAGS",
            "CARGO_PROFILE_DEV_OPT_LEVEL",
            "CARGO_BUILD_TARGET",
            "CARGO_PKG_CUSTOM",
            "CARGO_SOMETHING_NEW",
            "RUST_SOMETHING_NEW",
            "RUST_TEST_DATABASE",
        ] {
            assert!(kept(name) && !is_in_unit_keys_otherwise(name), "{name}");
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
