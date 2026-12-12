/*
 * Mitts Build — selecting COFF library members
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::HashSet;
use std::path::PathBuf;

use crate::bytes::Result;
use crate::coff::Object;

use super::archive::{self, Import, Member};

pub(super) fn inputs<'a>(
    inputs: &'a [Vec<u8>],
    paths: &[PathBuf],
    entry: &[u8],
    forced: &[Vec<u8>],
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
    let mut imports = Vec::<Import<'a>>::new();
    loop {
        let mut defined = HashSet::new();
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
        let mut changed = false;
        for member in &mut pending {
            let select = match member.as_ref() {
                Some(Member::Import(import)) => {
                    (import.code && needed.contains(import.symbol))
                        || needed
                            .iter()
                            .any(|name| name.strip_prefix(b"__imp_") == Some(import.symbol))
                }
                Some(Member::Object(data)) => {
                    let object = Object::parse(data)?;
                    object.symbols.iter().flatten().any(|symbol| {
                        symbol.storage_class == 2
                            && symbol.section > 0
                            && needed.contains(symbol.name)
                    })
                }
                None => false,
            };
            if select {
                match member.take().unwrap() {
                    Member::Object(data) => objects.push(Object::parse(data)?),
                    Member::Import(import) => imports.push(import),
                }
                changed = true;
                break;
            }
        }
        if !changed {
            return Ok((objects, imports));
        }
    }
}
