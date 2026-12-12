/*
 * Mitts Link — Windows PDB options
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct DebugOptions {
    pub enabled: bool,
    output: Option<PathBuf>,
    alternate: Option<String>,
    natvis: Vec<PathBuf>,
}

impl DebugOptions {
    pub fn parse(&mut self, arg: &str) -> Result<bool> {
        let lower = arg.to_ascii_lowercase();
        if lower == "/debug" || lower == "/debug:full" {
            self.enabled = true;
        } else if lower == "/debug:none" {
            self.enabled = false;
        } else if lower.starts_with("/debug:") {
            return Err(format!("unsupported COFF debug mode {arg}"));
        } else if lower.starts_with("/pdbaltpath:") {
            let value = &arg[12..];
            if value.is_empty() {
                return Err("/PDBALTPATH requires a path".into());
            }
            self.alternate = Some(value.to_owned());
        } else if lower.starts_with("/pdb:") {
            let value = &arg[5..];
            if value.is_empty() {
                return Err("/PDB requires a path".into());
            }
            self.output = Some(value.into());
        } else if lower.starts_with("/natvis:") {
            let value = &arg[8..];
            if value.is_empty() {
                return Err("/NATVIS requires a file path".into());
            }
            self.natvis.push(value.into());
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    pub fn paths(&self, output: &Path) -> Result<(PathBuf, String)> {
        let pdb = self
            .output
            .clone()
            .unwrap_or_else(|| output.with_extension("pdb"));
        let basename = pdb
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("PDB filename is not valid UTF-8")?;
        let recorded = match &self.alternate {
            Some(path) => path.replace("%_PDB%", basename),
            None => pdb
                .to_str()
                .ok_or("PDB path is not valid UTF-8")?
                .to_owned(),
        };
        if recorded.is_empty() || recorded.contains('\0') {
            return Err("invalid PDB debug path".into());
        }
        Ok((pdb, recorded))
    }

    pub fn sources(&self) -> Result<Vec<super::pdb_source::Source>> {
        let mut sources: Vec<super::pdb_source::Source> = Vec::new();
        for path in &self.natvis {
            let name = path.to_str().ok_or("Natvis path is not valid UTF-8")?;
            let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let source = super::pdb_source::Source::new(name.to_owned(), data)?;
            if let Some(previous) = sources
                .iter()
                .find(|old| old.normalized == source.normalized)
            {
                if previous.data != source.data {
                    return Err("conflicting Natvis paths normalize to the same name".into());
                }
            } else {
                sources.push(source);
            }
        }
        Ok(sources)
    }
}

pub(super) fn distinct(left: &Path, right: &Path) -> Result<()> {
    fn destination(path: &Path) -> Result<PathBuf> {
        if let Ok(existing) = path.canonicalize() {
            return Ok(existing);
        }
        let name = path.file_name().ok_or("invalid output filename")?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        Ok(parent
            .canonicalize()
            .map_err(|e| format!("{}: {e}", parent.display()))?
            .join(name))
    }
    let a = destination(left)?;
    let b = destination(right)?;
    let same = if cfg!(windows) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    };
    if same {
        return Err("PE, PDB and import library paths must differ".into());
    }
    Ok(())
}
