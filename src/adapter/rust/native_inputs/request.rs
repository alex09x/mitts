/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a unit asks for, put together from flags, build scripts and attributes.

use super::Library;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// What a unit asks of rustc and the linker.
#[derive(Clone, Debug, Default)]
pub(super) struct Request {
    pub(super) libraries: BTreeSet<Library>,
    /// A library is asked for whose name is not known, as `#[link(name = $name)]` in a macro.
    pub(super) has_unknown: bool,
    /// Also the ones that are not there.
    pub(super) dirs: Vec<PathBuf>,
    pub(super) arguments: Vec<String>,
    /// The last argument was `-l` or `-L` alone: the next one says what.
    pending: Option<char>,
}

impl Request {
    pub(super) fn library(&mut self, spec: &str) {
        self.libraries.extend(Library::parse(spec));
    }

    /// `[KIND=]PATH`, a relative path in each of `bases`.
    pub(super) fn dir(&mut self, spec: &str, bases: &[&Path]) {
        let path = match spec.split_once('=') {
            Some(("native" | "all", path)) => path,
            Some(("dependency" | "crate" | "framework", _)) => return,
            _ => spec,
        };
        for base in bases {
            let dir = base.join(path);
            if !self.dirs.contains(&dir) {
                self.dirs.push(dir);
            }
        }
    }

    /// `-l NAME`, `-lNAME`, `-L PATH`, `-LPATH` and `-C link-arg=X` among the words of a command
    /// line.
    pub(super) fn flags<'a>(&mut self, mut words: impl Iterator<Item = &'a str>, bases: &[&Path]) {
        while let Some(word) = words.next() {
            if let Some((option, value)) = word.split_once('=') {
                if option.ends_with("link-arg") {
                    self.argument(value, bases);
                    continue;
                }
                if option.ends_with("link-args") {
                    for value in value.split_whitespace() {
                        self.argument(value, bases);
                    }
                    continue;
                }
            }
            let (is_library, attached) = match (word.strip_prefix("-l"), word.strip_prefix("-L")) {
                (Some(attached), _) => (true, attached),
                (_, Some(attached)) => (false, attached),
                _ => continue,
            };
            let value = match attached {
                "" => words.next(),
                attached => Some(attached),
            };
            match value {
                Some(value) if is_library => self.library(value),
                Some(value) => self.dir(value, bases),
                None => {}
            }
        }
    }

    /// An argument for the linker. It may name a library or a directory, too, or the next one does.
    pub(super) fn argument(&mut self, argument: &str, bases: &[&Path]) {
        for word in argument.split(',') {
            let after = |option: &str| {
                let start = word.get(..option.len())?;
                start
                    .eq_ignore_ascii_case(option)
                    .then(|| &word[option.len()..])
            };
            if let Some(option) = self.pending.filter(|_| word != "-Xlinker" && word != "-Wl") {
                self.pending = None;
                self.asked(option, word, bases);
            } else if let Some(dir) = after("/LIBPATH:").or(after("-LIBPATH:")) {
                self.asked('L', dir.trim_matches('"'), bases);
            } else if let Some(name) = word.strip_prefix("-l").or(after("--library=")) {
                self.asked('l', name, bases);
            } else if let Some(dir) = word.strip_prefix("-L").or(after("--library-path=")) {
                self.asked('L', dir, bases);
            }
        }
        self.arguments.push(argument.to_string());
    }

    fn asked(&mut self, option: char, value: &str, bases: &[&Path]) {
        match value {
            "" => self.pending = Some(option),
            name if option == 'l' => {
                self.libraries.insert(Library::of_linker(name));
            }
            dir => self.dir(dir, bases),
        }
    }
}
