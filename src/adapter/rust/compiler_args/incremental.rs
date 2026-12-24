/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Profile `incremental` for workspace units, as Cargo applies it.
//!
//! The session state lives in `<target>/<debug|release>/mitts-incremental` (Cargo's own
//! `incremental/` stays Cargo's), a per-checkout scratch directory that `mitts clean`
//! removes: it is never an input of an action key and never enters the shared cache. A
//! cache hit does not touch it; a miss (an edit) hands it to rustc, which then recompiles
//! only what the edit changed instead of the whole crate.

use crate::adapter::rust::compiler::RustcInvocation;
use crate::adapter::rust::profile::UnitProfileSettings;
use crate::adapter::rust::types::{BuildMode, PlannedCompilationUnit};
use crate::core::hash::Sha256;
use std::path::{Path, PathBuf};

mod staging;
mod stale;
pub(super) use staging::stable_rlib;
pub(crate) use staging::{
    held_session, lasting_staging_dir, stable_out_dir, stable_staging_dir, staging_id,
    StableStageRelease,
};

/// Directory under `<target>/<profile>` holding Mitts' rustc incremental sessions.
pub(crate) const SESSIONS_DIR: &str = "mitts-incremental";

/// Whether `unit` compiles incrementally under `profile`: workspace units only, like Cargo,
/// so registry, git and vendored dependencies stay byte-for-byte shareable.
pub(crate) fn applies(unit: &PlannedCompilationUnit, profile: &UnitProfileSettings) -> bool {
    unit.is_workspace && profile.incremental
}

/// [`applies`] with the unit's profile resolved for this build.
pub(crate) fn unit_applies(unit: &PlannedCompilationUnit, release: bool, mode: BuildMode) -> bool {
    unit.is_workspace
        && crate::adapter::rust::profile::resolve_unit_profile_for(
            &unit.manifest_path,
            &unit.package_name,
            unit.is_workspace,
            unit.for_host,
            release,
            mode == BuildMode::Test,
            unit.workspace_root.as_deref(),
        )
        .is_ok_and(|p| applies(unit, &p))
}

/// Where the unit's sessions are.
///
/// Each mode has its own: `check`, `test` and `clippy` never use each other's sessions, and a
/// build removes the other sessions of a unit it compiles (`target_versions::sessions`). In one
/// directory the three commands removed each other's in turn, and each compiled the crate in
/// full after every edit.
fn session_dir(
    target_dir: &Path,
    unit: &PlannedCompilationUnit,
    release: bool,
    mode: BuildMode,
) -> PathBuf {
    let mode = unit.effective_mode(mode);
    let mut owner = format!("{}\nmode={mode:?}", session_unit(unit));
    // Another crate identity (`stable_metadata_key`), so not one session to wait for.
    if unit.lto_bitcode_only && mode == BuildMode::Build {
        owner.push_str("\nlto-bitcode-only");
    }
    let profile_dir = crate::adapter::rust::profile::profile_dir(release);
    target_dir
        .join(profile_dir)
        .join(SESSIONS_DIR)
        .join(format!("u{}", &Sha256::digest(owner.as_bytes())[..16]))
}

/// Unlike legacy flat rustc session names, unit directories contain no dash.
pub(crate) fn is_session_unit(entry: &std::fs::DirEntry) -> bool {
    entry.file_name().to_str().is_some_and(|s| {
        s.strip_prefix('u')
            .is_some_and(|id| id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()))
    }) && entry.file_type().is_ok_and(|t| t.is_dir())
}

/// The unit as its incremental session knows it: package name and manifest, target kind
/// and name, host or not. The package version is left out on purpose. A workspace has
/// one version of each member, and rustc tracks `CARGO_PKG_VERSION` like any other
/// `env!`, so a version bump reuses the session instead of opening a new one under
/// `mitts-incremental` and leaving the old one behind for good.
fn session_unit(unit: &PlannedCompilationUnit) -> String {
    format!(
        "{}\n{}\n{}:{}{}",
        unit.package_name,
        unit.manifest_path.display(),
        unit.kind,
        unit.target_name,
        if unit.for_host { ":host" } else { "" }
    )
}

/// A `-C metadata` value that stays the same across source edits of one unit, so rustc
/// finds its previous session. It covers what distinguishes two builds of the unit that
/// must not share a session or a crate identity: the unit (package, kind, target name,
/// host) and its crate root relative to the package (`tests/x.rs` and `benches/x.rs` share
/// a unit id), its features, the mode the action key uses (`effective_mode`), the
/// profile, the extra arguments rustc really gets (`forwarded_args`, filtered like the
/// action key: no `--workspace`, diagnostics markers, or a host unit's `--target` and
/// coverage flags), the target rustflags, the target and the toolchain.
pub(crate) fn stable_metadata_key(
    inv: &RustcInvocation,
    profile: &UnitProfileSettings,
    effective_mode: BuildMode,
    forwarded_args: &[String],
    target_rustflags: &[String],
    explicit_target: Option<&str>,
) -> String {
    let mut features: Vec<&str> = inv.features.iter().map(String::as_str).collect();
    features.sort_unstable();
    let pkg_dir = inv.unit.manifest_path.parent().unwrap_or(Path::new("."));
    let src_rel = inv
        .unit
        .src_path
        .strip_prefix(pkg_dir)
        .unwrap_or(&inv.unit.src_path);
    let toolchain = crate::adapter::rust::compiler_resolve::active_toolchain()
        .map(|t| t.toolchain.version.clone())
        .unwrap_or_default();
    // Host units compile for the host whatever `--target` says; their key leaves it out.
    let is_host = inv.unit.for_host
        || matches!(
            inv.unit.kind.as_str(),
            "proc-macro" | "custom-build" | "build-script"
        );
    let explicit_target = explicit_target.filter(|_| !is_host);
    let mut identity = format!(
        "mitts-incremental-v3\n{}\n{}\n{features:?}\n{effective_mode:?}\nrelease={}\n\
         {profile:?}\n{forwarded_args:?}\n{target_rustflags:?}\n{explicit_target:?}\n{toolchain}",
        session_unit(inv.unit),
        src_rel.display(),
        inv.release,
    );
    // `-C linker-plugin-lto` changes the output and is a tracked flag: the bitcode-only and
    // object-code builds of one unit need their own crate identity and session. Left out
    // when off, so existing sessions keep their key.
    if inv.unit.lto_bitcode_only && effective_mode == BuildMode::Build {
        identity.push_str("\nlto-bitcode-only");
    }
    Sha256::digest(identity.as_bytes())[..16].to_string()
}

#[cfg(all(test, target_os = "linux"))]
mod alias_tests;

#[cfg(test)]
mod tests {
    use super::staging::release_stable_staging;
    use super::*;

    /// Issue 394. `flock` belongs to the open file, so this process stands for two.
    #[test]
    fn a_session_is_used_by_one_compiler_at_a_time() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        let mut unit = PlannedCompilationUnit {
            package_name: "app".into(),
            target_name: "app".into(),
            kind: "lib".into(),
            is_workspace: true,
            is_primary: true,
            ..Default::default()
        };
        // Stores of their own, as two `--no-cache` builds have.
        let stage = |unit: &PlannedCompilationUnit, store: &str, mode| {
            let store = temp.path().join(store);
            stable_staging_dir(&store, &target, unit, "app", false, mode)
        };
        let first = stage(&unit, "one", BuildMode::Test).unwrap();
        let session = held_session(&first).unwrap();
        assert!(stage(&unit, "two", BuildMode::Test).is_none());
        assert!(held_session(&temp.path().join("two/private")).is_none());

        // Another command compiles into a session of its own meanwhile.
        let check = stage(&unit, "one", BuildMode::Check).unwrap();
        assert_ne!(held_session(&check).unwrap(), session);
        // Clippy lints an asked-for unit; for a dependency it is the check of `check`.
        let clippy = stage(&unit, "one", BuildMode::Clippy).unwrap();
        unit.is_primary = false;
        assert!(stage(&unit, "one", BuildMode::Clippy).is_none());

        release_stable_staging(&first);
        let next = stage(&unit, "two", BuildMode::Test).unwrap();
        assert_eq!(held_session(&next).unwrap(), session, "free again");
        for dir in [check, clippy, next] {
            release_stable_staging(&dir);
        }
    }

    #[test]
    fn the_session_identity_does_not_change_with_the_package_version() {
        let unit = |version: &str| PlannedCompilationUnit {
            package_id: format!("vb {version} (path+file:///ws)"),
            package_name: "vb".into(),
            version: version.into(),
            target_name: "vb".into(),
            kind: "lib".into(),
            manifest_path: "/ws/Cargo.toml".into(),
            ..Default::default()
        };
        assert_eq!(session_unit(&unit("2.9.0")), session_unit(&unit("2.9.1")));
    }
}
