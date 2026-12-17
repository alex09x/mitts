/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which CMake edges Mitts may cache, and what besides their declared inputs their result
//! depends on. Anything outside the shapes CMake writes for compiles, archives and links
//! (launchers, shell expansions, redirections, post-build steps) runs uncached.

use super::ninja::Edge;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Compile,
    Archive,
    Link,
    Other,
}

/// How a cacheable edge is keyed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cacheable {
    pub kind: Kind,
    /// Every program the command runs, by absolute path.
    pub programs: Vec<PathBuf>,
    /// The compiler driver (compile, link): its runtime files join a link's key.
    pub driver: Option<PathBuf>,
    /// Files named on the command line besides the edge's inputs (libraries, scripts).
    pub named_files: Vec<String>,
    /// `-l` libraries with their `-L` directories, resolved when the key is computed.
    pub libraries: Vec<String>,
    pub search_dirs: Vec<PathBuf>,
    /// The key leaves out the build directory: an archive whose command
    /// names no checkout path holds the same bytes in any checkout.
    pub portable: bool,
}

pub fn kind(rule: &str) -> Kind {
    if rule.starts_with("C_COMPILER__") || rule.starts_with("CXX_COMPILER__") {
        Kind::Compile
    } else if rule.contains("_STATIC_LIBRARY_LINKER__") {
        Kind::Archive
    } else if rule.contains("_EXECUTABLE_LINKER__")
        || rule.contains("_SHARED_LIBRARY_LINKER__")
        || rule.contains("_MODULE_LIBRARY_LINKER__")
    {
        Kind::Link
    } else {
        Kind::Other
    }
}

/// Wefti emits generic rule names and puts the language in the description.
/// Require both its command binding and C/C++ description so an unrelated
/// Ninja rule with the same short name does not become a cached action.
pub fn edge_kind(edge: &Edge) -> Kind {
    let standard = kind(&edge.rule);
    // The routed command has extra flags, while COMMAND stays as Ninja supplied it.
    if standard != Kind::Other || !edge.bindings.contains_key("COMMAND") {
        return standard;
    }
    let mut words = edge.description.split_whitespace();
    let verb = words.next();
    if !matches!(words.next(), Some("C" | "CXX")) {
        return Kind::Other;
    }
    match (edge.rule.as_str(), verb, words.next()) {
        ("COMPILE" | "COMPILE_DEPFILE", Some("Building"), Some("object")) => Kind::Compile,
        ("STATIC_ARCHIVE", Some("Linking"), Some("static")) => Kind::Archive,
        (
            "LINK_DEPFILE" | "LINK_EXECUTABLE" | "LINK_SHARED_LIBRARY" | "LINK_MODULE_LIBRARY",
            Some("Linking"),
            Some("executable" | "shared" | "module"),
        ) => Kind::Link,
        _ => Kind::Other,
    }
}

/// `Ok` with how to key the edge, or `Err` with why it runs uncached.
pub fn classify(edge: &Edge, build_dir: &Path) -> Result<Cacheable, String> {
    let kind = edge_kind(edge);
    if kind == Kind::Other {
        return Err("not a compile, archive or link".into());
    }
    if !edge.dyndep.is_empty() {
        return Err("dyndep".into());
    }
    for step in ["PRE_LINK", "POST_BUILD"] {
        if let Some(value) = edge.bindings.get(step) {
            if !value.trim().is_empty() && value.trim() != ":" {
                return Err(format!("{step} commands"));
            }
        }
    }
    let mut text = edge.command.clone();
    if !edge.rspfile.is_empty() {
        text.push(' ');
        text.push_str(&edge.rspfile_content);
    }
    let words = split(&text).ok_or("shell syntax Mitts does not model")?;
    let mut commands: Vec<Vec<String>> = vec![Vec::new()];
    for word in words {
        if word == "&&" {
            commands.push(Vec::new());
        } else {
            commands.last_mut().expect("one command").push(word);
        }
    }
    commands.retain(|c| !(c.is_empty() || c.len() == 1 && c[0] == ":"));
    let mut plan = Cacheable {
        kind,
        programs: Vec::new(),
        driver: None,
        named_files: Vec::new(),
        libraries: Vec::new(),
        search_dirs: Vec::new(),
        portable: false,
    };
    for command in &commands {
        let program = PathBuf::from(&command[0]);
        if !program.is_absolute() {
            return Err(format!("program `{}` is not an absolute path", command[0]));
        }
        if super::toolchain::is_compiler_driver(&program) {
            plan.driver = Some(program.clone());
        }
        plan.programs.push(program);
        scan_arguments(&command[1..], edge, build_dir, &mut plan)?;
    }
    match kind {
        Kind::Compile => {
            if commands.len() != 1 || plan.driver.is_none() {
                return Err("compile command is not one compiler driver call".into());
            }
            let args = &commands[0];
            if edge.deps != "gcc" || edge.depfile.is_empty() || !args.iter().any(|a| a == "-MD") {
                return Err("compile without a full `-MD` depfile".into());
            }
        }
        Kind::Link if plan.driver.is_none() => return Err("link without a compiler driver".into()),
        _ => {}
    }
    plan.named_files.sort();
    plan.named_files.dedup();
    Ok(plan)
}

fn scan_arguments(
    args: &[String],
    edge: &Edge,
    build_dir: &Path,
    plan: &mut Cacheable,
) -> Result<(), String> {
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if let Some(name) = arg.strip_prefix("-l") {
            let name = if name.is_empty() {
                i += 1;
                args.get(i).cloned().unwrap_or_default()
            } else {
                name.to_string()
            };
            if let Some(file) = name.strip_prefix(':') {
                plan.named_files.push(file.to_string());
            } else {
                plan.libraries.push(name);
            }
        } else if let Some(dir) = arg.strip_prefix("-L") {
            let dir = if dir.is_empty() {
                i += 1;
                args.get(i).cloned().unwrap_or_default()
            } else {
                dir.to_string()
            };
            plan.search_dirs.push(build_dir.join(dir));
        } else if arg.starts_with('@') {
            return Err("response file on the command line".into());
        } else {
            let mut candidates = vec![arg.as_str()];
            if let Some(rest) = arg.strip_prefix("-Wl,") {
                candidates.extend(rest.split(','));
            }
            let parts: Vec<&str> = candidates
                .iter()
                .filter_map(|c| c.split_once('=').map(|(_, v)| v))
                .collect();
            candidates.extend(parts);
            for candidate in candidates {
                if candidate.is_empty() || candidate.starts_with('-') {
                    continue;
                }
                // The depfile and response file are written by the edge itself.
                let declared = edge
                    .outputs
                    .iter()
                    .chain(&edge.inputs)
                    .any(|p| p == candidate)
                    || candidate == edge.depfile
                    || candidate == edge.rspfile;
                if !declared && build_dir.join(candidate).is_file() {
                    plan.named_files.push(candidate.to_string());
                }
            }
        }
        i += 1;
    }
    Ok(())
}

/// Words of a `/bin/sh` command line with quotes and backslashes removed; `None` when it
/// uses expansions, substitutions or redirections.
pub fn split(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '\n' => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        other => word.push(other),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            n @ ('"' | '\\' | '$' | '`') => word.push(n),
                            '\n' => {}
                            n => {
                                word.push('\\');
                                word.push(n);
                            }
                        },
                        '$' | '`' => return None,
                        other => word.push(other),
                    }
                }
            }
            '\\' => {
                in_word = true;
                match chars.next()? {
                    '\n' => {}
                    n => word.push(n),
                }
            }
            // `&&` between commands is the one operator CMake writes; it is a word of its own.
            '&' if !in_word && chars.peek() == Some(&'&') => {
                chars.next();
                if !matches!(chars.peek(), None | Some(' ' | '\t' | '\n')) {
                    return None;
                }
                words.push("&&".to_string());
            }
            '$' | '`' | '<' | '>' | '(' | ')' | '*' | '?' | '[' | '~' | '{' | ';' | '|' | '&'
            | '#' => return None,
            other => {
                in_word = true;
                word.push(other);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Some(words)
}

#[cfg(test)]
#[path = "classify_tests.rs"]
mod tests;
