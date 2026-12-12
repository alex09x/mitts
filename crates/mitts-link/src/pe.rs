/*
 * Mitts Build — PE32+ executable linking
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod archive;
mod comdat;
mod definition;
mod entry;
mod exports;
mod headers;
mod image;
mod import_library;
mod import_object;
mod imports;
mod options;
mod relocate;
mod segments;
mod select;
mod unwind;

use std::collections::HashMap;
use std::ffi::OsString;

use crate::bytes::Result;

const HELP: &str = "Usage: mitts-link --coff-x64 [/entry:NAME] [/out:PATH] OBJECT...\nLinks AMD64 COFF objects into a Windows PE32+ executable.";

pub fn run(args: impl Iterator<Item = OsString>) -> Result<()> {
    let options = options::Options::parse(args)?;
    if options.help {
        println!("{HELP}");
        return Ok(());
    }
    let mut paths = options
        .inputs
        .iter()
        .map(|path| {
            if path.is_file() {
                Ok(path.clone())
            } else if path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("lib"))
            {
                options.library(path.as_os_str())
            } else {
                Ok(path.clone())
            }
        })
        .collect::<Result<Vec<_>>>()?;
    for library in &options.default_libraries {
        if options.default_library_enabled(library) {
            paths.push(options.library(library)?);
        }
    }
    let mut forced = options.forced.clone();
    let mut exports = options.exports.clone();
    if let Some(path) = &options.definition {
        let contents = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        for export in
            definition::parse(&contents).map_err(|e| format!("{}: {e}", path.display()))?
        {
            if !forced.contains(&export.symbol) {
                forced.push(export.symbol.clone());
            }
            if !exports.contains(&export) {
                exports.push(export);
            }
        }
    }
    loop {
        let inputs = paths
            .iter()
            .map(|path| std::fs::read(path).map_err(|e| format!("{}: {e}", path.display())))
            .collect::<Result<Vec<_>>>()?;
        let (objects, selected) =
            select::inputs(&inputs, &paths, options.entry.as_bytes(), &forced)?;
        let mut discovered = Vec::new();
        let mut versions = HashMap::new();
        let previous_forced = forced.len();
        let previous_exports = exports.len();
        for object in &objects {
            for section in object
                .sections
                .iter()
                .filter(|section| section.name == b".drectve")
            {
                for library in
                    options::directives(section.data, &mut versions, &mut forced, &mut exports)?
                {
                    if !options.default_library_enabled(&library) {
                        continue;
                    }
                    let path = options.library(&library)?;
                    if !paths.contains(&path) && !discovered.contains(&path) {
                        discovered.push(path);
                    }
                }
            }
        }
        if discovered.is_empty()
            && previous_forced == forced.len()
            && previous_exports == exports.len()
        {
            if !options.dll && !exports.is_empty() {
                return Err("PE exports currently require /DLL".into());
            }
            for name in &forced {
                let defined = objects.iter().any(|object| {
                    object.symbols.iter().flatten().any(|symbol| {
                        symbol.storage_class == 2
                            && symbol.section > 0
                            && symbol.name == name.as_slice()
                    })
                }) || selected.iter().any(|import| {
                    (import.code && import.symbol == name.as_slice())
                        || name.strip_prefix(b"__imp_") == Some(import.symbol)
                }) || (name.as_slice() == b"_tls_index"
                    && objects.iter().any(|object| {
                        object.sections.iter().any(|section| {
                            section.name == b".tls" || section.name.starts_with(b".tls$")
                        })
                    }));
                if !defined {
                    return Err(format!(
                        "unresolved COFF /INCLUDE symbol {}",
                        String::from_utf8_lossy(name)
                    ));
                }
            }
            let imports = imports::Table::new(selected)?;
            let dll = if options.dll {
                let name = options
                    .output
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or("invalid DLL filename")?;
                Some(exports::Table::new(name.as_bytes().to_vec(), exports)?)
            } else {
                None
            };
            let library = if let Some(dll) = &dll {
                let path = options
                    .import_library
                    .clone()
                    .unwrap_or_else(|| options.output.with_extension("lib"));
                if path == options.output {
                    return Err("DLL and import library paths must differ".into());
                }
                let name = options
                    .output
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or("invalid DLL filename")?;
                Some((path, import_library::build(name.as_bytes(), &dll.exports)?))
            } else {
                None
            };
            let mut bytes = image::link(
                &objects,
                options.entry.as_bytes(),
                &imports,
                options.gc_sections,
                &forced,
                dll.as_ref(),
            )?;
            headers::put(
                &mut bytes,
                headers::OPTIONAL + 68,
                options.subsystem.to_le_bytes(),
            );
            if let Some((major, minor)) = options.subsystem_version {
                headers::put(&mut bytes, headers::OPTIONAL + 48, major.to_le_bytes());
                headers::put(&mut bytes, headers::OPTIONAL + 50, minor.to_le_bytes());
            }
            crate::publish(&options.output, &[&bytes], 0o755, true)
                .map_err(|e| format!("{}: {e}", options.output.display()))?;
            if let Some((path, bytes)) = library {
                crate::publish(&path, &[&bytes], 0o644, true)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
            }
            return Ok(());
        }
        paths.extend(discovered);
    }
}
