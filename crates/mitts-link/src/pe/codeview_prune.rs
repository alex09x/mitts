/*
 * Mitts Link — Discarded CodeView records
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::{range, u16_at, u32_at, Result};
use std::ops::Range;

type Section = (u32, Range<usize>, Range<usize>);

fn sections(data: &[u8]) -> Result<Vec<Section>> {
    super::codeview::signature(data)?;
    let mut result = Vec::new();
    let mut at = 4usize;
    while at < data.len() {
        let kind = u32_at(data, at)?;
        let length = u32_at(data, at + 4)? as usize;
        let start = at.checked_add(8).ok_or("CodeView subsection overflow")?;
        let payload = range(start, length, data.len())?;
        let end = payload
            .end
            .checked_add(3)
            .ok_or("CodeView subsection overflow")?
            & !3;
        range(at, end - at, data.len())?;
        result.push((kind, at..end, payload));
        at = end;
    }
    Ok(result)
}

pub(super) fn plan(data: &[u8], dead: &[usize]) -> Result<Vec<Range<usize>>> {
    if dead.is_empty() {
        return Ok(Vec::new());
    }
    let mut removed = Vec::new();
    for (kind, full, payload) in sections(data)? {
        let hits = dead
            .iter()
            .copied()
            .filter(|offset| payload.contains(offset))
            .collect::<Vec<_>>();
        if hits.is_empty() {
            continue;
        }
        if kind & 0x8000_0000 != 0 {
            removed.push(full);
            continue;
        }
        match kind {
            0xf2 => removed.push(full),
            0xf1 => records(data, payload, &hits, &mut removed)?,
            _ => {
                return Err(format!(
                    "discarded CodeView reference in unsupported subsection {kind:#x}"
                ))
            }
        }
    }
    if dead
        .iter()
        .any(|offset| !removed.iter().any(|part| part.contains(offset)))
    {
        return Err("discarded CodeView reference is outside a symbol or line record".into());
    }
    Ok(removed)
}

fn records(
    data: &[u8],
    payload: Range<usize>,
    hits: &[usize],
    removed: &mut Vec<Range<usize>>,
) -> Result<()> {
    let mut stack = Vec::<(usize, u16)>::new();
    let mut entries = Vec::<(Range<usize>, usize)>::new();
    let mut scopes = Vec::<Range<usize>>::new();
    let mut at = payload.start;
    while at < payload.end {
        let length = usize::from(u16_at(data, at)?);
        if length < 2 {
            return Err("invalid CodeView symbol record".into());
        }
        let end = at
            .checked_add(2 + length)
            .ok_or("CodeView record overflow")?;
        range(at, end - at, payload.end)?;
        let kind = u16_at(data, at + 2)?;
        if matches!(kind, 0x110f | 0x1110 | 0x1146 | 0x1147 | 0x114d) {
            let end = match kind {
                0x114d => 0x114e,
                0x1146 | 0x1147 => 0x114f,
                _ => 0x0006,
            };
            stack.push((at, end));
        }
        entries.push((at..end, stack.first().map_or(at, |entry| entry.0)));
        if matches!(kind, 0x0006 | 0x114e | 0x114f) {
            let (start, expected) = stack.pop().ok_or("unmatched CodeView scope end")?;
            if kind != expected {
                return Err("mismatched CodeView scope end".into());
            }
            if stack.is_empty() {
                scopes.push(start..end);
            }
        }
        at = end;
    }
    if !stack.is_empty() {
        return Err("unclosed CodeView symbol scope".into());
    }
    for (record, root) in &entries {
        if hits.iter().any(|hit| record.contains(hit)) {
            let part = scopes
                .iter()
                .find(|scope| scope.start == *root)
                .cloned()
                .unwrap_or_else(|| record.clone());
            if !removed.contains(&part) {
                removed.push(part);
            }
        }
    }
    Ok(())
}

pub(super) fn apply(data: &[u8], removed: &[Range<usize>]) -> Result<Vec<u8>> {
    if removed.is_empty() {
        return Ok(data.to_vec());
    }
    let mut output = data[..4].to_vec();
    for (kind, full, payload) in sections(data)? {
        if removed.contains(&full) {
            continue;
        }
        if kind != 0xf1 {
            output.extend_from_slice(&data[full]);
            continue;
        }
        let mut body = Vec::new();
        let mut at = payload.start;
        while at < payload.end {
            let end = at + 2 + usize::from(u16_at(data, at)?);
            range(at, end - at, payload.end)?;
            if !removed.iter().any(|part| part.contains(&at)) {
                body.extend_from_slice(&data[at..end]);
            }
            at = end;
        }
        output.extend_from_slice(&kind.to_le_bytes());
        output.extend_from_slice(
            &u32::try_from(body.len())
                .map_err(|_| "CodeView subsection too large")?
                .to_le_bytes(),
        );
        output.extend_from_slice(&body);
        while !output.len().is_multiple_of(4) {
            output.push(0);
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::{apply, plan};

    #[test]
    fn removes_dead_scopes_and_lines_but_keeps_live_records() {
        let mut data = 4u32.to_le_bytes().to_vec();
        data.extend_from_slice(&0xf1u32.to_le_bytes());
        data.extend_from_slice(&20u32.to_le_bytes());
        for kind in [0x1147u16, 0x114d, 0x114e, 0x114f, 0x110d] {
            data.extend_from_slice(&2u16.to_le_bytes());
            data.extend_from_slice(&kind.to_le_bytes());
        }
        data.extend_from_slice(&0xf2u32.to_le_bytes());
        data.extend_from_slice(&4u32.to_le_bytes());
        data.extend_from_slice(&[0; 4]);
        let removed = plan(&data, &[18, 41]).unwrap();
        let result = apply(&data, &removed).unwrap();
        let sections = super::super::codeview::symbols(&result).unwrap();
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].0, 0xf1);
        assert_eq!(sections[0].1, &[2, 0, 0x0d, 0x11]);
        assert!(plan(&data, &[4]).is_err());
    }
}
