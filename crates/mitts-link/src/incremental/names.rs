/*
 * Mitts Link — Private LLVM symbol names in incremental layout proofs
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::{BTreeSet, HashMap};

use crate::object::{Object, Symbol};

use super::layout::copy_only;

pub(super) const MAX_SUFFIXES: usize = 65_536;

pub struct ProtectedNames {
    suffixes: BTreeSet<u64>,
    complete: bool,
}

impl Default for ProtectedNames {
    fn default() -> Self {
        Self {
            suffixes: BTreeSet::new(),
            complete: true,
        }
    }
}

impl ProtectedNames {
    pub fn observe(&mut self, name: &[u8]) {
        if !self.complete {
            return;
        }
        if let Some((_, id)) = llvm_name(name) {
            self.suffixes.insert(id);
            if self.suffixes.len() > MAX_SUFFIXES {
                self.suffixes.clear();
                self.complete = false;
            }
        }
    }

    pub fn observe_object(&mut self, object: &Object<'_>, standalone: bool) {
        for symbol in &object.symbols {
            if !standalone || !private_symbol(symbol) {
                self.observe(symbol.name);
            }
        }
        for section in &object.sections {
            if section.allocated() && (!standalone || !renamable_section(section)) {
                self.observe(section.name);
            }
        }
        // COMDAT signatures are literal keys, including keys derived from
        // non-allocated section names.
        for group in &object.groups {
            if let Some(signature) = group.signature {
                self.observe(signature);
            }
        }
    }

    pub fn finish(self) -> Option<Vec<u64>> {
        self.complete.then(|| self.suffixes.into_iter().collect())
    }
}

pub(super) fn private_symbol(symbol: &Symbol<'_>) -> bool {
    symbol.binding == 1 && symbol.visibility == 2 && !symbol.name.contains(&b'@')
}

pub(super) fn renamable_section(section: &crate::object::Section<'_>) -> bool {
    copy_only(section)
        || (section.allocated()
            && section.kind == crate::object::PROGBITS
            && section.name.starts_with(b".gcc_except_table."))
}

pub(super) fn llvm_name(name: &[u8]) -> Option<(&[u8], u64)> {
    let digits = name
        .iter()
        .rev()
        .take(21)
        .position(|byte| !byte.is_ascii_digit())?;
    if digits == 0 {
        return None;
    }
    let (base, suffix) = name.split_at(name.len() - digits);
    let base = base.strip_suffix(b".llvm.")?;
    if base.is_empty() || (digits > 1 && suffix[0] == b'0') {
        return None;
    }
    let id = suffix.iter().try_fold(0u64, |value, digit| {
        value.checked_mul(10)?.checked_add(u64::from(digit - b'0'))
    })?;
    Some((base, id))
}

pub(super) fn consistent<'a>(pairs: impl Iterator<Item = (&'a [u64], &'a [u64])>) -> bool {
    let mut forward = HashMap::new();
    let mut reverse = HashMap::new();
    let mut remaining = MAX_SUFFIXES;
    for (before, after) in pairs {
        let Some(next_budget) = remaining.checked_sub(before.len()) else {
            return false;
        };
        if before.len() != after.len()
            || forward.try_reserve(before.len()).is_err()
            || reverse.try_reserve(before.len()).is_err()
        {
            return false;
        }
        remaining = next_budget;
        for (&old, &new) in before.iter().zip(after) {
            if *forward.entry(old).or_insert(new) != new
                || *reverse.entry(new).or_insert(old) != old
            {
                return false;
            }
        }
    }
    true
}
