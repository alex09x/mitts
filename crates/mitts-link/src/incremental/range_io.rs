/*
 * Mitts Link — Buffered positional reads of recorded proof ranges
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::io;
use std::ops::Range;

const BUFFER_BYTES: usize = 64 * 1024;
const MAX_GAP: usize = 4096;

pub(super) fn coalesce(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.sort_unstable_by_key(|range| range.start);
    let mut combined: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        if range.is_empty() {
            continue;
        }
        if let Some(last) = combined.last_mut() {
            if range.start <= last.end.saturating_add(MAX_GAP) {
                last.end = last.end.max(range.end);
                continue;
            }
        }
        combined.push(range);
    }
    combined
}

pub(super) fn visit(
    mut ranges: &[Range<usize>],
    mut read_at: impl FnMut(usize, &mut [u8]) -> io::Result<()>,
    mut consume: impl FnMut(usize, &[u8]),
) -> io::Result<()> {
    let mut buffer = [0; BUFFER_BYTES];
    while let Some((first, following)) = ranges.split_first() {
        let start = first.start;
        if first.len() > buffer.len() {
            for offset in first.clone().step_by(buffer.len()) {
                let len = (first.end - offset).min(buffer.len());
                let data = &mut buffer[..len];
                read_at(offset, data)?;
                consume(offset, data);
            }
            ranges = following;
            continue;
        }

        let mut len = 1;
        let mut end = first.end;
        let limit = start.saturating_add(buffer.len());
        for range in following {
            if range.start < start || range.start > end.saturating_add(MAX_GAP) || range.end > limit
            {
                break;
            }
            len += 1;
            end = end.max(range.end);
        }

        let (batch, rest) = ranges.split_at(len);
        match read_at(start, &mut buffer[..end - start]) {
            Ok(()) => {
                for range in batch {
                    // Keep the original order and repeated bytes. The digest
                    // never includes bytes from a speculative gap.
                    consume(range.start, &buffer[range.start - start..range.end - start]);
                }
            }
            Err(error) if batch.len() == 1 => return Err(error),
            Err(_) => {
                // A gap can fail to read even though all proof bytes are readable.
                for range in batch {
                    let data = &mut buffer[..range.len()];
                    read_at(range.start, data)?;
                    consume(range.start, data);
                }
            }
        }
        ranges = rest;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffered_reads_feed_only_observed_bytes_in_the_original_order() {
        let source: Vec<_> = (0..136_000).map(|offset| (offset % 251) as u8).collect();
        let ranges = [8..12, 11..14, 16..19, 3..5, 70_000..135_540];
        let expected: Vec<_> = ranges
            .iter()
            .flat_map(|range| source[range.clone()].iter().copied())
            .collect();
        let mut input = source;
        input[15] ^= 1;
        let mut calls = Vec::new();
        let mut delivered = Vec::new();
        let mut observed = Vec::new();
        visit(
            &ranges,
            |offset, dest| {
                let range = offset..offset + dest.len();
                dest.copy_from_slice(&input[range.clone()]);
                calls.push(range);
                Ok(())
            },
            |offset, data| {
                delivered.push(offset..offset + data.len());
                observed.extend_from_slice(data);
            },
        )
        .unwrap();
        assert_eq!(calls, [8..19, 3..5, 70_000..135_536, 135_536..135_540]);
        assert_eq!(
            delivered,
            [
                8..12,
                11..14,
                16..19,
                3..5,
                70_000..135_536,
                135_536..135_540
            ]
        );
        assert_eq!(observed, expected);
    }

    #[test]
    fn an_unreadable_gap_uses_the_original_reads() {
        let ranges = [0..2, 4..6];
        let mut calls = Vec::new();
        let mut observed = Vec::new();
        visit(
            &ranges,
            |offset, dest| {
                calls.push(offset..offset + dest.len());
                if dest.len() > 2 {
                    dest.fill(255);
                    return Err(io::Error::other("cannot read the gap"));
                }
                dest.copy_from_slice(&b"abcdef"[offset..offset + dest.len()]);
                Ok(())
            },
            |_, data| observed.extend_from_slice(data),
        )
        .unwrap();
        assert_eq!(calls, [0..6, 0..2, 4..6]);
        assert_eq!(observed, b"abef");
    }
}
