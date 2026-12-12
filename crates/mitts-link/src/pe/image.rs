/*
 * Mitts Build — PE32+ image layout
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::HashMap;

use crate::{bytes::Result, coff::Object};

use super::headers::{put, write_section, OPTIONAL};
use super::{comdat, headers, imports, relocate, segments, unwind};
use crate::pe::placement::Placement;

pub(super) const IMAGE_BASE: u64 = 0x140_000_000;
pub(super) const FILE_ALIGN: u32 = 512;
pub(super) const VIRTUAL_ALIGN: u32 = 4096;
pub(super) const CODE: u32 = 0x20;
pub(super) const INITIALIZED: u32 = 0x40;
pub(super) const UNINITIALIZED: u32 = 0x80;
pub(super) const EXECUTE: u32 = 0x2000_0000;
pub(super) const READ: u32 = 0x4000_0000;
pub(super) const WRITE: u32 = 0x8000_0000;

/// The parameters `link` takes together.
pub struct ImageConfig<'a> {
    pub gc_sections: bool,
    pub forced: &'a [Vec<u8>],
    pub dll: Option<&'a super::exports::Table>,
    pub aliases: &'a super::aliases::Aliases,
    pub merges: &'a [super::merge::Rule],
}

pub(super) fn link(
    objects: &[Object<'_>],
    entry: &[u8],
    imports: &imports::Table<'_>,
    config: ImageConfig<'_>,
) -> Result<Vec<u8>> {
    let mut live = comdat::select(objects)?;
    if config.gc_sections {
        comdat::garbage_collect(
            objects,
            &mut live,
            entry,
            config.forced,
            config.aliases,
            Some(imports),
        )?;
    }
    let has_tls = objects.iter().enumerate().any(|(oid, object)| {
        object.sections.iter().enumerate().any(|(sid, section)| {
            live[oid][sid] && (section.name == b".tls" || section.name.starts_with(b".tls$"))
        })
    });
    let has_base_relocations = config.dll.is_some()
        || has_tls
        || objects.iter().enumerate().any(|(oid, object)| {
            object.sections.iter().enumerate().any(|(sid, section)| {
                live[oid][sid]
                    && section.characteristics & (CODE | INITIALIZED | UNINITIALIZED) != 0
                    && section
                        .relocations
                        .iter()
                        .any(|relocation| relocation.kind == 1)
            })
        });
    let exception_size = unwind::size(objects, &live)?;
    let groups = segments::groups(objects, &live, config.merges)?;
    let sections = groups.len()
        + usize::from(imports.data_size != 0)
        + usize::from(imports.thunk_size != 0)
        + usize::from(has_base_relocations)
        + usize::from(exception_size != 0)
        + usize::from(has_tls);
    let sections = sections + usize::from(config.dll.is_some());
    if sections == 0 || sections > 96 {
        return Err("PE output requires between 1 and 96 loadable sections".into());
    }
    let section_headers = 0x80 + 4 + 20 + 240;
    let header_size = align((section_headers + sections * 40) as u32, FILE_ALIGN)?;
    let layout = segments::place(objects, &groups, header_size)?;
    let placements = layout.placements;
    let mut file = layout.file_end;
    let mut virtual_address = layout.virtual_end;
    let thunk = if imports.thunk_size != 0 {
        let place = Placement {
            rva: virtual_address,
            file: file as usize,
            size: imports.thunk_size,
            raw_size: align(imports.thunk_size, FILE_ALIGN)?,
            section: 0,
        };
        file = file
            .checked_add(place.raw_size)
            .ok_or("PE file size overflows")?;
        virtual_address = align(
            virtual_address
                .checked_add(place.size)
                .ok_or("PE virtual address overflows")?,
            VIRTUAL_ALIGN,
        )?;
        Some(place)
    } else {
        None
    };
    let import_data = if imports.data_size != 0 {
        let place = Placement {
            rva: virtual_address,
            file: file as usize,
            size: imports.data_size,
            raw_size: align(imports.data_size, FILE_ALIGN)?,
            section: 0,
        };
        file = file
            .checked_add(place.raw_size)
            .ok_or("PE file size overflows")?;
        virtual_address = align(
            virtual_address
                .checked_add(place.size)
                .ok_or("PE virtual address overflows")?,
            VIRTUAL_ALIGN,
        )?;
        Some(place)
    } else {
        None
    };
    let exception_table = if exception_size != 0 {
        let place = Placement {
            rva: virtual_address,
            file: file as usize,
            size: exception_size,
            raw_size: align(exception_size, FILE_ALIGN)?,
            section: 0,
        };
        file = file
            .checked_add(place.raw_size)
            .ok_or("PE file size overflows")?;
        virtual_address = align(
            virtual_address
                .checked_add(place.size)
                .ok_or("PE virtual address overflows")?,
            VIRTUAL_ALIGN,
        )?;
        Some(place)
    } else {
        None
    };
    let tls_directory = if has_tls {
        let place = Placement {
            rva: virtual_address,
            file: file as usize,
            size: 48,
            raw_size: FILE_ALIGN,
            section: 0,
        };
        file = file
            .checked_add(place.raw_size)
            .ok_or("PE file size overflows")?;
        virtual_address = align(
            virtual_address
                .checked_add(place.size)
                .ok_or("PE virtual address overflows")?,
            VIRTUAL_ALIGN,
        )?;
        Some(place)
    } else {
        None
    };
    let export_table = config
        .dll
        .map(|dll| dll.place(&mut file, &mut virtual_address))
        .transpose()?;
    let tls_fixups = tls_directory.map_or_else(Vec::new, |place| {
        vec![place.rva, place.rva + 8, place.rva + 16]
    });
    let mut base_relocations = relocate::base_relocations(objects, &placements, &tls_fixups)?;
    if config.dll.is_some() {
        super::exports::make_relocatable(&mut base_relocations);
    }
    let relocation_section = if !base_relocations.is_empty() {
        let size =
            u32::try_from(base_relocations.len()).map_err(|_| "PE relocation table overflows")?;
        let place = Placement {
            rva: virtual_address,
            file: file as usize,
            size,
            raw_size: align(size, FILE_ALIGN)?,
            section: 0,
        };
        file = file
            .checked_add(place.raw_size)
            .ok_or("PE file size overflows")?;
        virtual_address = align(
            virtual_address
                .checked_add(size)
                .ok_or("PE virtual address overflows")?,
            VIRTUAL_ALIGN,
        )?;
        Some(place)
    } else {
        None
    };
    if file > 512 * 1024 * 1024 {
        return Err("PE output exceeds 512 MiB".into());
    }
    let mut definitions = super::entry::definitions(objects, &live)?;
    super::aliases::add_definitions(config.aliases, &mut definitions, Some(imports))?;
    let entry_rva = if entry.is_empty() {
        0
    } else {
        super::entry::resolve(entry, &definitions, objects, &placements)?
    };
    let mut bytes = vec![0; file as usize];
    headers::initialize(
        &mut bytes,
        sections,
        entry_rva,
        virtual_address,
        header_size,
        relocation_section.is_some(),
    );
    if config.dll.is_some() {
        super::exports::mark_dll(&mut bytes);
    }
    let optional = OPTIONAL;
    let mut ordinal = 0;
    for segment in &layout.segments {
        write_section(
            &mut bytes,
            section_headers + ordinal * 40,
            &segment.name,
            segment.place,
            segment.flags,
        );
        ordinal += 1;
    }
    for (oid, object) in objects.iter().enumerate() {
        for (sid, section) in object.sections.iter().enumerate() {
            let Some(place) = placements[oid][sid] else {
                continue;
            };
            if !section.data.is_empty() {
                bytes[place.file..place.file + section.data.len()].copy_from_slice(section.data);
            }
        }
    }
    if let Some(place) = thunk {
        write_section(
            &mut bytes,
            section_headers + ordinal * 40,
            b".text",
            place,
            CODE | EXECUTE | READ,
        );
        ordinal += 1;
    }
    let mut imported = if let Some(place) = import_data {
        write_section(
            &mut bytes,
            section_headers + ordinal * 40,
            b".idata",
            place,
            INITIALIZED | READ | WRITE,
        );
        put(&mut bytes, optional + 120, place.rva.to_le_bytes());
        put(&mut bytes, optional + 124, place.size.to_le_bytes());
        let stub = thunk.unwrap_or(place);
        imports.write(&mut bytes, place.file, place.rva, stub.file, stub.rva)?
    } else {
        HashMap::new()
    };
    if import_data.is_some() {
        ordinal += 1;
    }
    if let Some(place) = exception_table {
        write_section(
            &mut bytes,
            section_headers + ordinal * 40,
            b".pdata",
            place,
            INITIALIZED | READ,
        );
        put(&mut bytes, optional + 136, place.rva.to_le_bytes());
        put(&mut bytes, optional + 140, place.size.to_le_bytes());
        ordinal += 1;
    }
    if let Some(place) = tls_directory {
        let tls = layout
            .segments
            .iter()
            .find(|segment| segment.name == b".tls")
            .ok_or("PE TLS section was not laid out")?;
        write_section(
            &mut bytes,
            section_headers + ordinal * 40,
            b".tlsdir",
            place,
            INITIALIZED | READ | WRITE,
        );
        put(&mut bytes, optional + 184, place.rva.to_le_bytes());
        put(&mut bytes, optional + 188, 40u32.to_le_bytes());
        put(
            &mut bytes,
            place.file,
            (IMAGE_BASE + u64::from(tls.place.rva)).to_le_bytes(),
        );
        put(
            &mut bytes,
            place.file + 8,
            (IMAGE_BASE + u64::from(tls.place.rva) + u64::from(tls.place.size)).to_le_bytes(),
        );
        put(
            &mut bytes,
            place.file + 16,
            (IMAGE_BASE + u64::from(place.rva) + 40).to_le_bytes(),
        );
        let mut alignment = 5;
        for (oid, object) in objects.iter().enumerate() {
            for (sid, section) in object.sections.iter().enumerate() {
                if live[oid][sid] && (section.name == b".tls" || section.name.starts_with(b".tls$"))
                {
                    alignment = alignment.max((section.characteristics >> 20) & 0xf);
                }
            }
        }
        put(&mut bytes, place.file + 36, (alignment << 20).to_le_bytes());
        if !definitions.contains_key(b"_tls_index".as_slice()) {
            imported.insert(b"_tls_index".to_vec(), place.rva + 40);
        }
        if let Some(&(oid, sid)) = definitions.get(b"_tls_used".as_slice()) {
            let symbol = objects[oid].symbols[sid].as_ref().unwrap();
            let section = placements[oid][(symbol.section - 1) as usize]
                .ok_or("PE TLS directory is not loadable")?;
            if symbol
                .value
                .checked_add(40)
                .is_none_or(|end| end > section.size)
            {
                return Err("PE TLS directory is truncated".into());
            }
            put(
                &mut bytes,
                optional + 184,
                (section.rva + symbol.value).to_le_bytes(),
            );
        }
        ordinal += 1;
    }
    if let (Some(place), Some(dll)) = (export_table, config.dll) {
        dll.emit(
            &mut bytes,
            place,
            section_headers + ordinal * 40,
            objects,
            &placements,
            &definitions,
        )?;
        ordinal += 1;
    }
    if let Some(place) = relocation_section {
        write_section(
            &mut bytes,
            section_headers + ordinal * 40,
            b".reloc",
            place,
            INITIALIZED | READ | 0x0200_0000,
        );
        put(&mut bytes, optional + 152, place.rva.to_le_bytes());
        put(&mut bytes, optional + 156, place.size.to_le_bytes());
        bytes[place.file..place.file + base_relocations.len()].copy_from_slice(&base_relocations);
    }
    super::entry::add_image_base(&definitions, &mut imported);
    super::aliases::add_imports(config.aliases, &definitions, &mut imported)?;
    relocate::apply(
        &mut bytes,
        objects,
        &placements,
        &definitions,
        &imported,
        &layout.segments,
        IMAGE_BASE,
    )?;
    if let Some(place) = exception_table {
        unwind::write(&mut bytes, objects, &placements, place)?;
    }
    Ok(bytes)
}

pub(super) fn align(value: u32, alignment: u32) -> Result<u32> {
    value
        .checked_add(alignment - 1)
        .map(|value| value & !(alignment - 1))
        .ok_or_else(|| "PE alignment overflows".into())
}
