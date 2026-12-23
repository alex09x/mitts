/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The files that a request could mean.

use super::library::Linker;
use super::listings::Listings;
use super::request::Request;
use super::MISSING;
use crate::core::watched;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What a search came to.
#[derive(Debug, Default)]
pub(super) struct Search {
    /// By library or argument, then by directory and file name.
    pub(super) found: BTreeMap<String, BTreeMap<String, PathBuf>>,
    /// The state of files that would be meant if they were there.
    pub(super) absent: Vec<(PathBuf, String)>,
    /// The directories whose archives all count, and these archives.
    pub(super) listed: Vec<(PathBuf, Vec<String>)>,
}

impl Request {
    /// Every file that the request could mean. `is_known` says which of them are in the key by
    /// other ways, or cannot change.
    pub(super) fn search(
        &self,
        linker: &Linker,
        bases: &[&Path],
        listings: &Listings,
        is_known: impl Fn(&Path) -> bool,
    ) -> Search {
        let mut search = Search::default();
        let mut add = |of: &str, at: String, path: PathBuf| {
            let files = search.found.entry(of.to_string()).or_default();
            if !is_known(&path) {
                files.insert(at, path);
            }
        };
        // Whether a file is there. If not, it is waited for.
        let mut absent = Vec::new();
        let mut is_there = |path: &Path, may_be: bool| {
            let is_there = may_be && path.is_file();
            if !is_there {
                let state = watched::metadata(path).filter(|_| may_be);
                absent.push((path.to_path_buf(), state.unwrap_or(MISSING.to_string())));
            }
            is_there
        };
        for (n, dir) in self.dirs.iter().enumerate() {
            let names = listings.of(dir);
            for library in &self.libraries {
                let of = format!("lib:{}", library.name);
                let mut is_shared = false;
                let is_static = library.is_static || library.is_verbatim;
                for end in linker.shared.iter().filter(|_| !is_static) {
                    let file = format!("lib{}.{end}", library.name);
                    let path = dir.join(&file);
                    if is_there(&path, names.may_have(&file)) {
                        is_shared |= linker.prefers_shared;
                        add(&of, format!("{n}/{file}"), path);
                    }
                }
                for file in library.archives().iter().filter(|_| !is_shared) {
                    let path = dir.join(file);
                    if is_there(&path, names.may_have(file)) {
                        add(&of, format!("{n}/{file}"), path);
                    }
                }
            }
        }
        let mut listed = Vec::new();
        for (n, dir) in self.dirs.iter().enumerate().filter(|_| self.has_unknown) {
            let archives = archives_in(dir);
            for file in &archives {
                add("lib", format!("{n}/{file}"), dir.join(file));
            }
            listed.push((dir.clone(), archives));
        }
        for (n, argument) in self.arguments.iter().enumerate() {
            let files = self.files_in(argument, bases);
            for (m, path) in files.into_iter().enumerate() {
                if is_there(&path, true) {
                    add(&format!("arg:{n}"), m.to_string(), path);
                }
            }
        }
        Search {
            absent,
            listed,
            ..search
        }
    }

    /// The files that an argument may stand for, as `/x/libfoo.a`, `../libfoo.a`,
    /// `-Wl,-force_load,/x/libfoo.a`, `/MANIFESTINPUT:C:\x\app.manifest` or `-Tlink.x`. The linker
    /// also looks up some names in the library directories.
    fn files_in(&self, argument: &str, bases: &[&Path]) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = Vec::new();
        for word in argument.split(',').chain([argument]) {
            let after = |mark: char| word.split_once(mark).map(|(_, rest)| rest);
            let names = [Some(word), after('='), after(':'), word.strip_prefix('@')];
            let is_file = |name: &&str| name.contains(['.', '/', '\\']) && !name.starts_with('-');
            let script = word.strip_prefix("-T").filter(|name| !name.is_empty());
            let names = names.into_iter().flatten().filter(is_file).chain(script);
            for name in names {
                let is_plain = !name.contains(['/', '\\']);
                let dirs = self.dirs.iter().filter(|_| is_plain).map(PathBuf::as_path);
                for dir in bases.iter().copied().chain(dirs) {
                    let path = dir.join(name);
                    if !files.contains(&path) {
                        files.push(path);
                    }
                }
            }
        }
        files
    }
}

pub(super) fn archives_in(dir: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let archives = entries.filter_map(|entry| {
        let name = entry.file_name().into_string().ok()?;
        let is_archive = [".a", ".lib"].iter().any(|end| name.ends_with(end));
        (is_archive && entry.path().is_file()).then_some(name)
    });
    let mut archives: Vec<String> = archives.collect();
    archives.sort();
    archives
}
