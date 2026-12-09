/*
 * Mitts Link — Reading and preparing archive member objects
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ops::Range;
use std::sync::OnceLock;

use crate::bytes::Result;
use crate::object::{self, Object, ObjectRead, SelectedObject};

use super::{ArchiveFile, ArchiveSource, InputFile};

pub(super) enum FileMember {
    Complete(Vec<u8>),
    Selected(Box<SelectedObject>),
}

pub(super) const MIN_ARCHIVE_HINT_BYTES: usize = 128 * 1024;
pub(super) const MAX_ARCHIVE_HINT_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_ARCHIVE_MEMBER_HINTS: usize = 4;

#[cfg(target_os = "linux")]
pub(super) struct ArchiveHints {
    pub(super) len: usize,
    pub(super) members: Vec<ArchiveHint>,
}

#[cfg(target_os = "linux")]
pub(super) struct ArchiveHint {
    pub(super) range: Range<usize>,
    pub(super) buffer: OnceLock<FileMember>,
}

#[cfg(target_os = "linux")]
pub(super) struct ReadAheadMember<'a> {
    pub(super) range: Range<usize>,
    pub(super) data: &'a FileMember,
    pub(super) object: Option<Object<'a>>,
}

impl FileMember {
    pub(super) fn read(
        range: Range<usize>,
        keep_rustc: bool,
        header: Option<[u8; 64]>,
        mut read_at: impl FnMut(usize, &mut [u8]) -> Result<()>,
    ) -> Result<FileMember> {
        let read = |offset, buffer: &mut [u8]| read_at(range.start + offset, buffer);
        let header = header.filter(|header| header.len() <= range.len());
        let selected = match header {
            Some(header) => {
                SelectedObject::read_after_header(range.len(), keep_rustc, header, read)?
            }
            None => SelectedObject::read(range.len(), keep_rustc, read)?,
        };
        if let Some(member) = selected {
            return Ok(match member {
                ObjectRead::Selected(selected) => Self::Selected(Box::new(selected)),
                ObjectRead::Complete(bytes) => Self::Complete(bytes),
            });
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(range.len())
            .map_err(|error| error.to_string())?;
        bytes.resize(range.len(), 0);
        let start = if let Some(header) = header {
            bytes[..header.len()].copy_from_slice(&header);
            header.len()
        } else {
            0
        };
        if start < bytes.len() {
            read_at(range.start + start, &mut bytes[start..])?;
        }
        Ok(Self::Complete(bytes))
    }

    pub(super) fn parse(&self, keep_rustc: bool) -> Result<Object<'_>> {
        match self {
            Self::Complete(bytes) => Object::parse_with_metadata(bytes, keep_rustc),
            Self::Selected(object) => object.parse(),
        }
    }

    pub(super) fn parse_for_preparation(&self, keep_rustc: bool) -> Result<Object<'_>> {
        match self {
            Self::Complete(bytes) => Object::parse_for_preparation(bytes, keep_rustc),
            Self::Selected(member) => member.parse_for_preparation(),
        }
    }

    fn observe(&self, file: &ArchiveFile<'_>, start: usize) {
        if !file.is_recording() {
            return;
        }
        // The proof covers all bytes consumed by the parser. The speculative
        // attempt that chose a read strategy does not need its own transcript.
        match self {
            Self::Complete(bytes) => file.observe(start, bytes),
            Self::Selected(member) => {
                member.observed_ranges(|offset, bytes| file.observe(start + offset, bytes))
            }
        }
    }
}

impl InputFile {
    pub(super) fn member_slots(&self, count: usize) -> &[OnceLock<FileMember>] {
        self.extracted
            .get_or_init(|| (0..count).map(|_| OnceLock::new()).collect())
    }

    pub fn member<'a>(
        &'a self,
        source: &mut ArchiveSource<'a>,
        count: usize,
        number: usize,
        range: Range<usize>,
        keep_rustc: bool,
        prepared: Option<Object<'a>>,
    ) -> Result<Object<'a>> {
        let file = match source {
            ArchiveSource::Memory { bytes, observed } => {
                let data = &bytes[range.clone()];
                if let Some(observed) = observed.filter(|observed| observed.valid()) {
                    object::for_each_observed_range(data, keep_rustc, |part| {
                        observed.observe(range.start + part.start..range.start + part.end)
                    })?;
                }
                return Object::parse_with_metadata(data, keep_rustc);
            }
            ArchiveSource::File(file) => file,
        };
        file.note_member(&range);
        #[cfg(target_os = "linux")]
        if let Some(member) = file.take_read_ahead(&range) {
            file.verify_opened()?;
            member.data.observe(file, range.start);
            return match member.object {
                Some(object) => Ok(object),
                None => member.data.parse(keep_rustc),
            };
        }
        let slot = &self.member_slots(count)[number];
        let start = range.start;
        let data = if let Some(data) = slot.get() {
            file.verify_opened()?;
            data
        } else {
            let read = FileMember::read(range, keep_rustc, None, |offset, buffer| {
                file.read_unobserved(offset, buffer)
            })?;
            slot.get_or_init(|| read)
        };
        data.observe(file, start);
        match prepared {
            Some(object) => Ok(object),
            None => data.parse(keep_rustc),
        }
    }
}
