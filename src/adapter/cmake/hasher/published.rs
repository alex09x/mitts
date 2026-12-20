// Mitts Build — reuse object digests during one CMake build.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{Memo, Stamp};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A compile has already read its output to publish it in the CAS. An
/// archive or a link can use that digest, even inside the two-second
/// timestamp guard, if the kernel has also observed no writes. No part
/// of this table survives the build.
#[derive(Debug, Default)]
pub(in crate::adapter::cmake) struct Published {
    entries: Mutex<HashMap<PathBuf, Memo>>,
    #[cfg(target_os = "linux")]
    watch: linux::Watch,
}

impl Published {
    pub(in crate::adapter::cmake) fn begin(&self, path: &Path) -> Option<Stamp> {
        #[cfg(target_os = "linux")]
        if matches!(path.extension()?.to_str()?, "o" | "a") {
            let stamp = Stamp::of(path)?;
            if self.watch.add(path) && Stamp::of(path) == Some(stamp) {
                return Some(stamp);
            }
        }
        let _ = path;
        None
    }

    pub(in crate::adapter::cmake) fn record(&self, path: &Path, stamp: Stamp, hash: &str) {
        if Stamp::of(path) != Some(stamp) {
            return;
        }
        if let Ok(mut entries) = self.entries.lock() {
            entries.insert(
                path.to_path_buf(),
                Memo {
                    stamp,
                    hash: hash.to_owned(),
                },
            );
        }
    }

    pub(super) fn get(&self, path: &Path, stamp: Stamp) -> Option<String> {
        let entries = self.entries.lock().ok()?;
        let entry = entries.get(path)?;
        #[cfg(target_os = "linux")]
        if entry.stamp == stamp && self.watch.unchanged() {
            return Some(entry.hash.clone());
        }
        let _ = (entry, stamp);
        None
    }

    pub(super) fn forget(&self, path: &Path) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.remove(path);
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::OnceLock;

    #[derive(Debug, Default)]
    pub(super) struct Watch(OnceLock<Option<OwnedFd>>);

    impl Watch {
        pub(super) fn add(&self, path: &Path) -> bool {
            let Some(fd) = self.0.get_or_init(|| {
                // SAFETY: on success the returned descriptor is newly owned.
                let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
                (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
            }) else {
                return false;
            };
            let Ok(name) = CString::new(path.as_os_str().as_bytes()) else {
                return false;
            };
            let mask =
                libc::IN_MODIFY | libc::IN_ATTRIB | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF;
            // SAFETY: the descriptor and nul-terminated path outlive this call.
            unsafe { libc::inotify_add_watch(fd.as_raw_fd(), name.as_ptr(), mask) >= 0 }
        }

        pub(super) fn unchanged(&self) -> bool {
            let Some(Some(fd)) = self.0.get() else {
                return false;
            };
            // Never drain the queue. Any write, lost watch, overflow or error
            // invalidates the entire shortcut. Normal file hashing still works.
            let mut poll = libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one initialized pollfd, zero timeout.
            unsafe { libc::poll(&mut poll, 1, 0) == 0 }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::adapter::cmake::hasher::Hasher;
    use crate::core::hash::Sha256;
    use std::fs;

    #[test]
    fn a_write_invalidates_even_an_apparently_identical_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let obj = dir.path().join("a.o");
        fs::write(&obj, b"abc").unwrap();
        let hasher = Hasher::default();
        let before = hasher.published.begin(&obj).unwrap();
        let digest = Sha256::digest(b"abc");
        hasher.published.record(&obj, before, &digest);
        assert_eq!(hasher.published.get(&obj, before), Some(digest));
        assert_eq!(hasher.hash(&obj), Some(Sha256::digest(b"abc")));
        fs::write(&obj, b"xyz").unwrap();
        // Deliberately pass the old stamp to simulate a same-tick rewrite.
        assert!(hasher.published.get(&obj, before).is_none());
        assert_eq!(hasher.hash(&obj), Some(Sha256::digest(b"xyz")));
    }

    #[test]
    fn replaced_archive_and_untracked_inputs_are_never_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("lib.a");
        fs::write(&archive, b"old").unwrap();
        let hasher = Hasher::default();
        let published = &hasher.published;
        assert!(published.begin(&dir.path().join("input.cpp")).is_none());
        assert!(published.begin(&dir.path().join("missing.o")).is_none());
        let before = published.begin(&archive).unwrap();
        published.record(&archive, before, &Sha256::digest(b"old"));
        assert_eq!(hasher.hash(&archive), Some(Sha256::digest(b"old")));
        let replacement = dir.path().join("other");
        fs::write(&replacement, b"new").unwrap();
        fs::rename(replacement, &archive).unwrap();
        published.record(&archive, before, &Sha256::digest(b"old"));
        assert!(published
            .get(&archive, Stamp::of(&archive).unwrap())
            .is_none());
        assert!(hasher.into_memo().is_empty());
    }
}
