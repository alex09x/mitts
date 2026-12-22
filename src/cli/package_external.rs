/*
 * Mitts Build — a readme or license file outside the package directory
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `readme = "../README.md"`: as Cargo, the file is copied into the archive root and the
//! published manifest names the copy. A file of that name in the package root wins.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use toml::{Table, Value};

const KEYS: [&str; 2] = ["readme", "license-file"];

pub struct ExternalFile {
    /// The path the manifest declares.
    pub declared: String,
    /// The name in the archive root.
    pub name: String,
    pub source: PathBuf,
}

/// The file `declared` names, when it is outside the package in `dir`.
fn external(declared: &str, dir: &Path) -> Option<ExternalFile> {
    let dir = std::path::absolute(dir).ok()?;
    let source = super::metadata_deps::lexical(&dir.join(declared));
    if source.starts_with(super::metadata_deps::lexical(&dir)) {
        return None;
    }
    let name = source.file_name()?.to_str()?.to_owned();
    Some(ExternalFile {
        declared: declared.to_owned(),
        name,
        source,
    })
}

pub fn is_external(declared: &str, dir: &Path) -> bool {
    external(declared, dir).is_some()
}

/// The readme and license file that `manifest` takes from outside the package in `dir`.
pub fn files(manifest: &Table, dir: &Path) -> Vec<ExternalFile> {
    let package = manifest.get("package").and_then(Value::as_table);
    let mut found: Vec<ExternalFile> = Vec::new();
    for key in KEYS {
        let declared = package.and_then(|p| p.get(key)).and_then(Value::as_str);
        if let Some(file) = declared.and_then(|declared| external(declared, dir)) {
            if !found.iter().any(|f| f.name == file.name) {
                found.push(file);
            }
        }
    }
    found
}

/// Names the copies in the archive root instead of the files outside the package.
pub fn point_to_copies(manifest: &mut Table, dir: &Path) {
    let Some(package) = manifest.get_mut("package").and_then(Value::as_table_mut) else {
        return;
    };
    for key in KEYS {
        let file = package
            .get(key)
            .and_then(Value::as_str)
            .and_then(|declared| external(declared, dir));
        if let Some(file) = file {
            package.insert(key.into(), file.name.into());
        }
    }
}

/// Adds the outside files to the archive, except where `packaged` already has the name.
pub fn append<W: std::io::Write>(
    archive: &mut tar::Builder<W>,
    prefix: &str,
    files: &[ExternalFile],
    packaged: &mut std::collections::HashSet<String>,
) -> Result<()> {
    for file in files {
        if !packaged.insert(file.name.clone()) {
            continue;
        }
        let bytes = std::fs::read(&file.source)
            .with_context(|| format!("cannot read `{}`", file.declared))?;
        append_bytes(archive, prefix, &file.name, &bytes)?;
    }
    Ok(())
}

/// One regular file with fixed metadata.
pub fn append_bytes<W: std::io::Write>(
    archive: &mut tar::Builder<W>,
    prefix: &str,
    name: &str,
    bytes: &[u8],
) -> Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(bytes.len() as u64);
    header.set_mode(0o644);
    header.set_mtime(0);
    header.set_cksum();
    archive.append_data(&mut header, Path::new(prefix).join(name), bytes)?;
    Ok(())
}

/// Cargo's warning for an outside file whose name the package root already has.
pub fn shadowed_warnings(manifest: &Table, dir: &Path) -> Vec<String> {
    files(manifest, dir)
        .into_iter()
        .filter(|file| dir.join(&file.name).is_file())
        .map(|file| {
            format!(
                "`{}` is outside of the package, but there is already a file named `{}` in the \
                 root of the package. The archived crate will contain the copy in the root of \
                 the package.",
                file.declared, file.name
            )
        })
        .collect()
}
