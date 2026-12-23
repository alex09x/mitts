/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Digests of files that are not sources: what a build script watches, assets, manifests.
//!
//! `rerun-if-changed=presets` makes a whole tree an input. The check that nothing has changed
//! reads it, the check of the script's recorded result reads it again, and the state written
//! down after the build once more: 0.2 s of a check that takes 2 s after an edit in another
//! crate. A file that still has the size, times and inode it was read with is not read a second
//! time, in this command or in a later one in the same target directory ([`remember_in`]).

use crate::core::hash::Sha256;
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

struct Known {
    stamp: Stamp,
    digest: String,
    /// The build that last asked for it and the one that read the file: see [`BUILDS`].
    used: u64,
    read: u64,
}

static KNOWN: Mutex<Option<HashMap<PathBuf, Known>>> = Mutex::new(None);
/// Counts the calls of [`remember_in`]. A process that builds in one target directory after
/// another writes to each what was used since its build began.
static BUILDS: AtomicU64 = AtomicU64::new(0);

fn known() -> MutexGuard<'static, Option<HashMap<PathBuf, Known>>> {
    KNOWN.lock().unwrap_or_else(|e| e.into_inner())
}

/// The digests in a target directory.
const FILE: &str = ".mitts-digests";
const HEADER: &str = "mitts-digests 1";
/// The files that have changed or gone keep their lines until there are this many.
const MOST: usize = 50_000;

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
    let build = BUILDS.load(Ordering::Relaxed);
    if let Some(known) = known().get_or_insert_default().get_mut(path) {
        if known.stamp == before {
            known.used = build;
            return Ok(known.digest.clone());
        }
    }
    let digest = Sha256::digest_file(path)?;
    if before.is_settled() && Stamp::of(path).as_ref() == Some(&before) {
        let entry = Known {
            stamp: before,
            digest: digest.clone(),
            used: build,
            read: build,
        };
        known()
            .get_or_insert_default()
            .insert(path.to_path_buf(), entry);
    }
    Ok(digest)
}

/// The digests known in a target directory; the new ones are added when it is dropped.
pub struct Remembered {
    file: PathBuf,
    build: u64,
}

/// Takes up what earlier commands in `target_dir` have read.
pub fn remember_in(target_dir: &Path) -> Remembered {
    let file = target_dir.join(FILE);
    let build = BUILDS.fetch_add(1, Ordering::Relaxed) + 1;
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    if let Some(lines) = text.strip_prefix(HEADER) {
        let mut known = known();
        let known = known.get_or_insert_default();
        for (path, stamp, digest) in lines.lines().filter_map(parse) {
            let entry = known.entry(path).or_insert(Known {
                stamp,
                digest,
                used: build,
                read: 0,
            });
            entry.used = build;
        }
    }
    Remembered { file, build }
}

impl Drop for Remembered {
    fn drop(&mut self) {
        let mut known = known();
        let known = known.get_or_insert_default();
        if !known.values().any(|entry| entry.read >= self.build) {
            return;
        }
        if known.len() > MOST {
            known.retain(|path, entry| Stamp::of(path).as_ref() == Some(&entry.stamp));
        }
        let mut text = HEADER.to_string();
        for (path, entry) in known.iter().filter(|(_, entry)| entry.used >= self.build) {
            if let Some(line) = line(path, &entry.stamp, &entry.digest) {
                text.push('\n');
                text += &line;
            }
        }
        let new = self.file.with_extension(std::process::id().to_string());
        if std::fs::write(&new, text).is_err() || std::fs::rename(&new, &self.file).is_err() {
            let _ = std::fs::remove_file(&new);
        }
    }
}

/// `<digest> <size> <modified> <changed> <device> <inode> <path>`, times in nanoseconds.
fn line(path: &Path, stamp: &Stamp, digest: &str) -> Option<String> {
    let path = path.to_str().filter(|path| !path.contains('\n'))?;
    let nanos =
        |time: SystemTime| Some(time.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_nanos());
    let (modified, changed) = (nanos(stamp.modified)?, nanos(stamp.changed)?);
    let (device, inode) = stamp.device_and_inode;
    let size = stamp.size;
    Some(format!(
        "{digest} {size} {modified} {changed} {device} {inode} {path}"
    ))
}

fn parse(line: &str) -> Option<(PathBuf, Stamp, String)> {
    let mut parts = line.splitn(7, ' ');
    let digest = parts
        .next()
        .filter(|digest| !digest.is_empty())?
        .to_string();
    let mut number = || parts.next()?.parse::<u64>().ok();
    let (size, modified, changed) = (number()?, number()?, number()?);
    let device_and_inode = (number()?, number()?);
    let time = |nanos| SystemTime::UNIX_EPOCH + Duration::from_nanos(nanos);
    let stamp = Stamp {
        size,
        modified: time(modified),
        changed: time(changed),
        device_and_inode,
    };
    Some((parts.next()?.into(), stamp, digest))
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

    /// A later command takes the digest of a file as it was, and reads one that has changed.
    #[test]
    fn digests_are_kept_in_the_target_directory() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("a b.toml");
        fs::write(&file, "one").unwrap();
        let Some(stamp) = Stamp::of(&file) else {
            return; // Nothing is remembered on this system.
        };
        // As if an earlier command had read "old" there.
        let old = line(&file, &stamp, "old").unwrap();
        let (path, parsed, digest) = parse(&old).unwrap();
        assert!(path == file && parsed == stamp && digest == "old");
        assert!(parse("abc 1 2 3").is_none());
        let target = |name: &str, text: &str| {
            let dir = temp.path().join(name);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join(FILE), format!("{HEADER}\n{text}\n\nbroken\n")).unwrap();
            dir
        };
        let saved = |dir: &Path| fs::read_to_string(dir.join(FILE)).unwrap();
        let first = target("first", &old);
        let remembered = remember_in(&first);
        assert_eq!(digest_file(&file).unwrap(), "old");
        // Of another length: both writes may fall into one tick of the file system's clock.
        fs::write(&file, "three").unwrap();
        assert_eq!(digest_file(&file).unwrap(), Sha256::digest(b"three"));

        // As if it had been written long ago.
        let entry = Known {
            stamp: Stamp::of(&file).unwrap(),
            digest: "new".to_string(),
            used: remembered.build,
            read: remembered.build,
        };
        known().get_or_insert_default().insert(file.clone(), entry);
        drop(remembered);
        let text = saved(&first);
        assert!(text.starts_with(HEADER) && text.contains("new ") && text.contains("a b.toml"));
        assert_eq!(fs::read_dir(&first).unwrap().count(), 1);

        // Nothing of it goes to the target directory of the next build.
        let second = target("second", "");
        let remembered = remember_in(&second);
        let other = temp.path().join("other.toml");
        fs::write(&other, "").unwrap();
        let entry = Known {
            stamp: Stamp::of(&other).unwrap(),
            digest: "other".to_string(),
            used: remembered.build,
            read: remembered.build,
        };
        known().get_or_insert_default().insert(other, entry);
        drop(remembered);
        assert!(saved(&second).contains("other.toml") && !saved(&second).contains("a b.toml"));
        assert_eq!(saved(&first), text);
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
