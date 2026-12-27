/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The project's own crates are built into its target directory, not into the shared cache.
//!
//! Workspace members and path dependencies change with every edit: each build of them is a
//! new version that no other build will ask for again (one project put 70 GB of its own test
//! executables into the shared store within two hours, one version per change and worktree).
//! So their outputs, build-script results and cache entries live in a store of the target
//! directory (`<target>/<profile>/.mitts-store`), which keeps one version of each: after a
//! build, the versions it replaced are removed. A build that changes nothing restores from
//! it as before, and `mitts clean` removes it with the target. The shared cache holds the
//! registry and git dependencies (and their build scripts) only.
//!
//! `MITTS_SHARE_WORKSPACE_CRATES=1` stores them in the shared cache as before: a second
//! worktree of the same commit then reuses them instead of building them again.

use super::types::PlannedCompilationUnit;
use crate::core::action_cache::{ActionCache, ActionCacheEntry};
use crate::core::cas::ContentAddressedStore;
use crate::core::lock::FileLock;
use anyhow::Result;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

mod files;
mod prune;
mod records;
pub(crate) use prune::finish as finish_pruning;

/// Set to `1` to keep the project's own crates in the shared cache.
pub const SHARE_VAR: &str = "MITTS_SHARE_WORKSPACE_CRATES";
/// The store's directory in a profile directory of the target.
pub const DIR: &str = ".mitts-store";
/// Build-script results and manifests the project has not used for this long are removed.
const UNUSED_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

/// Whether the project's own crates go to the shared cache (`MITTS_SHARE_WORKSPACE_CRATES`).
pub fn shares_workspace_crates() -> bool {
    std::env::var(SHARE_VAR).is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes"))
}

/// [`shares_workspace_crates`], or `opt` asks for it.
pub(crate) fn is_shared(opt: &super::types::RustBuildOptions) -> bool {
    opt.share_workspace_crates || shares_workspace_crates()
}

/// Whether `path` lies in a project's store (inside its target directory).
pub fn is_inside(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str() == DIR)
}

/// Whether `unit` (a workspace member or a path dependency) is kept in the project's store.
pub fn keeps_local(unit: &PlannedCompilationUnit) -> bool {
    super::unit_inputs::is_mutable_unit(unit) && !shares_workspace_crates()
}

/// The store of one profile directory of a target.
pub struct MemberStore {
    pub cas: ContentAddressedStore,
    pub ac: ActionCache,
    root: PathBuf,
    /// Held while a build uses the store; pruning needs it alone.
    lease: Option<FileLock>,
}

impl MemberStore {
    pub fn open(target_dir: &Path, profile: &str) -> Result<Self> {
        finish_pruning(target_dir);
        let root = target_dir.join(profile).join(DIR);
        let cas = ContentAddressedStore::new(root.join("cas"))?;
        let ac = ActionCache::new(root.join("ac"))?;
        let lease = FileLock::acquire_shared(&root.join(".lock")).ok();
        Ok(Self {
            cas,
            ac,
            root,
            lease,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// `name` without what changes with every version: the `-<16 hex digits>` metadata suffix
/// rustc's `-C extra-filename` puts before the extension, and whatever sits between the
/// stem and the last extension (the codegen-unit hash of `app-<hash>.app.<cgu>-cgu.0.rcgu.o`
/// object files macOS keeps for debug info).
fn without_version(name: &str) -> String {
    let (stem, ext) = match name.find('.') {
        Some(dot) => (&name[..dot], &name[name.rfind('.').unwrap_or(dot)..]),
        None => (name, ""),
    };
    let unversioned = stem
        .rsplit_once('-')
        .filter(|(_, tail)| tail.len() == 16 && tail.bytes().all(|b| b.is_ascii_hexdigit()))
        .map_or(stem, |(head, _)| head);
    format!("{unversioned}{ext}")
}

/// What an entry produces: its output paths without their version suffix. A check
/// (`.rmeta`) and a build (`.rlib`, `.rmeta`) of one library, or a binary
/// (`debug/app`) and its unit tests (`debug/deps/app-<hash>`), are different targets of
/// one unit and both stay. Debug info beside them does not make another target.
fn shape(entry: &ActionCacheEntry) -> BTreeSet<String> {
    entry
        .outputs
        .iter()
        .filter(|o| !o.relative_path.starts_with(super::split_debuginfo::PREFIX))
        .map(|o| {
            // Every component: `deps/app-<hash>.dSYM/Contents/Resources/DWARF/app-<hash>`.
            o.relative_path
                .components()
                .map(|c| without_version(&c.as_os_str().to_string_lossy()))
                .collect::<Vec<_>>()
                .join("/")
        })
        .collect()
}

fn read_entries(ac: &ActionCache) -> Vec<(PathBuf, ActionCacheEntry)> {
    crate::core::cache_layout::entries(ac.root())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter_map(|p| {
            let entry = serde_json::from_str(&fs::read_to_string(&p).ok()?).ok()?;
            Some((p, entry))
        })
        .collect()
}

fn remove_file(path: &Path) -> bool {
    crate::core::unlink::removed(path)
}

fn unused_for(path: &Path, now: SystemTime) -> bool {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| now.duration_since(t).ok())
        .is_some_and(|age| age > UNUSED_MAX_AGE)
}

#[cfg(test)]
mod tests {
    use super::prune::prune;
    use super::*;
    use crate::core::action_cache::CachedOutput;
    use std::collections::{HashMap, HashSet};

    fn entry(key: &str, id: &str, out: &str, hash: &str, executable: bool) -> ActionCacheEntry {
        ActionCacheEntry {
            action_key: key.to_string(),
            action_id: id.to_string(),
            created_at_secs: 0,
            outputs: vec![CachedOutput {
                relative_path: PathBuf::from(out),
                cas_hash: hash.to_string(),
                file_size: 1,
                executable,
            }],
            stdout: String::new(),
            stderr: String::new(),
            exit_code: 0,
            target_scopes: Vec::new(),
        }
    }

    #[test]
    fn the_version_suffix_is_what_differs_between_versions() {
        assert_eq!(
            without_version("libapp-0123456789abcdef.rlib"),
            "libapp.rlib"
        );
        assert_eq!(without_version("app-0123456789abcdef"), "app");
        assert_eq!(without_version("app-0123456789abcdef.exe"), "app.exe");
        assert_eq!(without_version("app"), "app");
        assert_eq!(without_version("my-app.pdb"), "my-app.pdb");
        // macOS debug-info objects and bundles.
        assert_eq!(
            without_version("app-0123456789abcdef.app.4f1b2c9d8e7a6b5c-cgu.0.rcgu.o"),
            without_version("app-fedcba9876543210.app.0a9b8c7d6e5f4a3b-cgu.0.rcgu.o"),
        );
        assert_eq!(without_version("app-0123456789abcdef.dSYM"), "app.dSYM");
        assert!(super::is_inside(Path::new(
            "/w/target/debug/.mitts-store/cas"
        )));
        assert!(!super::is_inside(Path::new("/home/u/.cache/mitts/cas")));
    }

    /// A bare name is that of a file in `deps`, another one a path in the target directory.
    #[test]
    fn a_replaced_output_is_removed_from_the_target_itself_only() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        let store = MemberStore::open(&target, "debug").unwrap();
        let names = [
            "libleaf-0123456789abcdef.rlib",
            "debug/deps/leaf-0123456789abcdef",
            "debug/examples/one/two",
        ];
        let of = |names: &[&str]| super::prune::Pruned {
            freed: 0,
            replaced: names.iter().map(PathBuf::from).collect(),
            kept: HashSet::new(),
            keys: HashSet::new(),
        };
        let place = || {
            let bare = target.join("debug/deps").join(names[0]);
            let files = [bare, target.join(names[1]), target.join(names[2])];
            for file in &files {
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, "text").unwrap();
            }
            files
        };
        let files = place();
        assert_eq!(store.remove_replaced_outputs(&of(&names)), 12);
        assert!(files.iter().all(|file| !file.exists()));

        let keep = temp.path().join("keep");
        fs::write(&keep, "text").unwrap();
        let above = ["../keep", "debug/../../keep", keep.to_str().unwrap()];
        assert_eq!(store.remove_replaced_outputs(&of(&above)), 0);
        assert!(keep.exists());

        #[cfg(unix)]
        for linked in ["debug/deps", "debug/examples", "debug"] {
            let files = place();
            let (dir, elsewhere) = (target.join(linked), temp.path().join("elsewhere"));
            fs::rename(&dir, &elsewhere).unwrap();
            std::os::unix::fs::symlink(&elsewhere, &dir).unwrap();
            store.remove_replaced_outputs(&of(&names));
            for file in files {
                assert_eq!(file.exists(), file.starts_with(&dir), "{linked}: {file:?}");
            }
            fs::remove_file(&dir).unwrap();
            fs::rename(&elsewhere, &dir).unwrap();
        }
    }

    #[test]
    fn a_build_keeps_the_versions_it_used_and_drops_the_ones_they_replaced() {
        // The whole store, then only what the build replaced and stored.
        keeps_used_and_drops_replaced(None);
        keeps_used_and_drops_replaced(Some(&HashSet::new()));
    }

    fn keeps_used_and_drops_replaced(stored: Option<&HashSet<String>>) {
        let dir = tempfile::tempdir().unwrap();
        let cas = ContentAddressedStore::new(dir.path().join("cas")).unwrap();
        let ac = ActionCache::new(dir.path().join("ac")).unwrap();
        let mut hashes = HashMap::new();
        for name in [
            "old-lib", "new-lib", "old-test", "new-test", "check", "other",
        ] {
            let src = dir.path().join(name);
            fs::write(&src, name).unwrap();
            hashes.insert(name, cas.store_file(&src).unwrap().0);
        }
        let h = |n: &str| hashes[n].as_str();
        let lib = "app@0.1.0::lib:app";
        let (v1, v2, v3) = ("0123456789abcdef", "fedcba9876543210", "00000000ffffffff");
        let entries = [
            entry(
                "k-old-lib",
                lib,
                &format!("libapp-{v1}.rlib"),
                h("old-lib"),
                false,
            ),
            entry(
                "k-new-lib",
                lib,
                &format!("libapp-{v2}.rlib"),
                h("new-lib"),
                false,
            ),
            // The library's unit tests: same unit, another target.
            entry(
                "k-old-test",
                lib,
                &format!("debug/deps/app-{v1}"),
                h("old-test"),
                true,
            ),
            entry(
                "k-new-test",
                lib,
                &format!("debug/deps/app-{v2}"),
                h("new-test"),
                true,
            ),
            // A check of the library, not built this time: stays.
            entry(
                "k-check",
                lib,
                &format!("libapp-{v3}.rmeta"),
                h("check"),
                false,
            ),
            // A unit this build did not touch at all: stays.
            entry(
                "k-other",
                "b@0.1.0::lib:b",
                &format!("libb-{v1}.rlib"),
                h("other"),
                false,
            ),
        ];
        for e in &entries {
            ac.put(e).unwrap();
        }
        let used: HashSet<String> = ["k-new-lib", "k-new-test"].map(String::from).into();
        prune(&cas, &ac, &used, &used, stored);

        for (key, hash, stays) in [
            ("k-old-lib", "old-lib", false),
            ("k-new-lib", "new-lib", true),
            ("k-old-test", "old-test", false),
            ("k-new-test", "new-test", true),
            ("k-check", "check", true),
            ("k-other", "other", true),
        ] {
            assert_eq!(ac.entry_path(key).is_file(), stays, "{key}");
            assert_eq!(cas.has_object(h(hash)), stays, "{hash}");
        }
    }
}
