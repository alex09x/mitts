/*
 * Mitts Link — COFF alternate symbol names
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::Result;
use std::collections::HashMap;

pub(super) type Aliases = HashMap<Vec<u8>, Vec<u8>>;

// An archive member can define a public weak external through a locally
// defined fallback. This is how Rust's Windows compiler-builtins expose some
// routines, including 128-bit division.
pub(super) fn local_weak_target<'a>(
    object: &crate::coff::Object<'a>,
    symbol: &crate::coff::Symbol<'a>,
) -> Option<&'a [u8]> {
    let fallback = object.symbols.get(symbol.weak_fallback?)?.as_ref()?;
    (fallback.storage_class == 2 && fallback.section > 0).then_some(fallback.name)
}

pub(super) fn collect_local_weak(objects: &[crate::coff::Object<'_>], aliases: &mut Aliases) {
    for object in objects {
        for symbol in object.symbols.iter().flatten() {
            if let Some(target) = local_weak_target(object, symbol) {
                aliases
                    .entry(symbol.name.to_vec())
                    .or_insert_with(|| target.to_vec());
            }
        }
    }
}

pub(super) fn insert(aliases: &mut Aliases, text: &str) -> Result<()> {
    let (name, alternate) = text.split_once('=').ok_or("invalid COFF /ALTERNATENAME")?;
    if name.is_empty() || alternate.is_empty() || alternate.contains('=') {
        return Err("invalid COFF /ALTERNATENAME".into());
    }
    if let Some(old) = aliases.get(name.as_bytes()) {
        if old != alternate.as_bytes() {
            return Err(format!("conflicting COFF alternate names for {name}"));
        }
    } else {
        aliases.insert(name.as_bytes().to_vec(), alternate.as_bytes().to_vec());
    }
    Ok(())
}

pub(super) fn resolve<'a>(
    aliases: &'a Aliases,
    mut name: &'a [u8],
    mut available: impl FnMut(&[u8]) -> bool,
) -> Result<Option<&'a [u8]>> {
    for _ in 0..=aliases.len() {
        if available(name) {
            return Ok(Some(name));
        }
        match aliases.get(name) {
            Some(next) => name = next,
            None => return Ok(None),
        }
    }
    Err("cyclic COFF alternate names".into())
}

pub(super) fn add_definitions<'a, T: Copy>(
    aliases: &'a Aliases,
    definitions: &mut HashMap<&'a [u8], T>,
    imports: Option<&super::imports::Table<'_>>,
) -> Result<()> {
    for name in aliases.keys() {
        if definitions.contains_key(name.as_slice()) {
            continue;
        }
        let target = resolve(aliases, name, |candidate| {
            definitions.contains_key(candidate)
                || imports.is_some_and(|imports| imports.contains(candidate))
        })?;
        if let Some(value) = target.and_then(|target| definitions.get(target)).copied() {
            definitions.insert(name, value);
        }
    }
    Ok(())
}

pub(super) fn add_imports<T>(
    aliases: &Aliases,
    definitions: &HashMap<&[u8], T>,
    imports: &mut HashMap<Vec<u8>, u32>,
) -> Result<()> {
    for name in aliases.keys() {
        if definitions.contains_key(name.as_slice()) || imports.contains_key(name.as_slice()) {
            continue;
        }
        let target = resolve(aliases, name, |candidate| {
            definitions.contains_key(candidate) || imports.contains_key(candidate)
        })?;
        if let Some(value) = target.and_then(|target| imports.get(target)).copied() {
            imports.insert(name.clone(), value);
        }
    }
    Ok(())
}
