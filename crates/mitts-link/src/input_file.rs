/*
 * Mitts Link — File-backed object and archive inputs
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod archive_file;
mod member_pool;
mod members;
mod snapshot;
mod standalone;

use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::fs::{File, Metadata};
use std::io::Read;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::archive::{self, MAGIC, THIN};
use crate::bytes::{index, Result};
use crate::object::{Object, ObjectRead, SelectedObject};
use crate::options::LibraryMode;
pub use archive_file::{verify_incremental_snapshot, ArchiveFile};
pub use member_pool::{MemberPool, PreparedMember};
use members::FileMember;
pub(crate) use members::MAX_ARCHIVE_MEMBER_HINTS;
pub use snapshot::ReadBudget;
use snapshot::{ArchiveRecord, RecordedRanges, Snapshot};
pub use standalone::{prepare_objects, PreparedObject};

// A single buffered read is usually cheaper than seeking around a small archive.
pub const EAGER_BYTES: u64 = 64 * 1024;

pub struct InputFile {
    pub path: PathBuf,
    pub mode: LibraryMode,
    contents: OnceCell<Contents>,
    #[cfg(target_os = "linux")]
    prepared: OnceLock<FileMember>,
    #[cfg(target_os = "linux")]
    archive_hint: OnceCell<members::ArchiveHints>,
    extracted: OnceCell<Vec<OnceLock<FileMember>>>,
    archive_record: OnceCell<RefCell<ArchiveRecord>>,
}

enum Contents {
    Complete(Vec<u8>),
    Selected(Box<SelectedObject>),
    Snapshot(Box<Snapshot>),
}

pub enum Input<'a> {
    Object(&'a [u8]),
    SelectedObject(&'a SelectedObject),
    Archive(ArchiveSource<'a>),
    Prepared(Option<Object<'a>>),
}

pub enum ArchiveSource<'a> {
    Memory {
        bytes: &'a [u8],
        observed: Option<&'a RecordedRanges>,
    },
    File(ArchiveFile<'a>),
}

pub fn compatible_library(path: &Path) -> Result<bool> {
    let mut file = File::open(path).map_err(io_error)?;
    let metadata = file.metadata().map_err(io_error)?;
    let size = index(metadata.len())?;
    let mut header = [0; 20];
    if size < header.len() {
        return Ok(true);
    }
    file.read_exact(&mut header).map_err(io_error)?;
    if header.starts_with(MAGIC) {
        let mut source = ArchiveSource::File(ArchiveFile::new(file, path, &metadata, size, None));
        let member = archive::first_elf_header(&mut source)?;
        source.verify()?;
        return Ok(member.is_none_or(|header| x86_64_elf(&header)));
    }
    Ok(!header.starts_with(b"\x7fELF") || x86_64_elf(&header))
}

fn x86_64_elf(header: &[u8; 20]) -> bool {
    header[4] == 2 && header[5] == 1 && header[18..20] == [62, 0]
}

impl InputFile {
    pub fn new(path: PathBuf, mode: LibraryMode) -> Self {
        Self {
            path,
            mode,
            contents: OnceCell::new(),
            #[cfg(target_os = "linux")]
            prepared: OnceLock::new(),
            #[cfg(target_os = "linux")]
            archive_hint: OnceCell::new(),
            extracted: OnceCell::new(),
            archive_record: OnceCell::new(),
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn hint_archive_members(
        &self,
        archive_len: usize,
        ranges: impl IntoIterator<Item = Range<usize>>,
    ) {
        let mut planned: Vec<members::ArchiveHint> = Vec::new();
        for range in ranges.into_iter().take(MAX_ARCHIVE_MEMBER_HINTS) {
            if (members::MIN_ARCHIVE_HINT_BYTES..=members::MAX_ARCHIVE_HINT_BYTES)
                .contains(&range.len())
                && range.start >= MAGIC.len()
                && range.end <= archive_len
                && !planned.iter().any(|hint| hint.range == range)
            {
                planned.push(members::ArchiveHint {
                    range,
                    buffer: OnceLock::new(),
                });
            }
        }
        if !planned.is_empty() {
            let _ = self.archive_hint.set(members::ArchiveHints {
                len: archive_len,
                members: planned,
            });
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn has_buffered_contents(&self) -> bool {
        self.contents.get().is_some()
    }

    pub fn open(&self, keep_rustc: bool) -> Result<Input<'_>> {
        if let Some(contents @ Contents::Snapshot(_)) = self.contents.get() {
            return Ok(contents.as_input());
        }
        let mut file = File::open(&self.path).map_err(io_error)?;
        let snapshot = file.metadata().map_err(io_error)?;
        let size = index(snapshot.len())?;
        let mut prefix = None;
        if snapshot.is_file() && snapshot.len() > EAGER_BYTES {
            let mut magic = [0; 8];
            if let Err(error) = file.read_exact(&mut magic) {
                verify_input_snapshot(&file, &snapshot)?;
                return Err(io_error(error));
            }
            if magic == MAGIC {
                let observed = self.archive_record.get();
                if let Some(observed) = observed {
                    let mut record = observed.borrow_mut();
                    record.reset(size);
                    record.observe(0, &magic);
                }
                return Ok(Input::Archive(ArchiveSource::File(ArchiveFile::new(
                    file, &self.path, &snapshot, size, observed,
                ))));
            }
            if magic == THIN {
                return Err("thin archives are unsupported".into());
            }
            if magic.starts_with(b"\x7fELF") {
                let selected = SelectedObject::read(size, keep_rustc, |offset, buffer| {
                    read_file_at(&mut file, offset as u64, buffer).map_err(io_error)
                });
                match selected {
                    Ok(Some(object)) => {
                        verify_input_snapshot(&file, &snapshot)?;
                        let contents = self.contents.get_or_init(|| match object {
                            ObjectRead::Selected(selected) => {
                                Contents::Selected(Box::new(selected))
                            }
                            ObjectRead::Complete(bytes) => Contents::Complete(bytes),
                        });
                        return Ok(contents.as_input());
                    }
                    Err(error) => {
                        verify_input_snapshot(&file, &snapshot)?;
                        return Err(error);
                    }
                    Ok(None) => {}
                }
                // The non-Unix positional read uses the file cursor.
                #[cfg(not(unix))]
                {
                    use std::io::{Seek, SeekFrom};
                    file.seek(SeekFrom::Start(magic.len() as u64))
                        .map_err(io_error)?;
                }
            }
            prefix = Some(magic);
        }
        let mut data = Vec::new();
        data.try_reserve_exact(size)
            .map_err(|error| error.to_string())?;
        if let Some(prefix) = prefix {
            data.extend_from_slice(&prefix);
        }
        let read = file.read_to_end(&mut data);
        if prefix.is_some() {
            verify_input_snapshot(&file, &snapshot)?;
        }
        read.map_err(io_error)?;
        if data.starts_with(THIN) {
            return Err("thin archives are unsupported".into());
        }
        Ok(self
            .contents
            .get_or_init(|| Contents::Complete(data))
            .as_input())
    }
}

impl Contents {
    fn as_input(&self) -> Input<'_> {
        let (bytes, observed) = match self {
            Self::Selected(object) => return Input::SelectedObject(object),
            Self::Complete(bytes) => (bytes, None),
            Self::Snapshot(snapshot) => (&snapshot.bytes, Some(&snapshot.archive_reads)),
        };
        if bytes.starts_with(MAGIC) {
            if let Some(observed) = observed {
                observed.observe(0..MAGIC.len());
            }
            Input::Archive(ArchiveSource::Memory { bytes, observed })
        } else {
            Input::Object(bytes)
        }
    }
}

impl<'a> ArchiveSource<'a> {
    pub fn len(&self) -> usize {
        match self {
            Self::Memory { bytes, .. } => bytes.len(),
            Self::File(file) => file.size,
        }
    }

    pub fn bytes(&mut self, range: Range<usize>) -> Result<Cow<'a, [u8]>> {
        match self {
            Self::Memory { bytes, observed } => {
                if let Some(observed) = observed {
                    observed.observe(range.clone());
                }
                Ok(Cow::Borrowed(&bytes[range]))
            }
            Self::File(file) => file.bytes(range).map(Cow::Owned),
        }
    }

    pub fn read<const N: usize>(&mut self, offset: usize) -> Result<[u8; N]> {
        let mut data = [0; N];
        match self {
            Self::Memory { bytes, observed } => {
                let range = offset..offset + N;
                if let Some(observed) = observed {
                    observed.observe(range.clone());
                }
                data.copy_from_slice(&bytes[range]);
            }
            Self::File(file) => file.read_at(offset, &mut data)?,
        }
        Ok(data)
    }

    pub fn verify(&self) -> Result<()> {
        if let Self::File(file) = self {
            if let Some(open) = &file.file {
                file.verify_file(open)?;
            }
        }
        Ok(())
    }

    pub fn release(&mut self) -> Result<()> {
        self.verify()?;
        if let Self::File(file) = self {
            file.file = None;
        }
        Ok(())
    }
}

#[cfg(unix)]
pub fn read_file_at(file: &mut File, offset: u64, data: &mut [u8]) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.read_exact_at(data, offset)
}

#[cfg(not(unix))]
pub fn read_file_at(file: &mut File, offset: u64, data: &mut [u8]) -> std::io::Result<()> {
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(data)
}

fn io_error(error: std::io::Error) -> String {
    error.to_string()
}

fn verify_input_snapshot(file: &File, snapshot: &Metadata) -> Result<()> {
    let current = file.metadata().map_err(io_error)?;
    if current.len() != snapshot.len() || current.modified().ok() != snapshot.modified().ok() {
        return Err("input changed while linking".into());
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
