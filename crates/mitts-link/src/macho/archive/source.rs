/*
 * Mitts Link — Positioned reads of Mach-O archive data
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::borrow::Cow;
use std::fs::File;
use std::path::Path;

#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::fs::{Metadata, OpenOptions};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::path::PathBuf;

use crate::bytes::{range, Result};

use super::super::object::arm64_range;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use super::super::object::arm64_range_at;

pub(in crate::macho) struct Source {
    storage: Storage,
    start: usize,
    pub(super) len: usize,
}

enum Storage {
    Memory(Vec<u8>),
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Indexed(Indexed),
}

/// Keep the descriptor only while indexing or reading a selected member.
/// Check its identity across each read so member data and the index agree.
#[cfg(any(target_os = "macos", target_os = "linux"))]
struct Indexed {
    path: PathBuf,
    identity: Identity,
    file: Option<File>,
}

/// The file and its contents, without the change time: a build tool that hands out the
/// same archive through hard links (Mitts' store does) bumps its ctime with every new
/// link, while another link reads it.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[derive(PartialEq, Eq)]
struct Identity([i64; 5]);

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Identity {
    fn of(metadata: &Metadata) -> Self {
        Self([
            metadata.dev() as i64,
            metadata.ino() as i64,
            metadata.size() as i64,
            metadata.mtime(),
            metadata.mtime_nsec(),
        ])
    }
}

/// A replacement FIFO must not block before its identity is checked.
#[cfg(target_os = "macos")]
const NONBLOCK: i32 = 0x0004;
#[cfg(target_os = "linux")]
const NONBLOCK: i32 = libc::O_NONBLOCK;

pub(in crate::macho) enum NotArchive {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Regular(File),
    /// Inputs without positioned reads are handled from a byte snapshot.
    Stream(File),
}

impl Source {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(in crate::macho) fn archive(
        file: File,
        path: &Path,
    ) -> Result<std::result::Result<Self, NotArchive>> {
        let metadata = file
            .metadata()
            .map_err(|error| format!("archive metadata: {error}"))?;
        if !metadata.is_file() || metadata.len() == 0 {
            return Ok(Err(NotArchive::Stream(file)));
        }
        let len = usize::try_from(metadata.len()).map_err(|_| "input is too large")?;
        let mut source = Self {
            storage: Storage::Indexed(Indexed {
                path: path.to_path_buf(),
                identity: Identity::of(&metadata),
                file: Some(file),
            }),
            start: 0,
            len,
        };
        let mut head = [0u8; 8];
        let prefix = &mut head[..len.min(8)];
        source.read_into(0, prefix)?;
        let slice = arm64_range_at(prefix, len, |offset, out| source.read_into(offset, out))?;
        source.start = slice.start;
        source.len = slice.len();
        let magic = crate::archive::MAGIC;
        if source.start != 0 && source.len >= magic.len() {
            source.read_into(0, &mut head)?;
        }
        if source.len < magic.len() || head != magic {
            let Storage::Indexed(mut indexed) = source.storage else {
                unreachable!();
            };
            let file = indexed.file.take().expect("probe keeps the file open");
            return Ok(Err(NotArchive::Regular(file)));
        }
        Ok(Ok(source))
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub(in crate::macho) fn archive(
        file: File,
        _path: &Path,
    ) -> Result<std::result::Result<Self, NotArchive>> {
        Ok(Err(NotArchive::Stream(file)))
    }

    pub(in crate::macho) fn memory(bytes: Vec<u8>) -> Result<Self> {
        let slice = arm64_range(&bytes, bytes.len())?;
        Ok(Self {
            storage: Storage::Memory(bytes),
            start: slice.start,
            len: slice.len(),
        })
    }

    pub(super) fn reopen(&mut self) -> Result<()> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Storage::Indexed(indexed) = &mut self.storage {
            if indexed.file.is_some() {
                return Ok(());
            }
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(NONBLOCK)
                .open(&indexed.path)
                .map_err(|error| format!("archive reopen: {error}"))?;
            indexed.check(&file)?;
            indexed.file = Some(file);
        }
        Ok(())
    }

    pub(super) fn close(&mut self) -> Result<()> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Storage::Indexed(indexed) = &mut self.storage {
            if let Some(file) = indexed.file.take() {
                indexed.check(&file)?;
            }
        }
        Ok(())
    }

    pub(super) fn read(&self, offset: usize, size: usize) -> Result<Cow<'_, [u8]>> {
        let at = range(offset, size, self.len)?;
        match &self.storage {
            Storage::Memory(bytes) => Ok(Cow::Borrowed(
                &bytes[self.start + at.start..self.start + at.end],
            )),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Storage::Indexed(_) => {
                let mut bytes = Vec::new();
                bytes
                    .try_reserve_exact(size)
                    .map_err(|error| format!("archive allocation failed: {error}"))?;
                bytes.resize(size, 0);
                self.read_into(offset, &mut bytes)?;
                Ok(Cow::Owned(bytes))
            }
        }
    }

    pub(super) fn read_into(&self, offset: usize, out: &mut [u8]) -> Result<()> {
        let at = range(offset, out.len(), self.len)?;
        let start = self.start + at.start;
        match &self.storage {
            Storage::Memory(bytes) => {
                out.copy_from_slice(&bytes[start..start + out.len()]);
                Ok(())
            }
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Storage::Indexed(indexed) => {
                let file = indexed.file.as_ref().ok_or("archive is not open")?;
                file.read_exact_at(out, start as u64)
                    .map_err(|error| format!("archive read failed: {error}"))
            }
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Indexed {
    fn check(&self, file: &File) -> Result<()> {
        let metadata = file
            .metadata()
            .map_err(|error| format!("archive metadata: {error}"))?;
        if Identity::of(&metadata) != self.identity {
            return Err("archive changed while it was being linked".into());
        }
        Ok(())
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    fn a_new_hard_link_keeps_the_identity_and_new_contents_change_it() {
        let dir = std::env::temp_dir().join(format!("mitts-link-identity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lib.a");
        std::fs::write(&path, b"!<arch>\n").unwrap();
        let before = Identity::of(&std::fs::metadata(&path).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::hard_link(&path, dir.join("other.a")).unwrap();
        assert!(Identity::of(&std::fs::metadata(&path).unwrap()) == before);
        std::fs::write(&path, b"!<arch>\nchanged").unwrap();
        assert!(Identity::of(&std::fs::metadata(&path).unwrap()) != before);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
