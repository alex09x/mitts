/*
 * Mitts Build — selecting COFF library members
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::bytes::Result;
use crate::coff::Object;

use super::archive::{self, Import, Member};

pub(super) fn inputs<'a>(
    inputs: &'a [Vec<u8>],
    paths: &[PathBuf],
    entry: &[u8],
    forced: &[Vec<u8>],
    aliases: &super::aliases::Aliases,
) -> Result<(Vec<Object<'a>>, Vec<Import<'a>>)> {
    let mut objects = Vec::new();
    let mut pending = Vec::new();
    for (bytes, path) in inputs.iter().zip(paths) {
        if bytes.starts_with(b"!<arch>\n") {
            pending.extend(
                archive::read(bytes)
                    .map_err(|e| format!("{}: {e}", path.display()))?
                    .into_iter()
                    .map(Some),
            );
        } else {
            objects.push(Object::parse(bytes).map_err(|e| format!("{}: {e}", path.display()))?);
        }
    }
    // Index each archive member once. The lowest matching member index preserves
    // the original archive-order selection even when several symbols are needed.
    let mut index: HashMap<Vec<u8>, Vec<usize>> = HashMap::new();
    let mut weak_index: HashMap<Vec<u8>, Vec<usize>> = HashMap::new();
    for (member_index, member) in pending.iter().enumerate() {
        match member.as_ref().unwrap() {
            Member::Object(data) => {
                let object = Object::parse(data)?;
                for symbol in object
                    .symbols
                    .iter()
                    .flatten()
                    .filter(|symbol| symbol.storage_class == 2 && symbol.section > 0)
                {
                    index
                        .entry(symbol.name.to_vec())
                        .or_default()
                        .push(member_index);
                }
                for symbol in object.symbols.iter().flatten() {
                    if super::aliases::local_weak_target(&object, symbol).is_some() {
                        weak_index
                            .entry(symbol.name.to_vec())
                            .or_default()
                            .push(member_index);
                    }
                }
            }
            Member::Import(import) => {
                if import.code {
                    index
                        .entry(import.symbol.to_vec())
                        .or_default()
                        .push(member_index);
                }
                let mut indirect = b"__imp_".to_vec();
                indirect.extend_from_slice(import.symbol);
                index.entry(indirect).or_default().push(member_index);
            }
        }
    }
    let mut imports = Vec::<Import<'a>>::new();
    loop {
        let mut defined = HashSet::new();
        defined.insert(b"__ImageBase".to_vec());
        let mut needed = HashSet::new();
        if !entry.is_empty() {
            needed.insert(entry.to_vec());
        }
        needed.extend(forced.iter().cloned());
        for object in &objects {
            if object
                .sections
                .iter()
                .any(|section| section.name == b".tls" || section.name.starts_with(b".tls$"))
            {
                defined.insert(b"_tls_index".to_vec());
            }
            for symbol in object
                .symbols
                .iter()
                .flatten()
                .filter(|symbol| symbol.storage_class == 2)
            {
                if symbol.section > 0 {
                    defined.insert(symbol.name.to_vec());
                } else if symbol.section == 0 {
                    needed.insert(symbol.name.to_vec());
                }
            }
            for symbol in object.symbols.iter().flatten() {
                if super::aliases::local_weak_target(object, symbol).is_some() {
                    defined.insert(symbol.name.to_vec());
                }
            }
        }
        for import in &imports {
            if import.code {
                defined.insert(import.symbol.to_vec());
            }
            let mut indirect = b"__imp_".to_vec();
            indirect.extend_from_slice(import.symbol);
            defined.insert(indirect);
        }
        needed.retain(|name| !defined.contains(name));
        let selected = needed
            .iter()
            .filter_map(|name| index.get(name))
            .flat_map(|candidates| candidates.iter().copied())
            .filter(|&candidate| pending[candidate].is_some())
            .min();
        let weak_selected = needed
            .iter()
            .filter_map(|name| weak_index.get(name))
            .flat_map(|candidates| candidates.iter().copied())
            .filter(|&candidate| pending[candidate].is_some())
            .min();
        let selected = selected.into_iter().chain(weak_selected).min();
        let selected = if selected.is_some() {
            selected
        } else {
            let mut fallback = None;
            for name in &needed {
                if let Some(target) = super::aliases::resolve(aliases, name, |candidate| {
                    defined.contains(candidate)
                        || index.get(candidate).is_some_and(|indices| {
                            indices.iter().any(|&index| pending[index].is_some())
                        })
                })? {
                    if defined.contains(target) {
                        continue;
                    }
                    if let Some(candidate) = index.get(target).and_then(|indices| {
                        indices
                            .iter()
                            .copied()
                            .find(|&index| pending[index].is_some())
                    }) {
                        fallback =
                            Some(fallback.map_or(candidate, |old: usize| old.min(candidate)));
                    }
                }
            }
            fallback
        };
        match selected.map(|selected| pending[selected].take().unwrap()) {
            Some(Member::Object(data)) => objects.push(Object::parse(data)?),
            Some(Member::Import(import)) => imports.push(import),
            None => return Ok((objects, imports)),
        }
    }
}
