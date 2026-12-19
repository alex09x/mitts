/*
 * Mitts Build — Cargo's `trim-paths` remaps
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `trim-paths` (RFC 3127, issue 339): `--remap-path-scope` and Cargo's remap table.
//!
//! | From                                      | To                              |
//! |-------------------------------------------|---------------------------------|
//! | `<sysroot>/lib/rustlib/src/rust`          | `/rustc/<commit-hash>`          |
//! | `<registry>/src/<host>-<hash>`            | `/cargo/registry/<hash>`        |
//! | `<git checkouts>/<repo>-<hash>/<rev>`     | `/cargo/git/<hash>/<rev[..7]>`  |
//! | the workspace root                        | `.`                             |
//! | another path package                      | `/cargo/deps/<name>-<version>`  |
//! | the target directory                      | `/cargo/build-dir`              |

use super::super::compiler::RustcInvocation;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

pub(super) fn append(cmd: &mut Command, inv: &RustcInvocation<'_>, scope: &str, pkg_dir: &Path) {
    cmd.arg(format!("--remap-path-scope={scope}"));
    let ws_root = super::find_workspace_root(&inv.unit.manifest_path);
    let mut pairs = vec![package_pair(
        pkg_dir,
        &ws_root,
        &inv.unit.package_name,
        &inv.unit.version,
    )];
    if let Some(target) = inv.target_dir {
        pairs.push((target.to_path_buf(), "/cargo/build-dir".to_string()));
    }
    if let Some(sysroot) = sysroot_pair() {
        pairs.push(sysroot.clone());
    }
    for (from, to) in pairs {
        cmd.arg(format!("--remap-path-prefix={}={to}", from.display()));
    }
}

fn package_pair(pkg_dir: &Path, ws_root: &Path, name: &str, version: &str) -> (PathBuf, String) {
    if let Some(pair) = registry_pair(pkg_dir).or_else(|| git_pair(pkg_dir)) {
        return pair;
    }
    if pkg_dir.starts_with(ws_root) {
        (ws_root.to_path_buf(), ".".to_string())
    } else {
        (
            pkg_dir.to_path_buf(),
            format!("/cargo/deps/{name}-{version}"),
        )
    }
}

/// `…/registry/src/index.crates.io-1949cf8c6b5b557f/<pkg>`: the hash Cargo names the
/// registry by is the suffix of that directory.
fn registry_pair(pkg_dir: &Path) -> Option<(PathBuf, String)> {
    let registry_dir = pkg_dir.parent()?;
    let src = registry_dir.parent()?;
    if src.file_name()? != "src" || src.parent()?.file_name()? != "registry" {
        return None;
    }
    let name = registry_dir.file_name()?.to_str()?;
    let hash = name.rsplit_once('-')?.1;
    Some((
        registry_dir.to_path_buf(),
        format!("/cargo/registry/{hash}"),
    ))
}

/// `…/git/checkouts/<repo>-<hash>[-shallow]/<rev>/…`.
fn git_pair(pkg_dir: &Path) -> Option<(PathBuf, String)> {
    let checkout = pkg_dir.ancestors().find(|dir| {
        let repo = dir.parent();
        let checkouts = repo.and_then(Path::parent);
        checkouts
            .and_then(Path::file_name)
            .is_some_and(|n| n == "checkouts")
            && checkouts
                .and_then(Path::parent)
                .and_then(Path::file_name)
                .is_some_and(|n| n == "git")
    })?;
    let rev = checkout.file_name()?.to_str()?;
    let repo = checkout.parent()?.file_name()?.to_str()?;
    let repo = repo.strip_suffix("-shallow").unwrap_or(repo);
    let hash = repo.rsplit_once('-')?.1;
    let rev = &rev[..rev.len().min(7)];
    Some((checkout.to_path_buf(), format!("/cargo/git/{hash}/{rev}")))
}

fn sysroot_pair() -> Option<&'static (PathBuf, String)> {
    static PAIR: OnceLock<Option<(PathBuf, String)>> = OnceLock::new();
    PAIR.get_or_init(|| {
        let rustc = super::resolve_rustc();
        let out = Command::new(&rustc)
            .args(["--print", "sysroot"])
            .output()
            .ok()?;
        let sysroot = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        let toolchain = super::super::compiler_resolve::active_toolchain().ok()?;
        let vv = &toolchain.verbose_version;
        let to = vv
            .lines()
            .find_map(|l| l.strip_prefix("commit-hash: "))
            .filter(|h| *h != "unknown")
            .or_else(|| vv.lines().find_map(|l| l.strip_prefix("release: ")))?;
        Some((sysroot.join("lib/rustlib/src/rust"), format!("/rustc/{to}")))
    })
    .as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_map_as_cargo_maps_them() {
        let ws = Path::new("/w/app");
        let reg = Path::new("/h/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/log-0.4.0");
        assert_eq!(
            package_pair(reg, ws, "log", "0.4.0").1,
            "/cargo/registry/1949cf8c6b5b557f"
        );
        let git = Path::new("/h/.cargo/git/checkouts/bon-0a1b2c3d4e5f6789/abcdef0123/bon");
        let (from, to) = package_pair(git, ws, "bon", "3.0.0");
        assert_eq!(
            from,
            Path::new("/h/.cargo/git/checkouts/bon-0a1b2c3d4e5f6789/abcdef0123")
        );
        assert_eq!(to, "/cargo/git/0a1b2c3d4e5f6789/abcdef0");
        assert_eq!(
            package_pair(Path::new("/w/app/crates/x"), ws, "x", "1.0.0").1,
            "."
        );
        assert_eq!(
            package_pair(Path::new("/elsewhere/y"), ws, "y", "2.0.0").1,
            "/cargo/deps/y-2.0.0"
        );
    }
}
