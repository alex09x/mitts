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
use crate::core::lock::FileLock;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

mod stale;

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

/// A staging directory that is the same on every build of this unit in this checkout, held by
/// this process together with the unit's session ([`held_session`]).
///
/// rustc drops an incremental session whose tracked command-line options changed, and
/// the staging path is one of them (`--remap-path-prefix <staging>=/mitts/out/<crate>`).
/// A fresh random staging directory per build therefore made every session useless. The
/// directory is emptied before use and guarded by an exclusive lock; a concurrent build
/// of the same unit gets `None` and falls back to a private directory, without a session
/// (correct, just not incremental that time). The locks stay registered until
/// [`release_stable_staging`] (usually through a [`StableStageRelease`] guard) once the
/// unit is done with them.
pub(crate) fn stable_staging_dir(
    cas_root: &Path,
    target_dir: &Path,
    unit: &PlannedCompilationUnit,
    clean_crate: &str,
    release: bool,
    mode: BuildMode,
) -> Option<PathBuf> {
    let session = session_dir(target_dir, unit, release, mode);
    stale::prune_once(session.parent()?);
    let session_lock = FileLock::try_acquire_exclusive(&session.with_extension("lock")).ok()??;
    let (dir, stage_lock) =
        acquire_stable_staging(cas_root, target_dir, unit, clean_crate, release, mode)?;
    let held = Held {
        session,
        _locks: [session_lock, stage_lock],
    };
    HELD_STAGES.lock().unwrap().insert(dir.clone(), held);
    Some(dir)
}

struct Held {
    session: PathBuf,
    _locks: [FileLock; 2],
}

static HELD_STAGES: Mutex<BTreeMap<PathBuf, Held>> = Mutex::new(BTreeMap::new());

/// `-C incremental` directory for a compile in `staging`: the unit's session, when this
/// process holds it.
///
/// Two compilers of one crate never share it. rustc reads the last session in place and, at
/// the end, removes the older ones: the other compiler then lost files it had yet to copy
/// ("unable to copy ... No such file or directory", issue 394). The session has a lock of its
/// own because the staging directory lies in the store, which `--no-cache` and a compiler
/// wrapper make private to a process.
pub(crate) fn held_session(staging: &Path) -> Option<PathBuf> {
    let held = HELD_STAGES.lock().unwrap();
    held.get(staging).map(|held| held.session.clone())
}

/// rustc tracks the paths of linked rlibs when validating binary codegen units.
/// Hold a read-only name for each local dependency inside this invocation's
/// locked staging directory. Never update the shared artifact name in place.
pub(super) fn stable_rlib(stage: &Path, source: &Path, slot: usize) -> Option<PathBuf> {
    // Both names must live in the same target-local store. A different
    // checkout can also have a directory named .mitts-store.
    let cas = stage.parent()?.parent()?;
    if !cfg!(target_os = "linux")
        || source.extension()? != "rlib"
        || !cas.ends_with(Path::new(super::super::member_store::DIR).join("cas"))
        || source.parent()? != cas.join("artifacts")
        || !HELD_STAGES.lock().unwrap().contains_key(stage)
    {
        return None;
    }
    let meta = std::fs::symlink_metadata(source).ok()?;
    if !meta.is_file() || !meta.permissions().readonly() {
        return None;
    }
    let dir = stage.join("mitts-extern");
    std::fs::create_dir_all(&dir).ok()?;
    let alias = dir.join(format!("libdep{slot}.rlib"));
    // A failed cleanup, concurrent invocation, or unsupported filesystem
    // must fall back to the exact source rather than reuse an old alias.
    std::fs::hard_link(source, &alias).ok()?;
    Some(alias)
}

/// Releases the lock of a stable staging directory; a no-op for any other path.
pub(crate) fn release_stable_staging(dir: &Path) {
    HELD_STAGES.lock().unwrap().remove(dir);
}

/// Releases a unit's stable staging directory when the unit is done.
pub(crate) struct StableStageRelease(pub PathBuf);

impl Drop for StableStageRelease {
    fn drop(&mut self) {
        release_stable_staging(&self.0);
    }
}

fn acquire_stable_staging(
    cas_root: &Path,
    target_dir: &Path,
    unit: &PlannedCompilationUnit,
    clean_crate: &str,
    release: bool,
    mode: BuildMode,
) -> Option<(PathBuf, FileLock)> {
    // One path for `check` and `clippy` of a unit both compile with rustc: they share its
    // session. Another mode has another, so that `check` and `test` can run side by side.
    let mut identity = format!(
        "{}\n{}\n{}\nrelease={release}\nmode={:?}",
        target_dir.display(),
        session_unit(unit),
        unit.src_path.display(),
        unit.effective_mode(mode),
    );
    // A bitcode-only build of the unit is a different output; it must not share the
    // staging directory with the object-code build (`lto_plan`).
    if unit.lto_bitcode_only {
        identity.push_str("\nlto-bitcode-only");
    }
    let tmp_root = crate::core::cache_namespace::compiler_tmp(cas_root);
    std::fs::create_dir_all(&tmp_root).ok()?;
    let dir = tmp_root.join(format!(
        "stage-incr_{clean_crate}_{}",
        &Sha256::digest(identity.as_bytes())[..16]
    ));
    let lock = FileLock::try_acquire_exclusive(&dir.with_extension("lock")).ok()??;
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).ok()?;
    Some((dir, lock))
}

/// A stable view of the unit's build-script `OUT_DIR` for an incremental compile.
///
/// A workspace build script reruns after an edit, and each run's `OUT_DIR` lands in a new
/// cache directory. rustc sees that path in `--remap-path-prefix` (tracked) and would drop
/// the session again, so the incremental compile reads a hard-linked copy at
/// `<stable staging>/out` instead. Paths there are remapped to the same `/mitts/out/<crate>`
/// and dep-info under `<staging>/out` is normalised like `OUT_DIR`, so artifacts and keys
/// do not change. `None` (use `out_dir` as is) unless `staging` is a stable directory.
pub(crate) fn stable_out_dir(staging: &Path, out_dir: &Path) -> Option<PathBuf> {
    if !HELD_STAGES.lock().unwrap().contains_key(staging) || out_dir.starts_with(staging) {
        return None;
    }
    let view = staging.join("out");
    let _ = std::fs::remove_dir_all(&view);
    link_tree(out_dir, &view).ok()?;
    Some(view)
}

fn link_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            link_tree(&src, &dst)?;
        } else if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(&src)?, &dst)?;
        } else if std::fs::hard_link(&src, &dst).is_err() {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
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
