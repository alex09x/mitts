/*
 * Mitts Link — Mach-O load commands and dyld opcode streams
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::borrow::Cow;

use crate::bytes::Result;

use super::layout::{Group, Segment};
use super::object::{padded, ARM64, MAGIC, THREAD_DESCRIPTORS};
use super::options::Options;
use super::tbd::Library;

pub(super) const BASE: u64 = 1 << 32;
pub(super) const PAGE: usize = 0x4000;
const MIN_TEXT_START: usize = 0x1000;
const MACH_HEADER_BYTES: usize = 32;
const SEGMENT_BYTES: usize = 72;
const SECTION_BYTES: usize = 80;
const DYLINKER: &str = "/usr/lib/dyld";

pub(super) fn text_start(
    segments: usize,
    sections: usize,
    libraries: &[Library],
    options: &Options,
) -> Result<usize> {
    let segments = segments + if options.dylib { 1 } else { 2 };
    // Dyld info, symbol tables, UUID, build version and room for codesign.
    let fixed = MACH_HEADER_BYTES
        + segments * SEGMENT_BYTES
        + sections * SECTION_BYTES
        + 48
        + 24
        + 80
        + 24
        + 24
        + 16;
    let image = if options.dylib {
        command_string_size(24, &dylib_name(options)?)?
    } else {
        24 + command_string_size(12, DYLINKER)?
    };
    let total = libraries
        .iter()
        .map(|library| (24, library.install_name.as_str()))
        .chain(options.rpaths.iter().map(|path| (12, path.as_str())))
        .try_fold(fixed + image, |len, (prefix, value)| {
            len.checked_add(command_string_size(prefix, value)?)
                .ok_or_else(|| String::from("Mach-O header size overflow"))
        })?;
    align(total.max(MIN_TEXT_START), MIN_TEXT_START)
}

pub(super) struct Header<'a> {
    pub segments: &'a [Segment],
    pub groups: &'a [Group],
    pub libraries: &'a [Library],
    pub linkedit: Segment,
    pub entry: Option<u64>,
    pub rebase: (u32, u32),
    pub bind: (u32, u32),
    pub weak_bind: (u32, u32),
    pub exports: (u32, u32),
    pub symbols: (u32, u32),
    pub strings: (u32, u32),
    pub definitions: u32,
    pub weak_definitions: bool,
}

pub(super) fn header(
    plan: &Header<'_>,
    options: &Options,
    text_start: usize,
    contents: &[u8],
) -> Result<Vec<u8>> {
    let mut commands = Vec::new();
    let pagezero = Segment {
        name: padded(b"__PAGEZERO"),
        address: 0,
        size: BASE,
        offset: 0,
        file_size: 0,
        protection: 0,
        flags: 0,
        groups: 0..0,
    };
    for segment in (!options.dylib)
        .then_some(&pagezero)
        .into_iter()
        .chain(plan.segments)
        .chain(std::iter::once(&plan.linkedit))
    {
        segment_command(&mut commands, segment, &plan.groups[segment.groups.clone()]);
    }
    push_words(
        &mut commands,
        &[
            0x8000_0022,
            48,
            plan.rebase.0,
            plan.rebase.1,
            plan.bind.0,
            plan.bind.1,
            plan.weak_bind.0,
            plan.weak_bind.1,
            0,
            0,
            plan.exports.0,
            plan.exports.1,
        ],
    );
    push_words(
        &mut commands,
        &[
            2,
            24,
            plan.symbols.0,
            plan.symbols.1,
            plan.strings.0,
            plan.strings.1,
        ],
    );
    push_words(
        &mut commands,
        &[
            0xb,
            80,
            0,
            0,
            0,
            plan.definitions,
            plan.definitions,
            plan.symbols.1 - plan.definitions,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ],
    );
    if options.dylib {
        let name = dylib_name(options)?;
        command_string(&mut commands, 0xd, &[24, 0, 1 << 16, 1 << 16], &name)?;
    } else {
        command_string(&mut commands, 0xe, &[12], DYLINKER)?;
    }
    for library in plan.libraries {
        command_string(
            &mut commands,
            0xc,
            &[
                24,
                2,
                library.current_version,
                library.compatibility_version,
            ],
            &library.install_name,
        )?;
    }
    for path in &options.rpaths {
        command_string(&mut commands, 0x8000_001c, &[12], path)?;
    }
    let uuid_offset = 32 + commands.len() + 8;
    push_words(&mut commands, &[0x1b, 24, 0, 0, 0, 0]);
    push_words(
        &mut commands,
        &[0x32, 24, 1, options.minimum, options.sdk, 0],
    );
    if let Some(entry) = plan.entry {
        push_words(&mut commands, &[0x8000_0028, 24]);
        push_u64(
            &mut commands,
            entry.checked_sub(BASE).ok_or("invalid Mach-O entry")?,
        );
        push_u64(&mut commands, 0);
    }

    let mut result = Vec::new();
    let count = plan.segments.len()
        + plan.libraries.len()
        + options.rpaths.len()
        + if options.dylib { 7 } else { 9 };
    let tlv = if plan
        .groups
        .iter()
        .any(|group| group.flags as u8 == THREAD_DESCRIPTORS)
    {
        0x0080_0000
    } else {
        0
    };
    let (kind, pie) = if options.dylib {
        (6, 0)
    } else {
        (2, 0x0020_0000)
    };
    let weak = (u32::from(plan.weak_definitions) << 15) | (u32::from(plan.weak_bind.1 != 0) << 16);
    push_words(
        &mut result,
        &[
            MAGIC,
            ARM64,
            0,
            kind,
            count as u32,
            commands.len() as u32,
            0x85 | pie | tlv | weak,
            0,
        ],
    );
    result.extend_from_slice(&commands);
    if result.len() > text_start {
        return Err("Mach-O load commands exceed the executable header space".into());
    }
    let mut hash = blake3::Hasher::new();
    hash.update(&result);
    hash.update(&contents[text_start..]);
    let mut uuid = *hash.finalize().as_bytes().first_chunk::<16>().unwrap();
    uuid[6] = (uuid[6] & 0x0f) | 0x80;
    uuid[8] = (uuid[8] & 0x3f) | 0x80;
    result[uuid_offset..uuid_offset + 16].copy_from_slice(&uuid);
    Ok(result)
}

fn dylib_name(options: &Options) -> Result<Cow<'_, str>> {
    if let Some(name) = &options.install_name {
        return Ok(Cow::Borrowed(name));
    }
    let name = options
        .output
        .file_name()
        .ok_or("dylib output needs a file name")?;
    Ok(Cow::Owned(format!("@rpath/{}", name.to_string_lossy())))
}

fn segment_command(bytes: &mut Vec<u8>, segment: &Segment, groups: &[Group]) {
    push_words(
        bytes,
        &[0x19, (SEGMENT_BYTES + SECTION_BYTES * groups.len()) as u32],
    );
    bytes.extend_from_slice(&segment.name);
    for value in [
        segment.address,
        segment.size,
        segment.offset as u64,
        segment.file_size as u64,
    ] {
        push_u64(bytes, value);
    }
    push_words(
        bytes,
        &[
            segment.protection,
            segment.protection,
            groups.len() as u32,
            segment.flags,
        ],
    );
    for group in groups {
        bytes.extend_from_slice(&group.name);
        bytes.extend_from_slice(&segment.name);
        push_u64(bytes, group.address);
        push_u64(bytes, group.size as u64);
        push_words(
            bytes,
            &[
                group.file_offset.unwrap_or(0) as u32,
                group.align,
                0,
                0,
                group.flags,
                0,
                0,
                0,
            ],
        );
    }
}

fn command_string(bytes: &mut Vec<u8>, kind: u32, fields: &[u32], value: &str) -> Result<()> {
    if value.as_bytes().contains(&0) {
        return Err("Mach-O path contains a NUL".into());
    }
    let len = command_string_size(8 + fields.len() * 4, value)?;
    let end = bytes
        .len()
        .checked_add(len)
        .ok_or("Mach-O header size overflow")?;
    push_words(
        bytes,
        &[
            kind,
            u32::try_from(len).map_err(|_| "Mach-O load command is too large")?,
        ],
    );
    push_words(bytes, fields);
    bytes.extend_from_slice(value.as_bytes());
    bytes.resize(end, 0);
    Ok(())
}

fn command_string_size(prefix: usize, value: &str) -> Result<usize> {
    align(prefix + value.len() + 1, 8)
}

pub(super) fn rebase(bytes: &mut Vec<u8>, segment: u8, offset: usize) {
    bytes.extend_from_slice(&[0x11, 0x20 | segment]);
    uleb(bytes, offset as u64);
    bytes.push(0x51);
}

pub(super) fn bind(
    bytes: &mut Vec<u8>,
    segment: u8,
    offset: usize,
    ordinal: Option<usize>,
    name: &[u8],
    weak: bool,
    addend: i64,
) {
    if let Some(ordinal) = ordinal {
        bytes.push(0x20);
        uleb(bytes, ordinal as u64);
    }
    bytes.push(0x40 | u8::from(weak));
    bytes.extend_from_slice(name);
    bytes.extend_from_slice(&[0, 0x51, 0x60]);
    sleb(bytes, addend);
    bytes.push(0x70 | segment);
    uleb(bytes, offset as u64);
    bytes.push(0x90);
}

pub(super) fn uleb(bytes: &mut Vec<u8>, mut value: u64) {
    loop {
        let part = value as u8 & 0x7f;
        value >>= 7;
        bytes.push(part | if value == 0 { 0 } else { 0x80 });
        if value == 0 {
            return;
        }
    }
}

fn sleb(bytes: &mut Vec<u8>, mut value: i64) {
    loop {
        let part = value as u8 & 0x7f;
        value >>= 7;
        let last = (value == 0 && part & 0x40 == 0) || (value == -1 && part & 0x40 != 0);
        bytes.push(part | if last { 0 } else { 0x80 });
        if last {
            return;
        }
    }
}

pub(super) fn align(value: usize, alignment: usize) -> Result<usize> {
    value
        .checked_add(alignment - 1)
        .map(|value| value & !(alignment - 1))
        .ok_or_else(|| "Mach-O layout overflow".into())
}

pub(super) fn push_words(bytes: &mut Vec<u8>, words: &[u32]) {
    for &word in words {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
}

pub(super) fn push_u64(bytes: &mut Vec<u8>, word: u64) {
    bytes.extend_from_slice(&word.to_le_bytes());
}
