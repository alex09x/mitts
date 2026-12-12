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
mod headers;
mod image;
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
        paths.push(options.library(library)?);
    }
    loop {
        let inputs = paths
            .iter()
            .map(|path| std::fs::read(path).map_err(|e| format!("{}: {e}", path.display())))
            .collect::<Result<Vec<_>>>()?;
        let (objects, selected) = select::inputs(&inputs, &paths, options.entry.as_bytes())?;
        let mut discovered = Vec::new();
        let mut versions = HashMap::new();
        for object in &objects {
            for section in object
                .sections
                .iter()
                .filter(|section| section.name == b".drectve")
            {
                for library in options::directives(section.data, &mut versions)? {
                    let path = options.library(&library)?;
                    if !paths.contains(&path) && !discovered.contains(&path) {
                        discovered.push(path);
                    }
                }
            }
        }
        if discovered.is_empty() {
            let imports = imports::Table::new(selected)?;
            let bytes = image::link(
                &objects,
                options.entry.as_bytes(),
                &imports,
                options.gc_sections,
            )?;
            return crate::publish(&options.output, &[&bytes], 0o755, true)
                .map_err(|e| format!("{}: {e}", options.output.display()));
        }
        paths.extend(discovered);
    }
}
