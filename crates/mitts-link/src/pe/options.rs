/*
 * Mitts Build — Windows linker arguments
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;
use std::path::{Path, PathBuf};
use std::{collections::HashMap, ffi::OsString};

pub(super) struct Options {
    pub output: PathBuf,
    pub entry: String,
    pub inputs: Vec<PathBuf>,
    pub library_paths: Vec<PathBuf>,
    pub default_libraries: Vec<OsString>,
    pub no_default_libraries: bool,
    pub excluded_libraries: Vec<String>,
    pub aliases: super::aliases::Aliases,
    pub merges: Vec<super::merge::Rule>,
    pub forced: Vec<Vec<u8>>,
    pub dll: bool,
    pub exports: Vec<super::exports::Export>,
    pub definition: Option<PathBuf>,
    pub import_library: Option<PathBuf>,
    pub subsystem: u16,
    pub subsystem_version: Option<(u16, u16)>,
    pub stack: Option<(u64, u64)>,
    pub manifest_embed: bool,
    pub manifest_inputs: Vec<PathBuf>,
    pub debug: bool,
    pub debug_options: super::pdb_options::DebugOptions,
    pub gc_sections: bool,
    pub help: bool,
}

pub(super) fn directives(
    data: &[u8],
    versions: &mut HashMap<String, String>,
    forced: &mut Vec<Vec<u8>>,
    exports: &mut Vec<super::exports::Export>,
    aliases: &mut super::aliases::Aliases,
    merges: &mut Vec<super::merge::Rule>,
    excluded: &mut Vec<String>,
) -> Result<Vec<OsString>> {
    let text = std::str::from_utf8(data).map_err(|_| "invalid COFF directive encoding")?;
    let mut libraries = Vec::new();
    for word in tokenize(text)? {
        let text = word.to_str().ok_or("invalid COFF directive")?;
        let lower = text.to_ascii_lowercase();
        if lower.starts_with("/defaultlib:") || lower.starts_with("-defaultlib:") {
            libraries.push(text[12..].into());
        } else if lower.starts_with("/disallowlib:")
            || lower.starts_with("-disallowlib:")
            || lower.starts_with("/nodefaultlib:")
            || lower.starts_with("-nodefaultlib:")
        {
            let name = text.split_once(':').unwrap().1;
            if name.is_empty() {
                return Err("empty COFF default-library exclusion".into());
            }
            let name = default_library_name(name);
            if !excluded.contains(&name) {
                excluded.push(name);
            }
        } else if lower.starts_with("/include:") || lower.starts_with("-include:") {
            let name = &text.as_bytes()[9..];
            if name.is_empty() {
                return Err("empty COFF /INCLUDE symbol".into());
            }
            if !forced.iter().any(|existing| existing == name) {
                forced.push(name.to_vec());
            }
        } else if lower.starts_with("/export:") || lower.starts_with("-export:") {
            let export = super::exports::Export::parse(&text[8..])?;
            if !forced.contains(&export.symbol) {
                forced.push(export.symbol.clone());
            }
            if !exports.contains(&export) {
                exports.push(export);
            }
        } else if lower.starts_with("/alternatename:") || lower.starts_with("-alternatename:") {
            super::aliases::insert(aliases, &text[15..])?;
        } else if lower.starts_with("/merge:") || lower.starts_with("-merge:") {
            super::merge::insert(merges, &text[7..])?;
        } else if lower.starts_with("/failifmismatch:") || lower.starts_with("-failifmismatch:") {
            let (name, value) = text[16..]
                .split_once('=')
                .ok_or("invalid COFF failifmismatch directive")?;
            if name.is_empty() || value.is_empty() {
                return Err("invalid COFF failifmismatch directive".into());
            }
            if let Some(previous) = versions.insert(name.to_owned(), value.to_owned()) {
                if previous != value {
                    return Err(format!("conflicting COFF failifmismatch values for {name}"));
                }
            }
        // With CFG disabled, lld likewise accepts this directive without emitting a guard table.
        } else if !lower.starts_with("/guardsym:") && !lower.starts_with("-guardsym:") {
            return Err(format!("unsupported COFF linker directive {text}"));
        }
    }
    Ok(libraries)
}

impl Options {
    pub fn parse(args: impl Iterator<Item = OsString>) -> Result<Self> {
        let mut options = Self {
            output: "a.exe".into(),
            entry: "mainCRTStartup".into(),
            inputs: Vec::new(),
            library_paths: std::env::var_os("LIB")
                .map(|paths| std::env::split_paths(&paths).collect())
                .unwrap_or_default(),
            default_libraries: Vec::new(),
            no_default_libraries: false,
            excluded_libraries: Vec::new(),
            aliases: super::aliases::Aliases::new(),
            merges: Vec::new(),
            forced: Vec::new(),
            dll: false,
            exports: Vec::new(),
            definition: None,
            import_library: None,
            subsystem: 3,
            subsystem_version: None,
            stack: None,
            manifest_embed: false,
            manifest_inputs: Vec::new(),
            debug: false,
            debug_options: super::pdb_options::DebugOptions::default(),
            gc_sections: false,
            help: false,
        };
        let mut files = Vec::new();
        let mut expanded = Vec::new();
        let mut entry_set = false;
        let mut no_entry = false;
        expand(args, &mut files, &mut expanded)?;
        for arg in expanded {
            let text = arg.to_str().ok_or("COFF arguments must be UTF-8")?;
            let lower = text.to_ascii_lowercase();
            if options.debug_options.parse(text)? {
                continue;
            }
            if lower == "/?" || lower == "--help" {
                options.help = true;
            } else if lower.starts_with("/entry:") {
                options.entry = text[7..].to_owned();
                entry_set = true;
            } else if lower.starts_with("/out:") {
                options.output = text[5..].into();
            } else if lower.starts_with("/libpath:") {
                options.library_paths.push(text[9..].into());
            } else if lower.starts_with("/defaultlib:") {
                options.default_libraries.push(text[12..].into());
            } else if lower == "/nodefaultlib" {
                options.no_default_libraries = true;
            } else if let Some(name) = lower.strip_prefix("/nodefaultlib:") {
                if name.is_empty() {
                    return Err("/NODEFAULTLIB requires a library name".into());
                }
                options.excluded_libraries.push(default_library_name(name));
            } else if lower.starts_with("/include:") {
                let name = &text.as_bytes()[9..];
                if name.is_empty() {
                    return Err("empty COFF /INCLUDE symbol".into());
                }
                options.forced.push(name.to_vec());
            } else if lower == "/dll" {
                options.dll = true;
            } else if lower.starts_with("/alternatename:") {
                super::aliases::insert(&mut options.aliases, &text[15..])?;
            } else if lower.starts_with("/merge:") {
                super::merge::insert(&mut options.merges, &text[7..])?;
            } else if lower == "/noentry" {
                no_entry = true;
            } else if lower.starts_with("/def:") {
                if text.len() == 5 || options.definition.is_some() {
                    return Err("/DEF requires one non-empty definition file".into());
                }
                options.definition = Some(text[5..].into());
            } else if lower.starts_with("/implib:") {
                if text.len() == 8 || options.import_library.is_some() {
                    return Err("/IMPLIB requires one non-empty path".into());
                }
                options.import_library = Some(text[8..].into());
            } else if lower.starts_with("/export:") {
                let export = super::exports::Export::parse(&text[8..])?;
                options.forced.push(export.symbol.clone());
                options.exports.push(export);
            } else if lower == "/manifest:embed" {
                options.manifest_embed = true;
            } else if lower.starts_with("/manifestinput:") {
                if text.len() == 15 {
                    return Err("/MANIFESTINPUT requires a path".into());
                }
                options.manifest_inputs.push(text[15..].into());
            } else if let Some(value) = lower.strip_prefix("/stack:") {
                options.stack = Some(super::stack::parse(value)?);
            } else if let Some(value) = lower.strip_prefix("/subsystem:") {
                let (name, version) = value
                    .split_once(',')
                    .map_or((value, None), |(name, version)| (name, Some(version)));
                options.subsystem = match name {
                    "windows" => 2,
                    "console" => 3,
                    _ => return Err(format!("unsupported PE subsystem {name}")),
                };
                options.subsystem_version = version
                    .map(|version| {
                        let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
                        Ok::<_, &'static str>((
                            major
                                .parse::<u16>()
                                .map_err(|_| "invalid PE subsystem version")?,
                            minor
                                .parse::<u16>()
                                .map_err(|_| "invalid PE subsystem version")?,
                        ))
                    })
                    .transpose()?;
            } else if let Some(choices) = lower.strip_prefix("/opt:") {
                for choice in choices.split(',') {
                    match choice {
                        "ref" => options.gc_sections = true,
                        "noref" => options.gc_sections = false,
                        "icf" | "noicf" => {}
                        _ => return Err(format!("unsupported COFF optimization {choice}")),
                    }
                }
            } else if lower == "/nologo"
                || lower == "/wx"
                || lower == "/nxcompat"
                || lower == "/dynamicbase"
                || lower == "/machine:x64"
            {
                // These options describe output properties already emitted by this linker.
            } else if text.starts_with('/') && !Path::new(text).exists() {
                return Err(format!("unsupported COFF option {text}"));
            } else {
                options.inputs.push(arg.into());
            }
        }
        options.debug = options.debug_options.enabled;
        if !options.manifest_inputs.is_empty() && !options.manifest_embed {
            return Err("/MANIFESTINPUT requires /MANIFEST:EMBED".into());
        }
        if !options.dll
            && (!options.exports.is_empty()
                || options.definition.is_some()
                || options.import_library.is_some())
        {
            return Err("PE exports currently require /DLL".into());
        }
        if no_entry && (!options.dll || entry_set) {
            return Err("/NOENTRY requires /DLL and cannot be combined with /ENTRY".into());
        }
        if options.dll && !entry_set {
            options.entry = if no_entry { "" } else { "DllMainCRTStartup" }.into();
        }
        if !options.help && ((!no_entry && options.entry.is_empty()) || options.inputs.is_empty()) {
            return Err("COFF linking requires an entry symbol and input objects".into());
        }
        Ok(options)
    }
    pub fn default_library_enabled(&self, name: &std::ffi::OsStr) -> bool {
        !self.no_default_libraries
            && !self
                .excluded_libraries
                .contains(&default_library_name(&name.to_string_lossy()))
    }
    pub fn library(&self, name: &std::ffi::OsStr) -> Result<PathBuf> {
        let mut name = PathBuf::from(name);
        if name.extension().is_none() {
            name.set_extension("lib");
        }
        if name.is_file() {
            return Ok(name);
        }
        for dir in &self.library_paths {
            let path = dir.join(&name);
            if path.is_file() {
                return Ok(path);
            }
        }
        Err(format!("cannot find COFF library {}", name.display()))
    }
}

fn default_library_name(name: &str) -> String {
    let name = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    name.strip_suffix(".lib").unwrap_or(&name).to_owned()
}

fn expand(
    args: impl Iterator<Item = OsString>,
    files: &mut Vec<PathBuf>,
    result: &mut Vec<OsString>,
) -> Result<()> {
    for arg in args {
        let Some(text) = arg.to_str() else {
            return Err("COFF arguments must be UTF-8".into());
        };
        let Some(path) = text.strip_prefix('@') else {
            result.push(arg);
            continue;
        };
        let path = std::fs::canonicalize(path)
            .map_err(|error| format!("response file {path}: {error}"))?;
        if files.contains(&path) || files.len() >= 32 {
            return Err("recursive or deeply nested COFF response file".into());
        }
        let bytes = std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        let text = decode(&bytes)?;
        let words = tokenize(&text)?;
        files.push(path);
        expand(words.into_iter(), files, result)?;
        files.pop();
    }
    Ok(())
}

fn decode(bytes: &[u8]) -> Result<String> {
    if let Some(bytes) = bytes.strip_prefix(&[0xff, 0xfe]) {
        let (words, tail) = bytes.as_chunks::<2>();
        if !tail.is_empty() {
            return Err("truncated UTF-16 response file".into());
        }
        return String::from_utf16(
            &words
                .iter()
                .map(|word| u16::from_le_bytes(*word))
                .collect::<Vec<_>>(),
        )
        .map_err(|_| "invalid UTF-16 response file".into());
    }
    String::from_utf8(
        bytes
            .strip_prefix(b"\xef\xbb\xbf")
            .unwrap_or(bytes)
            .to_vec(),
    )
    .map_err(|_| "invalid UTF-8 response file".into())
}

fn tokenize(text: &str) -> Result<Vec<OsString>> {
    let mut result = Vec::new();
    let mut chars = text.chars().peekable();
    while chars.peek().is_some() {
        while chars.peek().is_some_and(|ch| ch.is_ascii_whitespace()) {
            chars.next();
        }
        if chars.peek().is_none() {
            break;
        }
        let mut word = String::new();
        let mut quoted = false;
        loop {
            let mut slashes = 0;
            while chars.peek() == Some(&'\\') {
                chars.next();
                slashes += 1;
            }
            if chars.peek() == Some(&'"') {
                chars.next();
                word.extend(std::iter::repeat_n('\\', slashes / 2));
                if slashes % 2 == 0 {
                    quoted = !quoted;
                } else {
                    word.push('"');
                }
            } else {
                word.extend(std::iter::repeat_n('\\', slashes));
                match chars.peek() {
                    None => break,
                    Some(ch) if ch.is_ascii_whitespace() && !quoted => break,
                    _ => word.push(chars.next().unwrap()),
                }
            }
        }
        if quoted {
            return Err("unterminated quote in COFF response file".into());
        }
        result.push(word.into());
    }
    Ok(result)
}

#[cfg(test)]
#[path = "options_tests.rs"]
mod tests;
