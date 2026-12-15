/*
 * Mitts Build — PE32+ executable linking
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod aliases;
mod archive;
mod codeview;
mod codeview_prune;
mod codeview_relocate;
mod comdat;
mod config;
mod definition;
mod entry;
mod exports;
mod headers;
mod image;
mod image_relocations;
mod import_library;
mod import_object;
mod imports;
mod manifest;
mod merge;
#[allow(
    dead_code,
    reason = "MSF serialization is used by the PDB writer under development"
)]
mod msf;
mod options;
#[allow(
    dead_code,
    reason = "PDB attachment is being integrated with executable output"
)]
mod pdb_attach;
#[allow(
    dead_code,
    reason = "PDB DBI streams are being integrated with debug output"
)]
mod pdb_dbi;
#[allow(
    dead_code,
    reason = "PDB section maps are being integrated with debug output"
)]
mod pdb_dbi_layout;
#[allow(
    dead_code,
    reason = "PE CodeView directory is being integrated with PDB output"
)]
mod pdb_debug;
#[allow(
    dead_code,
    reason = "PDB field records are not yet integrated into debug output"
)]
mod pdb_fields;
mod pdb_file_static;
#[allow(
    dead_code,
    reason = "PDB image assembly is being integrated with executable output"
)]
mod pdb_image;
#[allow(
    dead_code,
    reason = "PDB stream serialization is being integrated with debug output"
)]
mod pdb_info;
#[allow(
    dead_code,
    reason = "PDB module streams are being integrated with debug output"
)]
mod pdb_module;
mod pdb_msf_read;
#[allow(
    dead_code,
    reason = "PDB string tables are being integrated with debug output"
)]
mod pdb_names;
mod pdb_options;
#[allow(
    dead_code,
    reason = "PDB public symbol indexes are being integrated with debug output"
)]
mod pdb_publics;
mod pdb_publish;
#[allow(
    dead_code,
    reason = "PDB scopes are being integrated with debug output"
)]
mod pdb_scope;
#[allow(
    dead_code,
    reason = "PDB injected sources are being integrated with debug output"
)]
mod pdb_source;
mod pdb_symbol_support;
#[allow(
    dead_code,
    reason = "PDB symbol rewriting is being integrated with debug output"
)]
mod pdb_symbols;
#[allow(
    dead_code,
    reason = "PDB type index merging is being integrated with debug output"
)]
mod pdb_type_merge;
mod pdb_type_server;
#[allow(
    dead_code,
    reason = "PDB type streams are being integrated with debug output"
)]
mod pdb_types;
#[allow(
    dead_code,
    reason = "PDB writer still needs executable debug-directory integration"
)]
mod pdb_writer;
mod placement;
mod relocate;
mod resource;
mod resource_emit;
mod resource_payload;
mod resource_res;
mod resource_tree;
mod segments;
mod select;
mod stack;
mod unwind;

use std::collections::HashMap;
use std::ffi::OsString;

use crate::bytes::Result;
use crate::pe::config::ImageConfig;

const HELP: &str = "Usage: mitts-link --coff-x64 [/entry:NAME] [/out:PATH] INPUT...\nLinks AMD64 COFF objects, libraries and .res files into a Windows PE32+ executable or DLL.";

pub fn run(args: impl Iterator<Item = OsString>) -> Result<()> {
    let mut options = options::Options::parse(args)?;
    if options.help {
        println!("{HELP}");
        return Ok(());
    }
    let explicit_paths = options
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
    let mut paths = explicit_paths.clone();
    let mut default_libraries = options.default_libraries.clone();
    let mut forced = options.forced.clone();
    let mut exports = options.exports.clone();
    let mut aliases = options.aliases.clone();
    let mut merges = options.merges.clone();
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
        let mut inputs = Vec::new();
        let mut input_paths = Vec::new();
        let mut resources = Vec::new();
        for path in &paths {
            let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("res"))
                || resource_res::looks_like(&bytes)
            {
                resources.push(bytes);
            } else {
                inputs.push(bytes);
                input_paths.push(path.clone());
            }
        }
        let (objects, selected) = select::inputs(
            &inputs,
            &input_paths,
            options.entry.as_bytes(),
            &forced,
            &aliases,
        )?;
        let mut versions = HashMap::new();
        let previous_forced = forced.len();
        let previous_exports = exports.len();
        let previous_aliases = aliases.len();
        aliases::collect_local_weak(&objects, &mut aliases);
        for object in &objects {
            for section in object
                .sections
                .iter()
                .filter(|section| section.name == b".drectve")
            {
                for library in options::directives(
                    section.data,
                    &mut versions,
                    &mut forced,
                    &mut exports,
                    &mut aliases,
                    &mut merges,
                    &mut options.excluded_libraries,
                )? {
                    if !default_libraries.contains(&library) {
                        default_libraries.push(library);
                    }
                }
            }
        }
        let mut next_paths = explicit_paths.clone();
        for library in &default_libraries {
            if options.default_library_enabled(library) {
                let path = options.library(library)?;
                if !next_paths.contains(&path) {
                    next_paths.push(path);
                }
            }
        }
        if next_paths == paths
            && previous_forced == forced.len()
            && previous_exports == exports.len()
            && previous_aliases == aliases.len()
        {
            if options.debug {
                codeview::validate(&objects)?;
            }
            if !options.dll && !exports.is_empty() {
                return Err("PE exports currently require /DLL".into());
            }
            for name in &forced {
                let defined = |candidate: &[u8]| {
                    candidate == b"__ImageBase"
                        || objects.iter().any(|object| {
                            object.symbols.iter().flatten().any(|symbol| {
                                symbol.storage_class == 2
                                    && symbol.section > 0
                                    && symbol.name == candidate
                            })
                        })
                        || selected.iter().any(|import| {
                            (import.code && import.symbol == candidate)
                                || candidate.strip_prefix(b"__imp_") == Some(import.symbol)
                        })
                        || (candidate == b"_tls_index"
                            && objects.iter().any(|object| {
                                object.sections.iter().any(|section| {
                                    section.name == b".tls" || section.name.starts_with(b".tls$")
                                })
                            }))
                };
                if aliases::resolve(&aliases, name, defined)?.is_none() {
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
            let pdb = if options.debug {
                let (path, recorded) = options.debug_options.paths(&options.output)?;
                pdb_options::distinct(&path, &options.output)?;
                if let Some((library_path, _)) = &library {
                    pdb_options::distinct(&path, library_path)?;
                }
                let sources = options.debug_options.sources()?;
                Some((path, recorded, sources))
            } else {
                None
            };
            let manifest = if options.manifest_embed {
                Some(manifest::merge(&options.manifest_inputs, options.dll)?)
            } else {
                None
            };
            let pdb_result = std::cell::RefCell::new(None);
            let mut bytes = image::link(
                &objects,
                options.entry.as_bytes(),
                &imports,
                ImageConfig {
                    gc_sections: options.gc_sections,
                    forced: &forced,
                    dll: dll.as_ref(),
                    aliases: &aliases,
                    merges: &merges,
                    debug: options.debug,
                    resources: &resources,
                    manifest: manifest.as_deref(),
                    pdb: pdb
                        .as_ref()
                        .map(|(_, recorded, sources)| config::PdbOutput {
                            path: recorded.as_bytes(),
                            sources,
                            result: &pdb_result,
                        }),
                },
            )?;
            headers::put(
                &mut bytes,
                headers::OPTIONAL + 68,
                options.subsystem.to_le_bytes(),
            );
            if let Some((reserve, commit)) = options.stack {
                headers::put(&mut bytes, headers::OPTIONAL + 72, reserve.to_le_bytes());
                headers::put(&mut bytes, headers::OPTIONAL + 80, commit.to_le_bytes());
            }
            if let Some((major, minor)) = options.subsystem_version {
                headers::put(&mut bytes, headers::OPTIONAL + 48, major.to_le_bytes());
                headers::put(&mut bytes, headers::OPTIONAL + 50, minor.to_le_bytes());
            }
            if let Some((path, _, _)) = pdb {
                let contents = pdb_result
                    .into_inner()
                    .ok_or("PDB output was not generated")?;
                pdb_publish::pair(&options.output, &bytes, &path, &contents)?;
            } else {
                crate::publish(&options.output, &[&bytes], 0o755, true)
                    .map_err(|e| format!("{}: {e}", options.output.display()))?;
            }
            if let Some((path, bytes)) = library {
                crate::publish(&path, &[&bytes], 0o644, true)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
            }
            return Ok(());
        }
        paths = next_paths;
    }
}
