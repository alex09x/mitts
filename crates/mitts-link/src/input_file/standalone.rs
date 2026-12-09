/*
 * Mitts Link — Preparation of independent relocatable input files
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::BTreeMap;
use std::fs;
#[cfg(target_os = "linux")]
use std::ops::Range;
#[cfg(target_os = "linux")]
use std::path::Path;
#[cfg(target_os = "linux")]
use std::sync::OnceLock;

use crate::object::Object;
use crate::workers::parallel;

use super::archive_file::FileSnapshot;
#[cfg(target_os = "linux")]
use super::members::{ArchiveHint, FileMember, ReadAheadMember, MAX_ARCHIVE_MEMBER_HINTS};
#[cfg(target_os = "linux")]
use super::ArchiveSource;
use super::{Input, InputFile};

const MAX_STANDALONE_BYTES: usize = 32 * 1024 * 1024;
#[cfg(target_os = "linux")]
const MAX_ARCHIVE_READ_AHEAD_BYTES: usize = 32 * 1024 * 1024;
const MAX_OBJECT_BYTES: usize = 8 * 1024 * 1024;
const MIN_PARALLEL_BYTES: usize = 512 * 1024;

pub struct PreparedObject<'a> {
    object: PreparedElf<'a>,
    snapshot: Option<FileSnapshot>,
}

enum PreparedElf<'a> {
    Relocatable(Object<'a>),
    #[cfg(target_os = "linux")]
    Shared(&'a [u8]),
    #[cfg(target_os = "linux")]
    ArchiveMembers(Vec<ReadAheadMember<'a>>),
}

impl<'a> PreparedObject<'a> {
    pub fn open(self, file: &'a InputFile, keep_rustc: bool) -> crate::bytes::Result<Input<'a>> {
        let input = match self.object {
            PreparedElf::Relocatable(object) => Input::Prepared(Some(object)),
            #[cfg(target_os = "linux")]
            PreparedElf::Shared(bytes) => Input::Object(bytes),
            #[cfg(target_os = "linux")]
            PreparedElf::ArchiveMembers(members) => {
                let mut opened = file.open(keep_rustc)?;
                if let (Input::Archive(ArchiveSource::File(archive)), Some(snapshot)) =
                    (&mut opened, &self.snapshot)
                {
                    archive.install_read_ahead(snapshot, members);
                }
                return Ok(opened);
            }
        };
        if self.snapshot.as_ref().is_some_and(|snapshot| {
            fs::metadata(&file.path).map_or(true, |metadata| {
                &FileSnapshot::from_metadata(&metadata) != snapshot
            })
        }) {
            return file.open(keep_rustc);
        }
        Ok(input)
    }
}

#[cfg(target_os = "linux")]
struct ArchiveJobs<'a> {
    index: usize,
    path: &'a Path,
    snapshot: FileSnapshot,
    members: &'a [ArchiveHint],
}

enum Source<'a> {
    Frozen(&'a [u8]),
    #[cfg(target_os = "linux")]
    File {
        path: &'a Path,
        buffer: &'a OnceLock<FileMember>,
        snapshot: FileSnapshot,
    },
    #[cfg(target_os = "linux")]
    Archive {
        path: &'a Path,
        snapshot: FileSnapshot,
        members: Vec<&'a ArchiveHint>,
    },
}

struct Job<'a> {
    index: usize,
    len: usize,
    source: Source<'a>,
}

pub fn prepare_objects<'a>(
    files: &'a [InputFile],
    keep_rustc: bool,
    archive_budget: &mut usize,
) -> BTreeMap<usize, PreparedObject<'a>> {
    if std::thread::available_parallelism().map_or(true, |width| width.get() < 2) {
        return BTreeMap::new();
    }
    let mut remaining_standalone = MAX_STANDALONE_BYTES;
    let mut jobs = Vec::new();
    #[cfg(target_os = "linux")]
    let mut archives = Vec::new();
    for (index, file) in files.iter().enumerate() {
        #[cfg(target_os = "linux")]
        if let Some(hints) = file.archive_hint.get() {
            if let Ok(metadata) = fs::metadata(&file.path) {
                if metadata.is_file() && metadata.len() == hints.len as u64 {
                    archives.push(ArchiveJobs {
                        index,
                        path: &file.path,
                        snapshot: FileSnapshot::from_metadata(&metadata),
                        members: &hints.members,
                    });
                }
            }
            continue;
        }
        let Some(name) = file.path.file_name().map(|name| name.as_encoded_bytes()) else {
            continue;
        };
        let shared = cfg!(target_os = "linux")
            && file.snapshot().is_none()
            && (name.ends_with(b".so") || name.windows(4).any(|part| part == b".so."));
        if !(name.ends_with(b".o") || shared) {
            continue;
        }
        if let Some(job) = Job::new(index, file) {
            if job.len == 0 || job.len > MAX_OBJECT_BYTES.min(remaining_standalone) {
                continue;
            }
            remaining_standalone -= job.len;
            jobs.push(job);
        }
    }
    let standalone_jobs = jobs.len();
    #[cfg(target_os = "linux")]
    let (archive_bytes, archive_members) = schedule_archive_members(
        &mut jobs,
        &archives,
        (*archive_budget).min(MAX_ARCHIVE_READ_AHEAD_BYTES),
    );
    #[cfg(not(target_os = "linux"))]
    let (archive_bytes, archive_members) = (0, 0);
    let standalone_bytes = MAX_STANDALONE_BYTES - remaining_standalone;
    if standalone_jobs + archive_members < 2
        || standalone_bytes + archive_bytes < MIN_PARALLEL_BYTES
    {
        return BTreeMap::new();
    }
    // Ordered archive batches share this allowance with retained read-ahead bytes.
    *archive_budget -= archive_bytes;
    parallel(
        jobs.len(),
        |index| jobs[index].len,
        |index| {
            Some(
                jobs[index]
                    .prepare(keep_rustc)
                    .map(|object| (jobs[index].index, object)),
            )
        },
    )
    .unwrap_or_default()
    .into_iter()
    .flatten()
    .collect()
}

#[cfg(target_os = "linux")]
fn schedule_archive_members<'a>(
    jobs: &mut Vec<Job<'a>>,
    archives: &[ArchiveJobs<'a>],
    allowance: usize,
) -> (usize, usize) {
    let mut remaining = allowance;
    let mut admitted = 0;
    let mut selections = vec![Vec::new(); archives.len()];
    // Give each archive a chance to prepare its largest member before scheduling extras.
    for rank in 0..MAX_ARCHIVE_MEMBER_HINTS {
        for (archive, selected) in archives.iter().zip(&mut selections) {
            let Some(member) = archive.members.get(rank) else {
                continue;
            };
            let len = member.range.len();
            if len > remaining {
                continue;
            }
            remaining -= len;
            admitted += 1;
            selected.push(member);
        }
    }
    for (archive, members) in archives.iter().zip(selections) {
        if !members.is_empty() {
            jobs.push(Job {
                index: archive.index,
                len: members.iter().map(|member| member.range.len()).sum(),
                source: Source::Archive {
                    path: archive.path,
                    snapshot: archive.snapshot.clone(),
                    members,
                },
            });
        }
    }
    (allowance - remaining, admitted)
}

impl<'a> Job<'a> {
    fn new(index: usize, input: &'a InputFile) -> Option<Self> {
        if let Some(bytes) = input.snapshot() {
            return Some(Self {
                index,
                len: bytes.len(),
                source: Source::Frozen(bytes),
            });
        }
        #[cfg(target_os = "linux")]
        {
            let metadata = fs::metadata(&input.path).ok()?;
            if !metadata.is_file() {
                return None;
            }
            let size = usize::try_from(metadata.len()).ok()?;
            Some(Self {
                index,
                len: size,
                source: Source::File {
                    path: &input.path,
                    buffer: &input.prepared,
                    snapshot: FileSnapshot::from_metadata(&metadata),
                },
            })
        }
        #[cfg(not(target_os = "linux"))]
        None
    }

    fn prepare(&self, keep_rustc: bool) -> Option<PreparedObject<'a>> {
        match &self.source {
            Source::Frozen(bytes) => Some(PreparedObject {
                object: PreparedElf::Relocatable(
                    Object::parse_for_preparation(bytes, keep_rustc).ok()?,
                ),
                snapshot: None,
            }),
            #[cfg(target_os = "linux")]
            Source::File {
                path,
                buffer,
                snapshot,
            } => {
                let file = open_snapshot(path, snapshot)?;
                let (kind, data) = prepare_buffer(&file, 0..self.len, buffer, keep_rustc)?;
                if FileSnapshot::from_metadata(&file.metadata().ok()?) != *snapshot {
                    return None;
                }
                let object = if kind == 3 {
                    let FileMember::Complete(bytes) = data else {
                        return None;
                    };
                    PreparedElf::Shared(bytes)
                } else {
                    PreparedElf::Relocatable(data.parse_for_preparation(keep_rustc).ok()?)
                };
                Some(PreparedObject {
                    object,
                    snapshot: Some(snapshot.clone()),
                })
            }
            #[cfg(target_os = "linux")]
            Source::Archive {
                path,
                snapshot,
                members,
            } => {
                use std::os::unix::fs::FileExt;

                let file = open_snapshot(path, snapshot)?;
                let mut magic = [0; 8];
                file.read_exact_at(&mut magic, 0).ok()?;
                if magic != *crate::archive::MAGIC {
                    return None;
                }
                let prepared: Vec<_> = members
                    .iter()
                    .filter_map(|member| {
                        let range = member.range.clone();
                        let (_, data) =
                            prepare_buffer(&file, range.clone(), &member.buffer, keep_rustc)?;
                        Some(ReadAheadMember {
                            range,
                            data,
                            object: data.parse_for_preparation(keep_rustc).ok(),
                        })
                    })
                    .collect();
                if prepared.is_empty()
                    || FileSnapshot::from_metadata(&file.metadata().ok()?) != *snapshot
                {
                    return None;
                }
                Some(PreparedObject {
                    object: PreparedElf::ArchiveMembers(prepared),
                    snapshot: Some(snapshot.clone()),
                })
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn open_snapshot(path: &Path, snapshot: &FileSnapshot) -> Option<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    (metadata.is_file() && FileSnapshot::from_metadata(&metadata) == *snapshot).then_some(file)
}

#[cfg(target_os = "linux")]
fn prepare_buffer<'a>(
    file: &fs::File,
    range: Range<usize>,
    buffer: &'a OnceLock<FileMember>,
    keep_rustc: bool,
) -> Option<(u8, &'a FileMember)> {
    use std::os::unix::fs::FileExt;
    let mut header = [0; 64];
    if buffer.get().is_some() || range.len() < header.len() {
        return None;
    }
    file.read_exact_at(&mut header, range.start as u64).ok()?;
    if !header.starts_with(b"\x7fELF\x02\x01\x01")
        || header[17..20] != [0, 62, 0]
        || !matches!(header[16], 1 | 3)
    {
        return None;
    }
    // Account for the selective probe and a possible whole-file read.
    let mut remaining = range.len().saturating_mul(2).saturating_add(64);
    let loaded = FileMember::read(range, keep_rustc, Some(header), |offset, bytes| {
        remaining = remaining
            .checked_sub(bytes.len())
            .ok_or("object preparation exceeded its I/O allowance")?;
        file.read_exact_at(bytes, offset as u64)
            .map_err(super::io_error)
    })
    .ok()?;
    buffer.set(loaded).ok()?;
    Some((header[16], buffer.get()?))
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
