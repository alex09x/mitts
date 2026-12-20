/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Content hashes of files with a stat memo: a file whose size, modification time, inode
//! and change time are the ones recorded keeps its recorded hash, so a no-op build reads
//! nothing it already knows. The memo persists in the build directory's state file.

use crate::core::hash::Sha256;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

mod published;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub len: u64,
    pub mtime_ns: i128,
    pub ctime_ns: i128,
    pub ino: u64,
}

impl Stamp {
    pub fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        if !meta.is_file() {
            return None;
        }
        Some(Self::from_metadata(&meta))
    }

    /// The stamp of whatever `path` resolves to, file or directory.
    pub fn of_any(path: &Path) -> Option<Self> {
        Some(Self::from_metadata(&std::fs::metadata(path).ok()?))
    }

    /// A directory's own stamp, `Some(None)` when nothing exists there, and
    /// `None` for anything else, including a symlink to a directory.
    pub fn of_dir(path: &Path) -> Option<Option<Self>> {
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() => Some(Some(Self::from_metadata(&meta))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(None),
            _ => None,
        }
    }

    #[cfg(unix)]
    fn from_metadata(meta: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Stamp {
            len: meta.len(),
            mtime_ns: i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec()),
            ctime_ns: i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec()),
            ino: meta.ino(),
        }
    }

    #[cfg(not(unix))]
    fn from_metadata(meta: &std::fs::Metadata) -> Self {
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as i128)
            .unwrap_or(0);
        Stamp {
            len: meta.len(),
            mtime_ns,
            ctime_ns: mtime_ns,
            ino: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Memo {
    pub stamp: Stamp,
    pub hash: String,
}

/// Thread-safe file hasher keyed by absolute path.
#[derive(Debug, Default)]
pub struct Hasher {
    pub(super) published: published::Published,
    pub(super) local: super::local::Collector,
    memo: Mutex<HashMap<PathBuf, Memo>>,
    pub(super) probes: super::probes::Probes,
    changed: std::sync::atomic::AtomicBool,
    // Every file this build hashed, with the stamp and hash it saw: the
    // content inputs of all keys, for the no-op snapshot.
    seen: Mutex<HashMap<PathBuf, Memo>>,
}

impl Hasher {
    pub fn with_memo(memo: HashMap<PathBuf, Memo>) -> Self {
        Hasher {
            memo: Mutex::new(memo),
            ..Self::default()
        }
    }

    /// The content hash of `path`, or `None` when it is not a readable regular file.
    pub fn hash(&self, path: &Path) -> Option<String> {
        let stamp = Stamp::of(path)?;
        let known = self
            .memo
            .lock()
            .ok()?
            .get(path)
            .filter(|memo| memo.stamp == stamp)
            .map(|memo| memo.hash.clone());
        let hash = self.hash_unmemoized(path, stamp, known)?;
        if let Ok(mut seen) = self.seen.lock() {
            seen.insert(
                path.to_path_buf(),
                Memo {
                    stamp,
                    hash: hash.clone(),
                },
            );
        }
        Some(hash)
    }

    fn hash_unmemoized(&self, path: &Path, stamp: Stamp, known: Option<String>) -> Option<String> {
        if let Some(hash) = known.or_else(|| self.published.get(path, stamp)) {
            return Some(hash);
        }
        let hash = Sha256::digest_file(path).ok()?;
        // Re-stat after reading: a file rewritten while hashed is not memoized.
        if Stamp::of(path) == Some(stamp) && !recent(stamp) {
            self.changed
                .store(true, std::sync::atomic::Ordering::Relaxed);
            self.memo.lock().ok()?.insert(
                path.to_path_buf(),
                Memo {
                    stamp,
                    hash: hash.clone(),
                },
            );
        }
        Some(hash)
    }

    /// Forgets `path` (its content is about to change).
    pub fn forget(&self, path: &Path) {
        self.published.forget(path);
        if let Ok(mut memo) = self.memo.lock() {
            memo.remove(path);
        }
    }

    pub(super) fn changed(&self) -> bool {
        self.changed.load(std::sync::atomic::Ordering::Relaxed) || self.probes.changed()
    }

    /// The files hashed so far in this build.
    pub(super) fn seen(&self) -> HashMap<PathBuf, Memo> {
        self.seen.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn into_memo(self) -> HashMap<PathBuf, Memo> {
        self.memo.into_inner().unwrap_or_default()
    }
}

/// Modified within the last two seconds: a second write in the same clock tick could leave
/// the stamp unchanged, so such a file is hashed again next time rather than memoized.
fn recent(stamp: Stamp) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as i128)
        .unwrap_or(0);
    now - stamp.mtime_ns < 2_000_000_000
}

#[cfg(test)]
mod tests {
    use super::Hasher;

    #[test]
    fn changed_content_changes_the_hash() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.h");
        std::fs::write(&file, "one").unwrap();
        let hasher = Hasher::default();
        let first = hasher.hash(&file).unwrap();
        std::fs::write(&file, "two").unwrap();
        assert_ne!(hasher.hash(&file).unwrap(), first);
        assert!(hasher.hash(&dir.path().join("missing")).is_none());
        assert!(hasher.hash(dir.path()).is_none());
    }
}
