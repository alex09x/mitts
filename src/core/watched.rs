/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Digests of the files a build script watches, for the checks of one command.
//!
//! `rerun-if-changed=presets` makes a whole tree an input. The check that nothing has changed
//! reads it, and when something else has, the check of the script's recorded result reads it
//! again: 0.15 s of a check that takes 2 s after an edit in another crate. A file that still
//! has the size, times and inode it was read with is not read a second time.

use crate::core::hash::Sha256;
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

static KNOWN: Mutex<Option<HashMap<PathBuf, (Stamp, String)>>> = Mutex::new(None);

/// A write just before or while a file is read can leave its times as they were on a file
/// system with coarse ones: what changed this recently is read every time.
const SETTLED_AFTER: Duration = Duration::from_secs(2);

#[derive(PartialEq, Eq)]
struct Stamp {
    size: u64,
    modified: SystemTime,
    /// When the file or anything about it last changed. A program can set `modified`, not this.
    changed: SystemTime,
    device_and_inode: (u64, u64),
}

impl Stamp {
    #[cfg(unix)]
    fn of(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).ok()?;
        let seconds = u64::try_from(meta.ctime()).ok()?;
        let nanos = u32::try_from(meta.ctime_nsec()).ok()?;
        Some(Self {
            size: meta.len(),
            modified: meta.modified().ok()?,
            changed: SystemTime::UNIX_EPOCH + Duration::new(seconds, nanos),
            device_and_inode: (meta.dev(), meta.ino()),
        })
    }

    /// Size and `modified` alone do not tell whether a file is the one that was read, so every
    /// file is read each time.
    #[cfg(not(unix))]
    fn of(_: &Path) -> Option<Self> {
        None
    }

    fn is_settled(&self) -> bool {
        let age = SystemTime::now().duration_since(self.modified.max(self.changed));
        age.is_ok_and(|age| age > SETTLED_AFTER)
    }
}

/// [`Sha256::digest_file`] of a watched file.
pub fn digest_file(path: &Path) -> Result<String> {
    let Some(before) = Stamp::of(path) else {
        return Sha256::digest_file(path);
    };
    let known = || KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((stamp, digest)) = known().get_or_insert_default().get(path) {
        if *stamp == before {
            return Ok(digest.clone());
        }
    }
    let digest = Sha256::digest_file(path)?;
    if before.is_settled() && Stamp::of(path).as_ref() == Some(&before) {
        let entry = (before, digest.clone());
        known()
            .get_or_insert_default()
            .insert(path.to_path_buf(), entry);
    }
    Ok(digest)
}

/// Digest of a watched file, or of a directory with everything in it.
pub fn digest_path(path: &Path) -> Result<String> {
    let meta = std::fs::metadata(path).with_context(|| format!("cannot read {path:?}"))?;
    match meta.is_dir() {
        true => Sha256::digest_dir_with(path, digest_file),
        false => digest_file(path),
    }
}

/// How [`metadata`] begins, to tell it from a digest.
pub const METADATA: &str = "metadata:";

/// Size, times and identity of a file. The no-change check compares these for files that are too
/// large to be read each time (`tracked_extra_files`): they differ after every write, and when
/// they do, the build looks at the contents.
pub fn metadata(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let (dev, ino) = crate::core::file_id::of(path)?.key();
    let modified = meta.modified().ok()?;
    let modified = modified.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    let size = meta.len();
    // A program can set the time of the last write, but not the one of the last change.
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::MetadataExt;
        format!("{}.{}", meta.ctime(), meta.ctime_nsec())
    };
    #[cfg(not(unix))]
    let changed = "";
    let modified = modified.as_nanos();
    Some(format!("{METADATA}{size}:{modified}:{changed}:{dev}:{ino}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// The text is replaced by one of the same length, with the time set back.
    #[test]
    fn the_time_of_a_file_alone_does_not_settle_it() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("a.toml");
        let time = SystemTime::now() - Duration::from_secs(60);
        for text in ["one", "two"] {
            fs::write(&file, text).unwrap();
            let handle = fs::File::options().write(true).open(&file).unwrap();
            let times = fs::FileTimes::new().set_modified(time);
            handle.set_times(times).unwrap();
            assert!(!Stamp::of(&file).is_some_and(|stamp| stamp.is_settled()));
            assert_eq!(digest_file(&file).unwrap(), Sha256::digest(text.as_bytes()));
        }
    }

    #[test]
    fn the_metadata_of_a_file_differs_after_a_write() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("libfoo.a");
        fs::write(&file, "one").unwrap();
        let before = metadata(&file).unwrap();
        assert!(before.starts_with(METADATA));
        assert_eq!(metadata(&file).unwrap(), before);
        fs::write(&file, "three").unwrap();
        assert_ne!(metadata(&file).unwrap(), before);
        fs::remove_file(&file).unwrap();
        assert_eq!(metadata(&file), None);
    }

    #[test]
    fn a_changed_file_is_read_again() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("presets");
        fs::create_dir_all(dir.join("inner")).unwrap();
        let file = dir.join("inner/a.toml");
        let write = |text: &str, age: u64| {
            fs::write(&file, text).unwrap();
            let time = SystemTime::now() - Duration::from_secs(age);
            let times = fs::FileTimes::new().set_modified(time);
            fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_times(times)
                .unwrap();
        };
        for (text, age) in [("one", 60), ("two", 60), ("six", 0), ("ten", 0)] {
            write(text, age);
            for _ in 0..2 {
                assert_eq!(digest_file(&file).unwrap(), Sha256::digest(text.as_bytes()));
                assert_eq!(
                    digest_path(&dir).unwrap(),
                    Sha256::digest_path_recursive(&dir).unwrap(),
                    "{text}"
                );
            }
        }
        fs::write(dir.join("b.toml"), "").unwrap();
        assert_eq!(
            digest_path(&dir).unwrap(),
            Sha256::digest_path_recursive(&dir).unwrap()
        );
        assert!(digest_path(&dir.join("none")).is_err());
    }
}
