/*
 * Mitts Build — tests for the Cargo.lock fast path
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue 136: the fast path decided the lock was current when only a new
//! `[dev-dependencies]` entry (or a member's, in a workspace) was missing from it, so the
//! test target that used the crate failed with `use of undeclared crate`.

use super::*;

const LOCK: &str = r#"version = 4

[[package]]
name = "app"
version = "0.1.0"
dependencies = [
 "itoa",
]

[[package]]
name = "itoa"
version = "1.0.11"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;

fn manifest(dir: &Path, rel: &str, text: &str) -> std::path::PathBuf {
    let path = dir.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    path
}

const PKG: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";

fn compatible(manifest_path: &Path) -> bool {
    CargoLock::parse(LOCK)
        .unwrap()
        .validate_manifest_compatibility(manifest_path)
        .unwrap()
}

#[test]
fn a_dev_dependency_missing_from_the_lock_needs_a_resolve() {
    let dir = tempfile::tempdir().unwrap();
    let path = manifest(
        dir.path(),
        "Cargo.toml",
        &format!("{PKG}\n[dev-dependencies]\nitoa = \"1\"\n"),
    );
    assert!(compatible(&path), "itoa 1.0.11 is locked");

    let path = manifest(
        dir.path(),
        "Cargo.toml",
        &format!("{PKG}\n[dev-dependencies]\nitoa = \"1\"\nryu = \"1\"\n"),
    );
    assert!(!compatible(&path), "ryu is not locked");

    // A requirement the locked version does not meet also needs a resolve.
    let path = manifest(
        dir.path(),
        "Cargo.toml",
        &format!("{PKG}\n[dev-dependencies]\nitoa = \"2\"\n"),
    );
    assert!(!compatible(&path));
}

#[test]
fn target_specific_dependencies_of_every_kind_count() {
    let dir = tempfile::tempdir().unwrap();
    for table in ["dependencies", "build-dependencies", "dev-dependencies"] {
        let path = manifest(
            dir.path(),
            "Cargo.toml",
            &format!("{PKG}\n[target.'cfg(windows)'.{table}]\nryu = \"1\"\n"),
        );
        assert!(!compatible(&path), "{table}");
    }
    // Cargo locks a member with every feature on, so an optional dependency counts too.
    let path = manifest(
        dir.path(),
        "Cargo.toml",
        &format!("{PKG}\n[dependencies]\nryu = {{ version = \"1\", optional = true }}\n"),
    );
    assert!(!compatible(&path));
    // A path without a package is an error of the build, not an old lock.
    let path = manifest(
        dir.path(),
        "Cargo.toml",
        &format!("{PKG}\n[dev-dependencies]\nlocal = {{ path = \"local\" }}\n"),
    );
    assert!(compatible(&path));
}

#[test]
fn a_new_dev_dependency_of_a_workspace_member_needs_a_resolve() {
    let dir = tempfile::tempdir().unwrap();
    let root = manifest(
        dir.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n",
    );
    manifest(
        dir.path(),
        "app/Cargo.toml",
        &format!("{PKG}\n[dev-dependencies]\nitoa = \"1\"\n"),
    );
    manifest(dir.path(), "app/src/lib.rs", "");
    assert!(compatible(&root));

    manifest(
        dir.path(),
        "app/Cargo.toml",
        &format!("{PKG}\n[dev-dependencies]\nitoa = \"1\"\nryu = \"1\"\n"),
    );
    assert!(
        !compatible(&root),
        "the member's new dev-dependency is not locked"
    );
}

#[test]
fn a_broken_member_is_an_error_not_a_stale_lock() {
    let dir = tempfile::tempdir().unwrap();
    let root = manifest(
        dir.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n",
    );
    manifest(dir.path(), "app/Cargo.toml", "[package\nname = ");
    let result = CargoLock::parse(LOCK)
        .unwrap()
        .validate_manifest_compatibility(&root);
    let error = format!("{:#}", result.unwrap_err());
    assert!(error.contains("app"), "{error}");
}

#[test]
fn an_inherited_workspace_dependency_is_checked_by_its_version() {
    let dir = tempfile::tempdir().unwrap();
    let root = manifest(
        dir.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n\n[workspace.dependencies]\nitoa = \"1\"\n",
    );
    manifest(
        dir.path(),
        "app/Cargo.toml",
        &format!("{PKG}\n[dev-dependencies]\nitoa = {{ workspace = true }}\n"),
    );
    manifest(dir.path(), "app/src/lib.rs", "");
    assert!(compatible(&root));

    manifest(
        dir.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n\n[workspace.dependencies]\nitoa = \"2\"\n",
    );
    assert!(!compatible(&root), "itoa 2 is required, 1.0.11 is locked");
}

/// Issue 212: the lock held `inner-sys` as a path package; the manifest now asks for it from
/// the registry. The path entry of the same name and version must not count as locked.
const PATH_LOCK: &str = r#"version = 4

[[package]]
name = "app"
version = "0.1.0"
dependencies = [
 "inner-sys",
]

[[package]]
name = "inner-sys"
version = "0.1.2"
"#;

fn compatible_with(lock: &str, manifest_path: &Path) -> bool {
    CargoLock::parse(lock)
        .unwrap()
        .validate_manifest_compatibility(manifest_path)
        .unwrap()
}

#[test]
fn a_path_entry_does_not_lock_a_registry_requirement() {
    let dir = tempfile::tempdir().unwrap();
    let path = manifest(
        dir.path(),
        "Cargo.toml",
        &format!("{PKG}\n[dependencies]\ninner-sys = \"0.1.2\"\n"),
    );
    assert!(!compatible_with(PATH_LOCK, &path), "needs a resolve");

    // Patched to a path, the crate is locked without a registry source: still current.
    let path = manifest(
        dir.path(),
        "Cargo.toml",
        &format!(
            "{PKG}\n[dependencies]\ninner-sys = \"0.1.2\"\n\n[patch.crates-io]\ninner-sys = {{ path = \"inner-sys\" }}\n"
        ),
    );
    assert!(
        compatible_with(PATH_LOCK, &path),
        "a patched crate is locked by its patch"
    );

    // Inherited from the workspace table, which may name a path: any entry will do.
    let path = manifest(
        dir.path(),
        "Cargo.toml",
        &format!(
            "{PKG}\n[dependencies]\ninner-sys = {{ workspace = true }}\n\n[workspace]\n\n[workspace.dependencies]\ninner-sys = {{ path = \"inner-sys\" }}\n"
        ),
    );
    assert!(compatible_with(PATH_LOCK, &path));
}

/// A dependency added to the manifest whose package the lock already holds through another
/// package: the lock has `itoa`, but `app`'s entry does not list it (clickhouse-native-rs
/// added `arrow`, already locked for clickhouse-arrow, and `arrow` was never linked).
#[test]
fn a_new_dependency_the_lock_holds_elsewhere_needs_a_resolve() {
    let lock = r#"version = 4

[[package]]
name = "app"
version = "0.1.0"
dependencies = [
 "serde_json",
]

[[package]]
name = "itoa"
version = "1.0.11"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "serde_json"
version = "1.0.140"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = [
 "itoa",
]
"#;
    let dir = tempfile::tempdir().unwrap();
    let path = manifest(
        dir.path(),
        "Cargo.toml",
        &format!("{PKG}\n[dependencies]\nserde_json = \"1\"\n"),
    );
    assert!(compatible_with(lock, &path));

    let path = manifest(
        dir.path(),
        "Cargo.toml",
        &format!("{PKG}\n[dependencies]\nserde_json = \"1\"\nitoa = \"1\"\n"),
    );
    assert!(
        !compatible_with(lock, &path),
        "app's entry does not list itoa"
    );
}
