/*
 * Mitts Link — COFF section merge directives
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::Result;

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
    if from == to {
        return Ok(());
    }
    if to.len() > 8
        || [".tls", ".pdata", ".idata", ".reloc"].contains(&from)
        || [".tls", ".pdata", ".idata", ".reloc"].contains(&to)
    {
        return Err(format!("unsupported COFF /MERGE:{from}={to}"));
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

pub(super) fn destination<'a>(rules: &'a [Rule], mut name: &'a [u8]) -> Result<Option<&'a [u8]>> {
    if !rules
        .iter()
        .any(|rule| rule.from == name || rule.to == name)
    {
        return Ok(None);
    }
    for _ in 0..=rules.len() {
        match rules.iter().find(|rule| rule.from == name) {
            Some(rule) => name = &rule.to,
            None => return Ok(Some(name)),
        }
    }
    Err("cyclic COFF /MERGE directives".into())
}

pub(super) fn validate(rules: &[Rule]) -> Result<()> {
    for rule in rules {
        destination(rules, &rule.from)?;
    }
    Ok(())
}
