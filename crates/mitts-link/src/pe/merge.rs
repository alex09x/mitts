/*
 * Mitts Link — COFF section merge directives
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{
    image::{CODE, EXECUTE, INITIALIZED, READ, UNINITIALIZED, WRITE},
    Result,
};
use crate::coff::Object;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Rule {
    from: Vec<u8>,
    to: Vec<u8>,
}

pub(super) fn insert(rules: &mut Vec<Rule>, text: &str) -> Result<()> {
    let (from, to) = text.split_once('=').ok_or("invalid COFF /MERGE")?;
    if from.is_empty() || to.is_empty() || to.contains('=') {
        return Err("invalid COFF /MERGE".into());
    }
    let rule = Rule {
        from: from.as_bytes().to_vec(),
        to: to.as_bytes().to_vec(),
    };
    if rules
        .iter()
        .any(|old| old.from == rule.from && old.to != rule.to)
    {
        return Err(format!("conflicting COFF merges for {from}"));
    }
    if !rules.contains(&rule) {
        rules.push(rule);
    }
    Ok(())
}

pub(super) fn validate(rules: &[Rule], objects: &[Object<'_>]) -> Result<()> {
    for rule in rules {
        if rule.from == rule.to {
            continue;
        }
        if !objects
            .iter()
            .flat_map(|object| &object.sections)
            .any(|section| {
                section.name.split(|&byte| byte == b'$').next() == Some(rule.from.as_slice())
                    && section.size != 0
                    && section.characteristics & (CODE | INITIALIZED | UNINITIALIZED) != 0
            })
        {
            continue;
        }
        let mut group = None;
        for section in objects.iter().flat_map(|object| &object.sections) {
            let base = section
                .name
                .split(|&byte| byte == b'$')
                .next()
                .unwrap_or_default();
            if (base != rule.from.as_slice() && base != rule.to.as_slice())
                || section.characteristics & (CODE | INITIALIZED | UNINITIALIZED) == 0
                || section.size == 0
            {
                continue;
            }
            let permissions = section.characteristics & (READ | WRITE | EXECUTE);
            let tls = section.name == b".tls" || section.name.starts_with(b".tls$");
            let zero_fill =
                !tls && section.characteristics & UNINITIALIZED != 0 && section.data.is_empty();
            let key = (if tls { READ | WRITE } else { permissions }, zero_fill, tls);
            let actual: &[u8] = if section.name == b".tls" || section.name.starts_with(b".tls$") {
                b".tls"
            } else if section.characteristics & UNINITIALIZED != 0 && section.data.is_empty() {
                b".bss"
            } else if permissions & EXECUTE != 0 {
                b".text"
            } else if permissions & WRITE != 0 {
                b".data"
            } else {
                b".rdata"
            };
            if actual != rule.to || group.is_some_and(|old| old != key) {
                return Err(format!(
                    "unsupported COFF /MERGE:{}={}: section attributes require different output",
                    String::from_utf8_lossy(&rule.from),
                    String::from_utf8_lossy(&rule.to)
                ));
            }
            group = Some(key);
        }
    }
    Ok(())
}
