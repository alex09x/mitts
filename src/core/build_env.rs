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
    fn test_compute_effective_env_hash_deterministic() {
        let h1 = compute_effective_env_hash();
        let h2 = compute_effective_env_hash();
        assert_eq!(h1, h2);
        assert_eq!(h1.len(), 64);
    }
}
