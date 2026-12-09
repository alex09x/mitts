/*
 * Mitts Link — Selective reads of ELF relocatable objects
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ops::Range;

use super::{section_name_range, section_payload, Object, ParseMode, SectionTable};
use crate::bytes::{u16_at, Result};

// Avoid probing small objects that cost little to read in one call.
const MIN_OBJECT_BYTES: usize = 64 * 1024;
const MIN_BYTES_SAVED: usize = 32 * 1024;
const MAX_READS: usize = 16;
const MERGE_GAP: usize = 4 * 1024;
const MAX_MERGE_GAP: usize = 16 * 1024;
const SMALL_NAME_TABLE: usize = 64 * 1024;

pub struct SelectedObject {
    header: [u8; 64],
    table: SectionTable,
    headers: Vec<u8>,
    size: usize,
    keep_rustc: bool,
    spans: Vec<Span>,
    bytes: Vec<u8>,
}

pub enum ObjectRead {
    Selected(SelectedObject),
    Complete(Vec<u8>),
}

struct Span {
    file: Range<usize>,
    offset: usize,
}

struct Names {
    file: Range<usize>,
    bytes: Vec<u8>,
}

impl SelectedObject {
    pub fn read(
        size: usize,
        keep_rustc: bool,
        mut read_at: impl FnMut(usize, &mut [u8]) -> Result<()>,
    ) -> Result<Option<ObjectRead>> {
        if size < MIN_OBJECT_BYTES {
            return Ok(None);
        }
        let mut header = [0; 64];
        read_at(0, &mut header)?;
        Self::read_after_header(size, keep_rustc, header, read_at)
    }

    pub(crate) fn read_after_header(
        size: usize,
        keep_rustc: bool,
        header: [u8; 64],
        mut read_at: impl FnMut(usize, &mut [u8]) -> Result<()>,
    ) -> Result<Option<ObjectRead>> {
        if size < MIN_OBJECT_BYTES
            || !header.starts_with(b"\x7fELF\x02\x01\x01")
            || u16_at(&header, 16)? != 1
        {
            return Ok(None);
        }
        let mut read_at = |offset, bytes: &mut [u8]| {
            if offset >= header.len() {
                return read_at(offset, bytes);
            }
            let from_header = bytes.len().min(header.len() - offset);
            bytes[..from_header].copy_from_slice(&header[offset..offset + from_header]);
            if from_header < bytes.len() {
                read_at(offset + from_header, &mut bytes[from_header..])?;
            }
            Ok(())
        };
        let table = SectionTable::read_with(&header, size, |start| {
            let mut first = [0; 64];
            read_at(start, &mut first)?;
            Ok(first)
        })?;
        let mut headers = vec![0; table.range.len()];
        read_at(table.range.start, &mut headers)?;
        let header_bytes = headers.len() + header.len();
        let names = if keep_rustc {
            let (section_headers, _) = headers.as_chunks::<64>();
            let file = section_name_range(section_headers, table.names, size)?;
            let base_cost = file.len().saturating_add(header_bytes);
            if size.saturating_sub(base_cost) < MIN_BYTES_SAVED {
                return Ok(None);
            }
            if file.len() > SMALL_NAME_TABLE {
                // Skip an expensive probe when the mandatory sections already
                // rule out selective reading. These spans include the names.
                let required = spans(&headers, size, &[])?;
                let required_bytes = span_bytes(&required).saturating_add(header_bytes);
                if size.saturating_sub(required_bytes) < MIN_BYTES_SAVED {
                    return Ok(None);
                }
            }
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(file.len())
                .map_err(|error| error.to_string())?;
            bytes.resize(file.len(), 0);
            read_at(file.start, &mut bytes)?;
            Some(Names { file, bytes })
        } else {
            None
        };
        let spans = spans(
            &headers,
            size,
            names.as_ref().map_or(&[], |names| names.bytes.as_slice()),
        )?;
        let (spans, reads) = fit_read_budget(spans, names.as_ref());
        let payload_size = span_bytes(&spans);
        let bytes_read = payload_size.saturating_add(header_bytes);
        if reads > MAX_READS || size.saturating_sub(bytes_read) < MIN_BYTES_SAVED {
            // Reuse a large probe if .rustc changed the read plan.
            if names
                .as_ref()
                .is_some_and(|names| names.file.len() > SMALL_NAME_TABLE)
            {
                let full = Span {
                    file: 0..size,
                    offset: 0,
                };
                let bytes = read_spans(&[full], names, read_at)?;
                return Ok(Some(ObjectRead::Complete(bytes)));
            }
            return Ok(None);
        }
        let bytes = read_spans(&spans, names, read_at)?;
        Ok(Some(ObjectRead::Selected(Self {
            header,
            table,
            headers,
            size,
            keep_rustc,
            spans,
            bytes,
        })))
    }

    pub fn parse(&self) -> Result<Object<'_>> {
        self.parse_with_mode(ParseMode::Link)
    }

    pub fn parse_for_preparation(&self) -> Result<Object<'_>> {
        self.parse_with_mode(ParseMode::Prepare)
    }

    pub(crate) fn parse_for_proof(&self) -> Result<Object<'_>> {
        super::section_ranges(&self.table, &self.headers, self.size)
            .ok_or("overlapping or out-of-range ELF sections")?;
        self.parse_with_mode(ParseMode::Proof)
    }

    fn parse_with_mode(&self, mode: ParseMode) -> Result<Object<'_>> {
        Object::parse_sections(
            &self.headers,
            self.table.names,
            self.size,
            mode,
            self.keep_rustc,
            |range| self.payload(range),
        )
    }

    pub fn observed_ranges(&self, mut observe: impl FnMut(usize, &[u8])) {
        observe(0, &self.header);
        observe(self.table.range.start, &self.headers);
        for span in &self.spans {
            observe(
                span.file.start,
                &self.bytes[span.offset..span.offset + span.file.len()],
            );
        }
    }

    fn payload(&self, range: Range<usize>) -> Option<&[u8]> {
        let index = self
            .spans
            .partition_point(|span| span.file.end <= range.start);
        let span = self.spans.get(index)?;
        if span.file.start > range.start || span.file.end < range.end {
            return None;
        }
        let start = span.offset + (range.start - span.file.start);
        self.bytes.get(start..start + range.len())
    }
}

fn span_bytes(spans: &[Span]) -> usize {
    spans.last().map_or(0, |span| span.offset + span.file.len())
}

fn locate_name_probe(spans: &[Span], names: &Names) -> Option<(usize, Range<usize>)> {
    spans.iter().enumerate().find_map(|(index, span)| {
        if names.file.start < span.file.start || names.file.end > span.file.end {
            return None;
        }
        let start = names.file.start - span.file.start;
        Some((index, start..start + names.file.len()))
    })
}

fn payload_reads(spans: &[Span], names: Option<&Names>) -> usize {
    let Some(names) = names else {
        return spans.len();
    };
    match locate_name_probe(spans, names) {
        // The probe replaces this span's read. Count the remaining pieces.
        Some((index, range)) => {
            spans.len()
                + usize::from(range.start != 0)
                + usize::from(range.end != spans[index].file.len())
        }
        None => spans.len() + 1,
    }
}

fn fit_read_budget(spans: Vec<Span>, names: Option<&Names>) -> (Vec<Span>, usize) {
    let reads = payload_reads(&spans, names);
    if reads <= MAX_READS {
        return (spans, reads);
    }
    let spans = merge_spans(spans.into_iter().map(|span| span.file), MAX_MERGE_GAP);
    let reads = payload_reads(&spans, names);
    (spans, reads)
}

fn read_spans(
    spans: &[Span],
    names: Option<Names>,
    mut read_at: impl FnMut(usize, &mut [u8]) -> Result<()>,
) -> Result<Vec<u8>> {
    let size = span_bytes(spans);
    let saved = names
        .as_ref()
        .and_then(|names| locate_name_probe(spans, names));
    let mut bytes = names.map_or_else(Vec::new, |names| names.bytes);
    bytes
        .try_reserve_exact(size.saturating_sub(bytes.len()))
        .map_err(|error| error.to_string())?;
    bytes.resize(size, 0);
    if let Some((index, range)) = &saved {
        bytes.copy_within(..range.len(), spans[*index].offset + range.start);
    }
    for (index, span) in spans.iter().enumerate() {
        let target = &mut bytes[span.offset..span.offset + span.file.len()];
        if let Some((_, range)) = saved
            .as_ref()
            .filter(|(saved_index, _)| *saved_index == index)
        {
            if range.start != 0 {
                read_at(span.file.start, &mut target[..range.start])?;
            }
            if range.end != target.len() {
                read_at(span.file.start + range.end, &mut target[range.end..])?;
            }
        } else {
            read_at(span.file.start, target)?;
        }
    }
    Ok(bytes)
}

fn spans(table: &[u8], size: usize, names: &[u8]) -> Result<Vec<Span>> {
    let (headers, _) = table.as_chunks::<64>();
    let mut ranges = Vec::new();
    for header in headers {
        let payload = section_payload(header, headers, size, names)?;
        if !payload.is_empty() {
            ranges.push(payload);
        }
    }
    ranges.sort_unstable_by_key(|payload| payload.start);
    Ok(merge_spans(ranges, MERGE_GAP))
}

fn merge_spans(ranges: impl IntoIterator<Item = Range<usize>>, gap: usize) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    for file in ranges {
        let offset = if let Some(previous) = spans.last_mut() {
            if file.start <= previous.file.end.saturating_add(gap) {
                previous.file.end = previous.file.end.max(file.end);
                continue;
            }
            previous.offset + previous.file.len()
        } else {
            0
        };
        spans.push(Span { file, offset });
    }
    spans
}

#[cfg(test)]
mod tests;
