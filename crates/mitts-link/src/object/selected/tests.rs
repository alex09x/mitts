/*
 * Mitts Link — Selective ELF object read tests
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;

#[test]
fn speculative_parse_has_a_budget_for_overlapping_payloads() {
    let mut headers = [[0; 64]; 4];
    let names = b"\0.text\0.shstrtab\0";
    let mut bytes = [0; 1024];
    bytes[900..900 + names.len()].copy_from_slice(names);
    for (index, name, kind, flags, offset, size) in [
        (1, 1u32, 1u32, 6u64, 128u64, 768u64),
        (2, 1, 1, 6, 128, 768),
        (3, 7, 3, 0, 900, names.len() as u64),
    ] {
        let h = &mut headers[index];
        h[0..4].copy_from_slice(&name.to_le_bytes());
        h[4..8].copy_from_slice(&kind.to_le_bytes());
        h[8..16].copy_from_slice(&flags.to_le_bytes());
        h[24..32].copy_from_slice(&offset.to_le_bytes());
        h[32..40].copy_from_slice(&size.to_le_bytes());
    }
    let table = SectionTable {
        names: 3,
        range: 0..headers.as_flattened().len(),
        header: Default::default(),
    };
    let parse = |mode| {
        Object::parse_sections(
            headers.as_flattened(),
            &table,
            bytes.len(),
            mode,
            false,
            |range| bytes.get(range),
        )
    };
    assert!(parse(ParseMode::Link).is_ok());
    assert_eq!(
        parse(ParseMode::Prepare).err().as_deref(),
        Some("ELF section payload exceeds the preparation budget")
    );
}

#[test]
fn skips_debug_payload_but_checks_its_file_bounds() {
    const TEXT: usize = 64 * 2;
    const DEBUG: usize = 64 * 3;
    const NAMES: usize = 64 * 4;
    const PAYLOAD: usize = 64 * 5;
    const DEBUG_START: usize = 1024;
    // A medium-sized object can still contain mostly unused debug data.
    let mut file = vec![0; 128 * 1024];
    file[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    file[16..18].copy_from_slice(&1u16.to_le_bytes());
    file[18..20].copy_from_slice(&62u16.to_le_bytes());
    file[20..24].copy_from_slice(&1u32.to_le_bytes());
    file[40..48].copy_from_slice(&64u64.to_le_bytes());
    file[58..60].copy_from_slice(&64u16.to_le_bytes());
    file[60..62].copy_from_slice(&4u16.to_le_bytes());
    file[62..64].copy_from_slice(&3u16.to_le_bytes());
    let strings = b"\0.text\0.debug_info\0.shstrtab\0";
    let debug_size = file.len() - DEBUG_START;
    for (offset, name, kind, flags, start, size) in [
        (TEXT, 1u32, 1u32, 6u64, PAYLOAD, 1),
        (DEBUG, 7, 1, 0, DEBUG_START, debug_size),
        (NAMES, 19, 3, 0, PAYLOAD + 1, strings.len()),
    ] {
        file[offset..offset + 4].copy_from_slice(&name.to_le_bytes());
        file[offset + 4..offset + 8].copy_from_slice(&kind.to_le_bytes());
        file[offset + 8..offset + 16].copy_from_slice(&flags.to_le_bytes());
        file[offset + 24..offset + 32].copy_from_slice(&(start as u64).to_le_bytes());
        file[offset + 32..offset + 40].copy_from_slice(&(size as u64).to_le_bytes());
    }
    file[PAYLOAD] = 0xc3;
    file[PAYLOAD + 1..PAYLOAD + 1 + strings.len()].copy_from_slice(strings);
    let read = |file: &[u8]| {
        SelectedObject::read(file.len(), false, |offset, data| {
            let end = offset + data.len();
            assert!(end <= DEBUG_START, "read omitted debug bytes at {offset}");
            data.copy_from_slice(&file[offset..end]);
            Ok(())
        })
    };
    let Some(ObjectRead::Selected(loaded)) = read(&file).unwrap() else {
        panic!("expected a selective read");
    };
    let object = loaded.parse_for_proof().unwrap();
    assert_eq!(object.sections[1].name, b".text");
    assert_eq!(object.sections[1].data, &[0xc3]);
    assert_eq!(object.sections[2].name, b".debug_info");

    let mut overlapping = file.clone();
    overlapping[DEBUG + 24..DEBUG + 32].copy_from_slice(&(PAYLOAD as u64).to_le_bytes());
    let Some(ObjectRead::Selected(loaded)) = read(&overlapping).unwrap() else {
        panic!("expected a selective read of the malformed object");
    };
    assert!(loaded.parse().is_ok());
    assert!(loaded.parse_for_proof().is_err());

    file[DEBUG + 32..DEBUG + 40].copy_from_slice(&(debug_size as u64 + 1).to_le_bytes());
    let error = read(&file).err().expect("out-of-range debug section");
    assert_eq!(Object::parse(&file).err(), Some(error));
}

const LARGE_NAME_BYTES: usize = 96 * 1024;
const METADATA: usize = 128 * 1024;
const DEBUG_START: usize = 256 * 1024;
const NAMES: usize = 64 * 6;

fn large_name_object() -> Vec<u8> {
    let mut file = vec![0; 512 * 1024];
    file[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    file[16..18].copy_from_slice(&1u16.to_le_bytes());
    file[18..20].copy_from_slice(&62u16.to_le_bytes());
    file[20..24].copy_from_slice(&1u32.to_le_bytes());
    file[40..48].copy_from_slice(&64u64.to_le_bytes());
    file[58..60].copy_from_slice(&64u16.to_le_bytes());
    file[60..62].copy_from_slice(&5u16.to_le_bytes());
    file[62..64].copy_from_slice(&4u16.to_le_bytes());
    let rustc_name = LARGE_NAME_BYTES - b".rustc\0".len();
    let debug_len = file.len() - DEBUG_START;
    for (section, name, kind, flags, start, size) in [
        (1, 1, 1u32, 6u64, METADATA - 1, 1),
        (2, rustc_name, 1, 0, METADATA, 4),
        (3, 7, 1, 0, DEBUG_START, debug_len),
        (4, 19, 3, 0, NAMES, LARGE_NAME_BYTES),
    ] {
        let offset = (section + 1) * 64;
        file[offset..offset + 4].copy_from_slice(&(name as u32).to_le_bytes());
        file[offset + 4..offset + 8].copy_from_slice(&kind.to_le_bytes());
        file[offset + 8..offset + 16].copy_from_slice(&flags.to_le_bytes());
        file[offset + 24..offset + 32].copy_from_slice(&(start as u64).to_le_bytes());
        file[offset + 32..offset + 40].copy_from_slice(&(size as u64).to_le_bytes());
    }
    let common_names = b"\0.text\0.debug_info\0.shstrtab\0";
    file[NAMES..NAMES + common_names.len()].copy_from_slice(common_names);
    file[NAMES + rustc_name..NAMES + LARGE_NAME_BYTES].copy_from_slice(b".rustc\0");
    file[METADATA - 1] = 0xc3;
    file[METADATA..METADATA + 4].copy_from_slice(b"rust");
    file
}

#[test]
fn keeps_rust_metadata_with_a_large_section_name_table() {
    let file = large_name_object();
    let mut name_bytes = 0;
    let loaded = SelectedObject::read(file.len(), true, |offset, data| {
        let end = offset + data.len();
        assert!(end <= DEBUG_START, "read omitted debug bytes at {offset}");
        name_bytes += name_bytes_in_read(offset, end);
        data.copy_from_slice(&file[offset..end]);
        Ok(())
    })
    .unwrap();
    let Some(ObjectRead::Selected(loaded)) = loaded else {
        panic!("expected a selective read");
    };
    assert_eq!(name_bytes, LARGE_NAME_BYTES);
    let object = loaded.parse().unwrap();
    assert_eq!(object.sections[1].data, &[0xc3]);
    assert_eq!(object.sections[2].name, b".rustc");
    assert_eq!(object.sections[2].data, b"rust");
    assert!(object.sections[3].data.is_empty());
}

#[test]
fn skips_large_name_probe_when_required_sections_fill_the_object() {
    let mut file = large_name_object();
    let section = 4 * 64;
    let starts_at = METADATA - 1;
    let size = file.len() - starts_at;
    file[section + 8..section + 16].copy_from_slice(&2u64.to_le_bytes());
    file[section + 24..section + 32].copy_from_slice(&(starts_at as u64).to_le_bytes());
    file[section + 32..section + 40].copy_from_slice(&(size as u64).to_le_bytes());
    let loaded = SelectedObject::read(file.len(), true, |offset, data| {
        let end = offset + data.len();
        assert!(
            end <= NAMES,
            "read large names before checking required spans"
        );
        data.copy_from_slice(&file[offset..end]);
        Ok(())
    })
    .unwrap();
    assert!(loaded.is_none());
}

#[test]
fn reuses_large_name_probe_when_rust_metadata_requires_a_complete_read() {
    let mut file = large_name_object();
    let header = 3 * 64;
    let size = file.len() - METADATA;
    file[header + 32..header + 40].copy_from_slice(&(size as u64).to_le_bytes());
    let mut name_bytes = 0;
    let prefix: [u8; 64] = file[..64].try_into().unwrap();
    let loaded = SelectedObject::read_after_header(file.len(), true, prefix, |offset, data| {
        assert!(offset >= prefix.len());
        let end = offset + data.len();
        name_bytes += name_bytes_in_read(offset, end);
        data.copy_from_slice(&file[offset..end]);
        Ok(())
    })
    .unwrap();
    let Some(ObjectRead::Complete(loaded)) = loaded else {
        panic!("expected a complete read");
    };
    assert_eq!(name_bytes, LARGE_NAME_BYTES);
    assert_eq!(loaded, file);
}

fn name_bytes_in_read(start: usize, end: usize) -> usize {
    end.min(NAMES + LARGE_NAME_BYTES)
        .saturating_sub(start.max(NAMES))
}

#[test]
fn name_probe_read_budget_counts_only_the_remaining_pieces() {
    let spans: Vec<_> = (0..MAX_READS)
        .map(|index| Span {
            file: index * 16..index * 16 + 8,
            offset: index * 8,
        })
        .collect();
    for file in [16..24, 16..21, 18..21] {
        let expected = MAX_READS + usize::from(file.start != 16) + usize::from(file.end != 24);
        let names = Names {
            bytes: vec![0; file.len()],
            file,
        };
        assert_eq!(payload_reads(&spans, Some(&names)), expected);
        let mut reads = 1;
        read_spans(&spans, Some(names), |_, _| {
            reads += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(expected, reads);
    }
}

#[test]
fn wider_gaps_are_read_only_when_the_narrow_plan_exceeds_the_read_budget() {
    let ranges = |count| (0..count).map(|index| index * 8192..index * 8192 + 16);
    let (narrow, reads) = fit_read_budget(merge_spans(ranges(MAX_READS), MERGE_GAP), None);
    assert_eq!(reads, MAX_READS);
    assert_eq!(span_bytes(&narrow), MAX_READS * 16);

    let names = Names {
        file: 8192 + 4..8192 + 9,
        bytes: vec![0; 5],
    };
    assert_eq!(payload_reads(&narrow, Some(&names)), MAX_READS + 2);
    let (wide, reads) = fit_read_budget(narrow, Some(&names));
    assert_eq!(wide.len(), 1);
    assert_eq!(wide[0].file, 0..(MAX_READS - 1) * 8192 + 16);
    assert_eq!(reads, 3);
}

#[test]
fn selective_reads_start_after_a_supplied_header() {
    let file = large_name_object();
    let header: [u8; 64] = file[..64].try_into().unwrap();
    let loaded = SelectedObject::read_after_header(file.len(), true, header, |offset, data| {
        assert!(offset >= header.len());
        data.copy_from_slice(&file[offset..offset + data.len()]);
        Ok(())
    })
    .unwrap();
    let Some(ObjectRead::Selected(loaded)) = loaded else {
        panic!("expected a selective read");
    };
    assert_eq!(loaded.parse().unwrap().sections[2].data, b"rust");
}
