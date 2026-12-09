/*
 * Mitts Link — Apple Silicon Mach-O dynamic library inputs
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Reads the dyld-visible interface of a linked `MH_DYLIB`: its install name,
//! versions and the names in its export trie. Symbols that the library
//! re-exports from another image stay bound to this library's ordinal, as dyld
//! follows the re-export when it resolves them.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::bytes::{range, u32_at, Result};

use super::object::{arm64_slice, ARM64, MAGIC};
use super::tbd::{self, inherit_symbols, Library, LibrarySymbols};

pub(super) const FILETYPE: u32 = 6;
const LC_ID_DYLIB: u32 = 0xd;
const LC_LOAD_DYLIB: u32 = 0xc;
const LC_LOAD_WEAK_DYLIB: u32 = 0x8000_0018;
const LC_LAZY_LOAD_DYLIB: u32 = 0x20;
const LC_LOAD_UPWARD_DYLIB: u32 = 0x8000_0023;
const LC_DYLD_INFO: u32 = 0x22;
const LC_DYLD_INFO_ONLY: u32 = 0x8000_0022;
const LC_REEXPORT_DYLIB: u32 = 0x8000_001f;
const LC_DYLD_EXPORTS_TRIE: u32 = 0x8000_0033;
const DYLIB_USE_MARKER: u32 = 0x1a74_1800;
const DYLIB_USE_REEXPORT: u32 = 2;
const EXPORT_REEXPORT: u64 = 0x08;
const EXPORT_STUB_AND_RESOLVER: u64 = 0x10;
const EXPORT_KNOWN_FLAGS: u64 = 0x03 | 0x04 | EXPORT_REEXPORT | EXPORT_STUB_AND_RESOLVER | 0x20;

pub(super) fn is_dylib(data: &[u8]) -> bool {
    data.starts_with(&MAGIC.to_le_bytes()) && u32_at(data, 12).is_ok_and(|kind| kind == FILETYPE)
}

pub(super) fn load(data: &[u8], path: &Path, sysroot: Option<&Path>) -> Result<Library> {
    let image = parse(data)?;
    let mut symbols = image.exports;
    let root = path.canonicalize().map_err(|error| error.to_string())?;
    let mut seen = HashSet::from([(root, None)]);
    let mut pending = Vec::new();
    find_reexports(&mut pending, path, image.reexports, sysroot)?;
    while let Some((path, install_name)) = pending.pop() {
        let canonical = path
            .canonicalize()
            .map_err(|error| format!("re-export {}: {error}", path.display()))?;
        let stub = path.extension().is_some_and(|extension| extension == "tbd");
        if !seen.insert((canonical.clone(), stub.then_some(install_name.clone()))) {
            continue;
        }
        if stub {
            inherit_symbols(
                &mut symbols,
                tbd::load_reexport(&path, sysroot, &install_name)?.symbols,
            );
            continue;
        }
        let bytes = fs::read(&canonical)
            .map_err(|error| format!("re-export {}: {error}", path.display()))?;
        let child = parse(arm64_slice(&bytes)?)
            .map_err(|error| format!("re-export {}: {error}", path.display()))?;
        inherit_symbols(&mut symbols, child.exports);
        find_reexports(&mut pending, &path, child.reexports, sysroot)?;
    }
    Ok(Library {
        install_name: image.install_name,
        current_version: image.current_version,
        compatibility_version: image.compatibility_version,
        symbols,
    })
}

fn find_reexports(
    pending: &mut Vec<(PathBuf, String)>,
    parent: &Path,
    names: Vec<String>,
    sysroot: Option<&Path>,
) -> Result<()> {
    for name in names.into_iter().rev() {
        let path = Path::new(&name);
        let located = if let Ok(relative) = path.strip_prefix("@loader_path") {
            parent
                .parent()
                .ok_or("missing re-export loader directory")?
                .join(relative)
        } else if let Ok(relative) = path.strip_prefix("/") {
            if relative
                .components()
                .any(|part| !matches!(part, std::path::Component::Normal(_)))
            {
                return Err(format!("invalid absolute Mach-O re-export {name}"));
            }
            if let Some(root) = sysroot {
                let binary = root.join(relative);
                let stub = if binary
                    .extension()
                    .is_some_and(|extension| extension == "dylib")
                {
                    binary.with_extension("tbd")
                } else {
                    let mut path = binary.as_os_str().to_owned();
                    path.push(".tbd");
                    PathBuf::from(path)
                };
                if stub.is_file() {
                    stub
                } else if binary.is_file() {
                    binary
                } else if path.starts_with("/usr/lib") || path.starts_with("/System/Library") {
                    return Err(format!(
                        "Mach-O re-export {name} is missing from SDK {}",
                        root.display()
                    ));
                } else {
                    path.to_owned()
                }
            } else {
                path.to_owned()
            }
        } else {
            return Err(format!("unsupported Mach-O re-export install name {name}"));
        };
        pending.push((located, name));
    }
    Ok(())
}

struct Image {
    install_name: String,
    current_version: u32,
    compatibility_version: u32,
    exports: LibrarySymbols,
    reexports: Vec<String>,
}

fn parse(data: &[u8]) -> Result<Image> {
    if u32_at(data, 0)? != MAGIC
        || u32_at(data, 4)? != ARM64
        || u32_at(data, 8)? & 0x00ff_ffff != 0
        || u32_at(data, 12)? != FILETYPE
    {
        return Err("expected a thin arm64 Mach-O dylib".into());
    }
    let count = u32_at(data, 16)? as usize;
    let commands =
        &data[range(32, u32_at(data, 20)? as usize, data.len()).map_err(|_| truncated())?];
    if count > commands.len() / 8 {
        return Err("invalid Mach-O load command count".into());
    }
    let mut id = None;
    let mut trie: Option<(u32, u32)> = None;
    let mut has_export_command = false;
    let mut reexports = Vec::new();
    let mut dependencies = 0;
    let mut external_definitions = 0;
    let mut platforms = (false, false);
    let mut offset = 0;
    for _ in 0..count {
        let cmd = u32_at(commands, offset)?;
        let len = u32_at(commands, offset + 4)? as usize;
        if len < 8 || !len.is_multiple_of(8) {
            return Err("invalid Mach-O load command size".into());
        }
        let command = &commands[range(offset, len, commands.len()).map_err(|_| truncated())?];
        match cmd {
            LC_ID_DYLIB if id.is_some() => return Err("multiple LC_ID_DYLIB commands".into()),
            LC_ID_DYLIB => id = Some(dylib_command(command)?),
            LC_LOAD_DYLIB | LC_LOAD_WEAK_DYLIB | LC_LAZY_LOAD_DYLIB | LC_LOAD_UPWARD_DYLIB
            | LC_REEXPORT_DYLIB => {
                dependencies += 1;
                reexports.extend(reexport_name(cmd, command)?);
            }
            LC_DYLD_INFO | LC_DYLD_INFO_ONLY | LC_DYLD_EXPORTS_TRIE => {
                has_export_command = true;
                let at = if cmd == LC_DYLD_EXPORTS_TRIE { 8 } else { 40 };
                let found = (u32_at(command, at)?, u32_at(command, at + 4)?);
                if found.1 != 0 {
                    if trie.is_some_and(|old| old != found) {
                        return Err("conflicting Mach-O export tries".into());
                    }
                    trie = Some(found);
                }
            }
            0x32 => {
                platforms.0 = true;
                platforms.1 |= u32_at(command, 8)? == 1;
            }
            0x24 => platforms = (true, true),
            0x25 | 0x2f | 0x30 => platforms.0 = true,
            0xb => external_definitions = u32_at(command, 20)?,
            _ => {}
        }
        offset += len;
    }
    if offset != commands.len() {
        return Err("incorrect Mach-O load command length".into());
    }
    if platforms == (true, false) {
        return Err("arm64 Mach-O dylib does not target macOS".into());
    }
    let (install_name, current_version, compatibility_version) =
        id.ok_or("Mach-O dylib has no LC_ID_DYLIB install name")?;
    let exports = match trie {
        Some((offset, size)) => {
            let bytes = range(offset as usize, size as usize, data.len())
                .map_err(|_| "Mach-O export trie is outside the file")?;
            export_names(&data[bytes], dependencies)?
        }
        None if !has_export_command && external_definitions != 0 => {
            return Err("Mach-O dylib has external definitions but no export trie".into());
        }
        None => LibrarySymbols::new(),
    };
    Ok(Image {
        install_name,
        current_version,
        compatibility_version,
        exports,
        reexports,
    })
}

fn truncated() -> String {
    "truncated Mach-O dylib load commands".into()
}

fn reexport_name(kind: u32, command: &[u8]) -> Result<Option<String>> {
    let (name, _, _) = dylib_command(command)?;
    if kind == LC_REEXPORT_DYLIB {
        return Ok(Some(name));
    }
    if matches!(kind, LC_LOAD_DYLIB | LC_LOAD_WEAK_DYLIB)
        && u32_at(command, 12)? == DYLIB_USE_MARKER
    {
        if u32_at(command, 8)? != 28 {
            return Err("invalid Mach-O dylib use command name offset".into());
        }
        let flags = u32_at(command, 24)?;
        if flags & !0xf != 0 {
            return Err(format!("unsupported Mach-O dylib use flags {flags:#x}"));
        }
        if flags & DYLIB_USE_REEXPORT != 0 {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

/// Reads a `dylib_command`: name offset, timestamp, current and compatibility
/// versions, followed by the NUL-terminated name inside the command.
fn dylib_command(command: &[u8]) -> Result<(String, u32, u32)> {
    let name = u32_at(command, 8)? as usize;
    if name < 24 || name >= command.len() {
        return Err("invalid Mach-O dylib name offset".into());
    }
    let rest = &command[name..];
    let end = rest
        .iter()
        .position(|&b| b == 0)
        .ok_or("unterminated Mach-O dylib name")?;
    let text = std::str::from_utf8(&rest[..end]).map_err(|_| "Mach-O dylib name is not UTF-8")?;
    if text.is_empty() {
        return Err("empty Mach-O dylib name".into());
    }
    Ok((text.to_owned(), u32_at(command, 16)?, u32_at(command, 20)?))
}

/// Walks the export trie, rejecting out-of-range offsets, cycles, unknown
/// flags and terminal payloads that disagree with their declared size.
fn export_names(trie: &[u8], dependencies: u64) -> Result<LibrarySymbols> {
    let mut names = LibrarySymbols::new();
    if trie.is_empty() {
        return Ok(names);
    }
    let mut visited = HashSet::from([0]);
    let mut prefix = Vec::new();
    let root = child_edges(trie, 0, dependencies, &prefix, &mut names)?;
    let mut stack = vec![(root, 0)];
    while let Some(((at, remaining), prefix_len)) = stack.last_mut() {
        if *remaining == 0 {
            prefix.truncate(*prefix_len);
            stack.pop();
            continue;
        }
        let edge = trie.get(*at..).ok_or("truncated Mach-O export trie")?;
        let len = edge
            .iter()
            .position(|&b| b == 0)
            .ok_or("unterminated Mach-O export trie edge")?;
        if len == 0 {
            return Err("empty Mach-O export trie edge".into());
        }
        *at += len + 1;
        let child = usize::try_from(uleb(trie, at)?)
            .ok()
            .filter(|&child| child < trie.len())
            .ok_or("Mach-O export trie child is out of range")?;
        if !visited.insert(child) {
            return Err("Mach-O export trie revisits a node".into());
        }
        *remaining -= 1;
        let parent_len = prefix.len();
        prefix.extend_from_slice(&edge[..len]);
        let edges = child_edges(trie, child, dependencies, &prefix, &mut names)?;
        stack.push((edges, parent_len));
    }
    Ok(names)
}

fn child_edges(
    trie: &[u8],
    node: usize,
    dependencies: u64,
    prefix: &[u8],
    names: &mut LibrarySymbols,
) -> Result<(usize, u8)> {
    let mut at = node;
    let size = uleb(trie, &mut at)?;
    let payload = at;
    let end = usize::try_from(size)
        .ok()
        .and_then(|size| payload.checked_add(size))
        .filter(|&end| end < trie.len())
        .ok_or("Mach-O export trie terminal is out of range")?;
    if size != 0 {
        let flags = uleb(trie, &mut at)?;
        if flags & !EXPORT_KNOWN_FLAGS != 0 || flags & 3 == 3 {
            return Err(format!("unsupported Mach-O export flags {flags:#x}"));
        }
        if flags & EXPORT_REEXPORT != 0 {
            let ordinal = uleb(trie, &mut at)?;
            if ordinal == 0 || ordinal > dependencies {
                return Err("Mach-O export re-export ordinal is out of range".into());
            }
            let rest = trie
                .get(at..end)
                .ok_or("Mach-O export trie terminal is out of range")?;
            let len = rest
                .iter()
                .position(|&b| b == 0)
                .ok_or("unterminated Mach-O re-exported name")?;
            at += len + 1;
        } else {
            uleb(trie, &mut at)?;
            if flags & EXPORT_STUB_AND_RESOLVER != 0 {
                uleb(trie, &mut at)?;
            }
        }
        if at != end {
            return Err("Mach-O export trie terminal size mismatch".into());
        }
        if prefix.is_empty() {
            return Err("Mach-O export trie exports an empty name".into());
        }
        names.insert(prefix.to_vec(), flags & 4 != 0);
    }
    let children = trie[end];
    Ok((end + 1, children))
}

fn uleb(bytes: &[u8], at: &mut usize) -> Result<u64> {
    let mut value = 0u64;
    let mut shift = 0;
    loop {
        let byte = *bytes.get(*at).ok_or("truncated Mach-O ULEB128")?;
        *at += 1;
        let part = u64::from(byte & 0x7f);
        if shift >= 64 || (shift == 63 && part > 1) {
            return Err("Mach-O ULEB128 overflows 64 bits".into());
        }
        value |= part << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
        shift += 7;
    }
}

#[cfg(test)]
mod tests;
