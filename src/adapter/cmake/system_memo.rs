// Mitts Build — reuse stat-checked system tooling in fresh CMake directories.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::hasher::Memo;
use super::probes::Search;
use super::state::State;
use crate::core::hash::Sha256;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const LIMIT: u64 = 2 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Snapshot {
    files: HashMap<PathBuf, Memo>,
    searches: HashMap<PathBuf, Search>,
}

// Scope to the current machine and boot. Compiler installations and library
// search paths can change within a boot, so this is only a seed for the
// usual Stamp and GCC search order checks, never an action hit by itself.
pub(super) fn location(root: &Path) -> Option<PathBuf> {
    let boot = fs::read("/proc/sys/kernel/random/boot_id").ok()?;
    let scope = Sha256::digest(&boot);
    Some(root.join(format!("cmake-system-v1-{}.json", &scope[..16])))
}

fn system(path: &Path) -> bool {
    [
        "/usr/lib",
        "/usr/lib64",
        "/usr/bin",
        "/lib",
        "/lib64",
        "/bin",
    ]
    .iter()
    .any(|d| path.starts_with(d))
}

pub(super) fn seed(file: &Path, state: &mut State) -> Option<()> {
    let meta = file.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let bytes = fs::read(file).ok()?;
    let (digest, data) = bytes.split_at_checked(64)?;
    if digest != Sha256::digest(data).as_bytes() {
        return None;
    }
    let snapshot: Snapshot = serde_json::from_slice(data).ok()?;
    state.memo.extend(snapshot.files);
    state.searches.extend(snapshot.searches);
    Some(())
}

pub(super) fn save(file: &Path, state: &State) -> Option<()> {
    // Only called after a successful build started without a local state
    // file. Do not promote an existing checkout's saved state to other trees.
    let mut snapshot = Snapshot {
        files: HashMap::new(),
        searches: HashMap::new(),
    };
    for (path, memo) in &state.memo {
        if system(path) && path.canonicalize().is_ok_and(|p| system(&p)) {
            snapshot.files.insert(path.clone(), memo.clone());
        }
    }
    for (driver, search) in &state.searches {
        if system(driver) && search.system_only() {
            snapshot.searches.insert(driver.clone(), search.clone());
        }
    }
    if snapshot.files.is_empty() {
        return None;
    }
    let data = serde_json::to_vec(&snapshot).ok()?;
    if data.len() as u64 + 64 > LIMIT {
        return None;
    }
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let tmp = file.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut out = fs::File::create_new(&tmp).ok()?;
    let result = out
        .write_all(Sha256::digest(&data).as_bytes())
        .and_then(|_| out.write_all(&data))
        .and_then(|_| fs::rename(&tmp, file));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result.ok()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::adapter::cmake::hasher::{Hasher, Stamp};

    #[test]
    fn only_system_entries_survive_and_their_stamps_still_matter() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("memo");
        let system_file = Path::new("/usr/bin/env");
        let project = tmp.path().join("main.cpp");
        fs::write(&project, b"int main() {}").unwrap();
        let mut state = State::default();
        let mut stamp = Stamp::of(system_file).unwrap();
        stamp.len += 1;
        for path in [system_file, &project] {
            state.memo.insert(
                path.to_owned(),
                Memo {
                    stamp,
                    hash: "stale".into(),
                },
            );
        }
        save(&file, &state).unwrap();
        let mut loaded = State::default();
        seed(&file, &mut loaded).unwrap();
        assert_eq!(loaded.memo.len(), 1);
        assert!(!loaded.memo.contains_key(&project));
        assert_eq!(
            Hasher::with_memo(loaded.memo).hash(system_file).unwrap(),
            Sha256::digest_file(system_file).unwrap()
        );
        let mut bytes = fs::read(&file).unwrap();
        bytes[0] ^= 1;
        fs::write(&file, bytes).unwrap();
        assert!(seed(&file, &mut State::default()).is_none());
    }
}
