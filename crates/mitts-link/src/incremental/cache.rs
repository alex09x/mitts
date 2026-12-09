/*
 * Mitts Link — Private directory for executable layout state
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[cfg(target_os = "linux")]
use blake3::Hasher;

use super::state_image::{
    frame_image_len, prefix_proof_len, Frame, MAGIC, MAX_STATE_BYTES, PREFIX_BYTES,
};

mod recovery;
mod stage;

pub struct Cache {
    // Paths through procfs resolve in this directory even if its name is moved.
    _directory: File,
    path: PathBuf,
    history: bool,
    #[cfg(target_os = "linux")]
    owner: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SlotIdentity(u64, u64, i64, i64);

#[derive(Clone, Copy)]
enum Slot {
    Empty,
    Damaged {
        bytes: usize,
    },
    Saved {
        bytes: usize,
        modified: Option<SystemTime>,
        image: [u8; 32],
    },
    Unavailable,
}

impl Slot {
    fn bytes(self) -> usize {
        match self {
            Self::Saved { bytes, .. } | Self::Damaged { bytes } => bytes,
            _ => 0,
        }
    }

    fn write_order(self) -> (u8, Option<SystemTime>) {
        match self {
            Self::Empty => (0, None),
            Self::Damaged { .. } => (1, None),
            Self::Saved { modified, .. } => (2, modified),
            Self::Unavailable => (3, None),
        }
    }

    fn owned(self) -> bool {
        matches!(self, Self::Saved { .. } | Self::Damaged { .. })
    }

    fn same_image(self, expected: Option<&[u8]>) -> bool {
        matches!(self, Self::Saved { image, .. } if Some(image.as_slice()) == expected)
    }
}

impl Cache {
    #[cfg(target_os = "linux")]
    pub fn open(path: &Path, output: &Path, history: bool) -> Option<Self> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};

        let owner = fs::metadata("/proc/self").ok()?.uid();
        match fs::DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return None,
        }
        let directory = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)
            .ok()?;
        let metadata = directory.metadata().ok()?;
        if !metadata.is_dir() || metadata.uid() != owner || metadata.mode() & 0o077 != 0 {
            return None;
        }
        let mut identity = Hasher::new();
        // Versioned slots let different linker versions share the directory.
        identity.update(MAGIC);
        identity.update(std::env::current_dir().ok()?.as_os_str().as_encoded_bytes());
        identity.update(&[0]);
        identity.update(stable_output(output)?.as_os_str().as_encoded_bytes());
        let name = format!("layout-{}", identity.finalize());
        let path = PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd())).join(name);
        Some(Self {
            _directory: directory,
            path,
            history,
            owner,
        })
    }

    #[cfg(not(target_os = "linux"))]
    pub fn open(_path: &Path, _output: &Path, _history: bool) -> Option<Self> {
        None
    }

    #[cfg(target_os = "linux")]
    fn read_slot(&self, path: &Path) -> io::Result<File> {
        use std::os::unix::fs::OpenOptionsExt;

        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(path)?;
        if !trusted_file(&file, self.owner) {
            return Err(io::Error::from(ErrorKind::PermissionDenied));
        }
        Ok(file)
    }

    #[cfg(not(target_os = "linux"))]
    fn read_slot(&self, _path: &Path) -> io::Result<File> {
        Err(io::Error::from(ErrorKind::Unsupported))
    }

    pub(crate) fn frames(&self) -> [Option<Frame>; 2] {
        if self.has_recovery() {
            if let Some(_lock) = self.lock_slot() {
                let _ = self.recover();
            }
        }
        let primary = self.read_slot(&self.path).ok().and_then(Frame::open);
        let previous = if self.history {
            self.read_slot(&self.path.with_extension("previous"))
                .ok()
                .and_then(Frame::open)
        } else {
            None
        };
        [primary, previous]
    }

    pub fn save(&self, header: &[u8], image: &[u8]) {
        let bytes = header.len().saturating_add(image.len());
        if bytes > MAX_STATE_BYTES {
            return;
        }
        let Some(_lock) = self.lock_slot() else {
            return;
        };
        if self.recover().is_err() {
            return;
        }
        let previous = self.path.with_extension("previous");
        let paths = [self.path.as_path(), previous.as_path()];
        let slots = paths.map(|path| self.inspect(path));
        let mut order = [0, 1];
        if self.history {
            let expected = header.get(16..48);
            // If a record already describes this ELF, refresh that record
            // rather than evict a different layout. The stored digest is an
            // ordering hint only, so it cannot authorize reuse.
            order.sort_by_key(|&index| {
                (
                    !slots[index].same_image(expected),
                    slots[index].write_order(),
                )
            });
        }
        let choices = order
            .into_iter()
            .take(if self.history { 2 } else { 1 })
            .filter(|&index| !matches!(slots[index], Slot::Unavailable));
        let (index, retire) = if let Some(index) = choices
            .clone()
            .find(|&index| slots[1 - index].bytes().saturating_add(bytes) <= MAX_STATE_BYTES)
        {
            let retire = (!self.history && slots[1].owned()).then_some(paths[1]);
            (index, retire)
        } else {
            let Some(index) = choices.min() else {
                return;
            };
            // The new frame fits alone. Keep the primary name when available,
            // retiring only an owned, recognized frame under this same lock.
            (index, Some(paths[1 - index]))
        };
        let replace = slots[index].owned();
        // A newly occupied path must survive creation of an empty slot.
        let _ = self.publish_frame(paths[index], header, image, replace, retire);
    }

    fn inspect(&self, path: &Path) -> Slot {
        match self.read_slot(path) {
            Ok(mut file) => {
                let Ok(metadata) = file.metadata() else {
                    return Slot::Unavailable;
                };
                let mut prefix = [0; PREFIX_BYTES];
                if file.read_exact(&mut prefix[..MAGIC.len()]).is_err()
                    || prefix[..MAGIC.len()] != *MAGIC
                {
                    return Slot::Unavailable;
                }
                let bytes = usize::try_from(metadata.len()).unwrap_or(usize::MAX);
                let proof_len = file
                    .read_exact(&mut prefix[MAGIC.len()..])
                    .ok()
                    .and_then(|()| prefix_proof_len(&prefix));
                let Some(proof_len) = proof_len else {
                    // The original single slot supported repairing a partial
                    // header. An unrecognized alternate remains untouched.
                    return if path == self.path {
                        Slot::Damaged { bytes }
                    } else {
                        Slot::Unavailable
                    };
                };
                if frame_image_len(bytes, proof_len).is_none() {
                    return Slot::Damaged { bytes };
                }
                Slot::Saved {
                    bytes,
                    modified: metadata.modified().ok(),
                    image: *prefix
                        .last_chunk::<32>()
                        .expect("image digest in frame prefix"),
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Slot::Empty,
            Err(_) => Slot::Unavailable,
        }
    }

    #[cfg(target_os = "linux")]
    fn lock_slot(&self) -> Option<File> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;

        let file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.path.with_extension("lock"))
            .ok()?;
        if !trusted_file(&file, self.owner) {
            return None;
        }
        // The file remains open for the entire publication and releases the lock on drop.
        let acquired = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
        acquired.then_some(file)
    }

    #[cfg(not(target_os = "linux"))]
    fn lock_slot(&self) -> Option<File> {
        None
    }
}

#[cfg(target_os = "linux")]
fn metadata_identity(metadata: &fs::Metadata) -> Option<SlotIdentity> {
    use std::os::unix::fs::MetadataExt;
    metadata.is_file().then(|| {
        SlotIdentity(
            metadata.dev(),
            metadata.ino(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        )
    })
}

#[cfg(not(target_os = "linux"))]
fn metadata_identity(_metadata: &fs::Metadata) -> Option<SlotIdentity> {
    None
}

fn slot_identity(path: &Path) -> Option<SlotIdentity> {
    metadata_identity(&fs::symlink_metadata(path).ok()?)
}

#[cfg(target_os = "linux")]
fn stable_output(output: &Path) -> Option<PathBuf> {
    let name = output.file_name()?;
    let directory = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()
        .ok()?;
    // Mitts stages compiler outputs in cas/tmp/stage_* before publishing them.
    let staged = directory
        .file_name()
        .is_some_and(|name| name.as_encoded_bytes().starts_with(b"stage_"))
        && directory
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == "tmp")
        && directory
            .ancestors()
            .nth(2)
            .and_then(Path::file_name)
            .is_some_and(|name| name == "cas");
    let parent = if staged {
        let store = directory.ancestors().nth(3)?;
        if store.file_name().is_some_and(|name| name == ".mitts-store") {
            store.parent()?
        } else {
            store
        }
    } else {
        &directory
    };
    Some(parent.join(name))
}

#[cfg(target_os = "linux")]
fn trusted_file(file: &File, owner: u32) -> bool {
    file.metadata()
        .is_ok_and(|metadata| trusted_metadata(&metadata, owner))
}

#[cfg(target_os = "linux")]
fn trusted_metadata(metadata: &fs::Metadata, owner: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    metadata.is_file() && metadata.uid() == owner && metadata.mode() & 0o077 == 0
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
