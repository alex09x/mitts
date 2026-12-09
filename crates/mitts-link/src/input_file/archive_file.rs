/*
 * Mitts Link — File-backed archive reads and snapshot verification
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::cell::RefCell;
use std::fs::{File, Metadata};
use std::ops::Range;
use std::path::Path;
use std::time::SystemTime;

use super::{io_error, read_file_at, ArchiveRecord};
use crate::bytes::Result;

#[cfg(target_os = "linux")]
use super::members::ReadAheadMember;
use super::members::{MAX_ARCHIVE_HINT_BYTES, MAX_ARCHIVE_MEMBER_HINTS, MIN_ARCHIVE_HINT_BYTES};

pub struct ArchiveFile<'a> {
    pub(super) file: Option<File>,
    pub(super) size: usize,
    path: &'a Path,
    snapshot: FileSnapshot,
    observed: Option<&'a RefCell<ArchiveRecord>>,
    #[cfg(target_os = "linux")]
    read_ahead: Vec<ReadAheadMember<'a>>,
}

impl<'a> ArchiveFile<'a> {
    pub(super) fn new(
        file: File,
        path: &'a Path,
        metadata: &Metadata,
        size: usize,
        observed: Option<&'a RefCell<ArchiveRecord>>,
    ) -> Self {
        Self {
            file: Some(file),
            path,
            snapshot: FileSnapshot::from_metadata(metadata),
            size,
            observed,
            #[cfg(target_os = "linux")]
            read_ahead: Vec::new(),
        }
    }

    pub(super) fn bytes(&mut self, range: Range<usize>) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        data.try_reserve_exact(range.len())
            .map_err(|error| error.to_string())?;
        data.resize(range.len(), 0);
        self.read_at(range.start, &mut data)?;
        Ok(data)
    }

    pub(super) fn read_at(&mut self, offset: usize, data: &mut [u8]) -> Result<()> {
        self.read_unobserved(offset, data)?;
        self.observe(offset, data);
        Ok(())
    }

    pub(super) fn opened(&mut self) -> Result<&mut File> {
        if self.file.is_none() {
            let file = File::open(self.path).map_err(io_error)?;
            self.verify_file(&file)?;
            self.file = Some(file);
        }
        Ok(self.file.as_mut().expect("archive opened"))
    }

    pub(super) fn read_unobserved(&mut self, offset: usize, data: &mut [u8]) -> Result<()> {
        read_file_at(self.opened()?, offset as u64, data).map_err(io_error)
    }

    pub(super) fn is_recording(&self) -> bool {
        self.observed.is_some()
    }

    pub(super) fn observe(&self, offset: usize, data: &[u8]) {
        if let Some(observed) = self.observed {
            observed.borrow_mut().observe(offset, data);
        }
    }

    pub(super) fn note_member(&self, range: &Range<usize>) {
        if !(MIN_ARCHIVE_HINT_BYTES..=MAX_ARCHIVE_HINT_BYTES).contains(&range.len()) {
            return;
        }
        if let Some(observed) = self.observed {
            let mut record = observed.borrow_mut();
            let hints = &mut record.member_hints;
            let position = hints.partition_point(|old| {
                old.len() > range.len() || (old.len() == range.len() && old.start < range.start)
            });
            if position >= MAX_ARCHIVE_MEMBER_HINTS || hints.get(position) == Some(range) {
                return;
            }
            if hints.len() == MAX_ARCHIVE_MEMBER_HINTS {
                hints.pop();
            }
            hints.insert(position, range.clone());
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn install_read_ahead(
        &mut self,
        snapshot: &FileSnapshot,
        members: Vec<ReadAheadMember<'a>>,
    ) {
        if &self.snapshot == snapshot {
            self.read_ahead = members;
        }
    }

    pub(crate) fn has_read_ahead(&self, range: &Range<usize>) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.read_ahead.iter().any(|saved| &saved.range == range)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = range;
            false
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn take_read_ahead(&mut self, range: &Range<usize>) -> Option<ReadAheadMember<'a>> {
        let position = self
            .read_ahead
            .iter()
            .position(|member| &member.range == range)?;
        Some(self.read_ahead.swap_remove(position))
    }

    pub(super) fn verify_opened(&mut self) -> Result<()> {
        self.opened()?;
        self.verify_file(self.file.as_ref().expect("archive opened"))
    }

    pub(super) fn verify_file(&self, file: &File) -> Result<()> {
        let metadata = file.metadata().map_err(io_error)?;
        if FileSnapshot::from_metadata(&metadata) != self.snapshot {
            return Err("archive changed while linking".into());
        }
        Ok(())
    }
}

/// The file and its contents, without the change time: a build tool that hands out the
/// same archive through hard links (Mitts' store does) bumps its ctime with every new
/// link, while another link reads it.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct FileSnapshot {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl FileSnapshot {
    pub(super) fn from_metadata(metadata: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(unix)]
            identity: (metadata.dev(), metadata.ino()),
        }
    }
}

pub fn verify_incremental_snapshot(file: &File, snapshot: &Metadata) -> Result<()> {
    let current = file.metadata().map_err(io_error)?;
    if FileSnapshot::from_metadata(&current) != FileSnapshot::from_metadata(snapshot) {
        return Err("input changed while linking".into());
    }
    Ok(())
}
