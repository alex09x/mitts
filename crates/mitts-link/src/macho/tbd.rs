/*
 * Mitts Link — Apple SDK text stubs and re-exported symbols
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::path::Path;

use crate::bytes::Result;

use super::options::version;

pub(super) struct Library {
    pub install_name: String,
    pub current_version: u32,
    pub compatibility_version: u32,
    pub symbols: LibrarySymbols,
}

pub(super) type LibrarySymbols = HashMap<Vec<u8>, bool>;

pub(super) fn merge_symbols(
    symbols: &mut LibrarySymbols,
    source: impl IntoIterator<Item = (Vec<u8>, bool)>,
) {
    for (name, weak) in source {
        symbols
            .entry(name)
            .and_modify(|old| *old &= weak)
            .or_insert(weak);
    }
}

pub(super) fn inherit_symbols(symbols: &mut LibrarySymbols, source: LibrarySymbols) {
    for (name, weak) in source {
        symbols.entry(name).or_insert(weak);
    }
}

#[derive(Default)]
struct Document {
    name: String,
    version: u32,
    compatibility: u32,
    arm64: bool,
    symbols: LibrarySymbols,
    reexports: Vec<String>,
}

pub(super) fn load(path: &Path, sysroot: Option<&Path>) -> Result<Library> {
    load_document(path, sysroot, None)
}

pub(super) fn load_reexport(path: &Path, sysroot: Option<&Path>, name: &str) -> Result<Library> {
    load_document(path, sysroot, Some(name))
}

fn load_document(path: &Path, sysroot: Option<&Path>, requested: Option<&str>) -> Result<Library> {
    let mut documents = read(path)?;
    let first = match requested {
        Some(name) => documents
            .iter()
            .find(|document| document.name == name)
            .ok_or_else(|| format!("{} does not describe {name}", path.display()))?,
        None => documents.first().ok_or("empty text stub")?,
    };
    if !first.arm64 {
        return Err("text stub does not support arm64-macos".into());
    }
    let name = first.name.clone();
    let current_version = first.version;
    let compatibility_version = first.compatibility;
    let mut by_name: HashMap<_, _> = documents
        .drain(..)
        .map(|doc| (doc.name.clone(), doc))
        .collect();
    let mut pending = vec![name.clone()];
    let mut visited = HashSet::new();
    let mut symbols = LibrarySymbols::new();
    while let Some(install_name) = pending.pop() {
        if !visited.insert(install_name.clone()) {
            continue;
        }
        if let Some(doc) = by_name.remove(&install_name) {
            if doc.arm64 {
                inherit_symbols(&mut symbols, doc.symbols);
                pending.extend(doc.reexports.into_iter().rev());
            }
            continue;
        }
        let relative = Path::new(&install_name)
            .strip_prefix("/")
            .map_err(|_| format!("unsupported re-export path {install_name}"))?;
        if relative
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Err(format!("invalid re-export path {install_name}"));
        }
        let mut stub = sysroot
            .ok_or("re-exporting a separate text stub requires -syslibroot")?
            .join(relative);
        stub.set_extension("tbd");
        for doc in read(&stub)? {
            by_name.entry(doc.name.clone()).or_insert(doc);
        }
        if !by_name.contains_key(&install_name) {
            return Err(format!(
                "{} does not describe {install_name}",
                stub.display()
            ));
        }
        visited.remove(&install_name);
        pending.push(install_name);
    }
    Ok(Library {
        install_name: name,
        current_version,
        compatibility_version,
        symbols,
    })
}

fn read(path: &Path) -> Result<Vec<Document>> {
    let data = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    parse(&data).map_err(|error| format!("{}: {error}", path.display()))
}

#[derive(Clone, Copy)]
enum Block {
    Exports,
    Libraries,
    Other,
}

fn parse(data: &str) -> Result<Vec<Document>> {
    let mut documents = Vec::new();
    let mut current = None;
    let mut block = Block::Other;
    let mut arm64 = false;
    let mut lines = data.lines();
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed == "..." {
            continue;
        }
        if trimmed.starts_with("---") {
            if trimmed != "--- !tapi-tbd" {
                return Err("only TAPI v4 YAML stubs are supported".into());
            }
            if let Some(doc) = current.take() {
                documents.push(doc);
            }
            current = Some(Document {
                version: 1 << 16,
                compatibility: 1 << 16,
                ..Document::default()
            });
            block = Block::Other;
            arm64 = false;
            continue;
        }
        let doc = current.as_mut().ok_or("expected a TAPI v4 document")?;
        let (key, value) = trimmed
            .trim_start_matches("- ")
            .split_once(':')
            .ok_or("invalid TAPI field")?;
        let mut value = value.trim().to_owned();
        if value.starts_with('[') {
            while !value.trim_end().ends_with(']') {
                value.push_str(lines.next().ok_or("unterminated TAPI list")?.trim());
            }
        }
        if line.trim_start().len() == line.len() {
            block = Block::Other;
            arm64 = false;
            match key {
                "tbd-version" if value != "4" => return Err("expected TAPI v4".into()),
                "install-name" => doc.name = unquote(&value).to_owned(),
                "current-version" => doc.version = version(OsStr::new(&value))?,
                "compatibility-version" => doc.compatibility = version(OsStr::new(&value))?,
                "targets" => doc.arm64 = list(&value)?.any(|target| target == "arm64-macos"),
                "exports" | "reexports" => block = Block::Exports,
                "reexported-libraries" => block = Block::Libraries,
                _ => {}
            }
            continue;
        }
        if key == "targets" {
            arm64 = list(&value)?.any(|target| target == "arm64-macos");
            continue;
        }
        if arm64 {
            match (block, key) {
                (Block::Exports, "symbols" | "weak-symbols" | "thread-local-symbols") => {
                    let weak = key == "weak-symbols";
                    merge_symbols(
                        &mut doc.symbols,
                        list(&value)?.map(|s| (s.as_bytes().to_vec(), weak)),
                    );
                }
                (Block::Exports, "objc-classes") => {
                    for name in list(&value)? {
                        doc.symbols
                            .insert(format!("_OBJC_CLASS_$_{name}").into_bytes(), false);
                        doc.symbols
                            .insert(format!("_OBJC_METACLASS_$_{name}").into_bytes(), false);
                    }
                }
                (Block::Exports, "objc-eh-types" | "objc-ivars") => {
                    let prefix = if key == "objc-eh-types" {
                        "_OBJC_EHTYPE_$_"
                    } else {
                        "_OBJC_IVAR_$_"
                    };
                    doc.symbols.extend(
                        list(&value)?.map(|name| (format!("{prefix}{name}").into_bytes(), false)),
                    );
                }
                (Block::Libraries, "libraries") => {
                    doc.reexports.extend(list(&value)?.map(str::to_owned))
                }
                _ => {}
            }
        }
    }
    documents.extend(current);
    if documents
        .iter()
        .any(|doc| doc.name.is_empty() || doc.name.contains('\0'))
    {
        return Err("text stub has an invalid install name".into());
    }
    Ok(documents)
}

fn list(value: &str) -> Result<impl Iterator<Item = &str>> {
    let value = value
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .ok_or("expected a TAPI flow list")?;
    Ok(value
        .split(',')
        .map(|item| unquote(item.trim()))
        .filter(|item| !item.is_empty()))
}

fn unquote(value: &str) -> &str {
    for quote in ['\'', '"'] {
        if let Some(value) = value
            .strip_prefix(quote)
            .and_then(|value| value.strip_suffix(quote))
        {
            return value;
        }
    }
    value
}
