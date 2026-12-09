/*
 * Mitts Link — ELF section groups and COMDAT selection
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::HashSet;

use crate::bytes::Result;
use crate::object::{Section, Symbol};

pub const GROUP: u32 = 17; // SHT_GROUP
pub const MEMBER: u64 = 0x200; // SHF_GROUP

pub struct Group<'a> {
    pub signature: Option<&'a [u8]>,
    pub members: Vec<usize>,
}

pub fn read_groups<'a>(
    sections: &[Section<'a>],
    symbols: &[Symbol<'a>],
    symtab: Option<usize>,
) -> Result<Vec<Group<'a>>> {
    let mut groups = Vec::new();
    let mut membership = Vec::new();
    for section in sections.iter().filter(|section| section.kind == GROUP) {
        let (words, tail) = section.data.as_chunks::<4>();
        if section.flags != 0
            || symtab != Some(section.link)
            || section.entsize != 4
            || !tail.is_empty()
            || words.len() < 2
        {
            return Err("invalid ELF section group".into());
        }
        let symbol = symbols
            .get(section.info)
            .filter(|_| section.info != 0)
            .ok_or("invalid ELF group signature symbol")?;
        let signature = match u32::from_le_bytes(words[0]) {
            0 => None,
            1 => {
                let name = if symbol.name.is_empty() && symbol.kind == 3 {
                    sections
                        .get(usize::from(symbol.section))
                        .map_or(&[][..], |section| section.name)
                } else {
                    symbol.name
                };
                if name.is_empty() {
                    return Err("empty COMDAT group signature".into());
                }
                Some(name)
            }
            _ => return Err("unsupported ELF section group flags".into()),
        };
        if membership.is_empty() {
            membership.resize(sections.len(), false);
        }
        let mut members = Vec::with_capacity(words.len() - 1);
        for word in &words[1..] {
            let index = u32::from_le_bytes(*word) as usize;
            let member = sections
                .get(index)
                .ok_or("ELF group member is out of range")?;
            if index == 0
                || member.kind == GROUP
                || member.flags & MEMBER == 0
                || std::mem::replace(&mut membership[index], true)
            {
                return Err("invalid or repeated ELF group member".into());
            }
            members.push(index);
        }
        groups.push(Group { signature, members });
    }
    if sections.iter().enumerate().any(|(id, section)| {
        section.flags & MEMBER != 0 && !membership.get(id).copied().unwrap_or(false)
    }) {
        return Err("ELF section marked as a group member has no group".into());
    }
    Ok(groups)
}

pub fn retain_first<'a>(
    groups: &mut Vec<Group<'a>>,
    sections: &mut [Section<'_>],
    chosen: &mut HashSet<&'a [u8]>,
) -> bool {
    let count = groups.len();
    groups.retain(|group| {
        let keep = group
            .signature
            .is_none_or(|signature| chosen.insert(signature));
        if !keep {
            for &member in &group.members {
                sections[member].discarded = true;
            }
        }
        keep
    });
    groups.len() != count
}
