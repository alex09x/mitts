/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names of libraries, and the files that a linker takes for them.

/// A library as in `-l [KIND[:MODIFIERS]=]NAME[:RENAME]`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Library {
    pub(super) name: String,
    pub(super) is_static: bool,
    pub(super) is_verbatim: bool,
}

impl Library {
    /// `None` for what is no file in a library directory: a framework of macOS, or a library of
    /// Windows that rustc makes up itself.
    pub(super) fn parse(spec: &str) -> Option<Self> {
        let (kind, name) = spec.split_once('=').unwrap_or(("", spec));
        let (kind, modifiers) = kind.split_once(':').unwrap_or((kind, ""));
        if !matches!(kind, "" | "static" | "dylib") {
            return None;
        }
        let name = name.rsplit_once(':').map_or(name, |(_, renamed)| renamed);
        Some(Self {
            name: name.to_string(),
            is_static: kind == "static",
            is_verbatim: modifiers.split(',').any(|word| word == "+verbatim"),
        })
    }

    /// `-lfoo` or, for GNU's linker, `-l:libfoo.a`, which is the name of the file.
    pub(super) fn of_linker(name: &str) -> Self {
        let exact = name.strip_prefix(':');
        Self {
            name: exact.unwrap_or(name).to_string(),
            is_static: false,
            is_verbatim: exact.is_some(),
        }
    }

    pub(super) fn archives(&self) -> Vec<String> {
        let name = &self.name;
        match self.is_verbatim {
            true => vec![name.clone()],
            false => vec![
                format!("lib{name}.a"),
                format!("{name}.lib"),
                format!("lib{name}.dll.a"),
            ],
        }
    }
}

impl Library {
    /// The names it can have on any system.
    pub(super) fn file_names(&self) -> Vec<String> {
        let mut names = self.archives();
        let shared = ["so", "dylib", "tbd"].iter().filter(|_| !self.is_verbatim);
        names.extend(shared.map(|end| format!("lib{}.{end}", self.name)));
        names
    }
}

/// What the linker of a target does with a library that is there in both forms.
pub(super) struct Linker {
    /// The extensions of shared libraries.
    pub(super) shared: &'static [&'static str],
    /// Whether it takes the shared one when nobody said `static`.
    pub(super) prefers_shared: bool,
}

impl Linker {
    /// `words` are all flags and link arguments: some of them make everything static.
    pub(super) fn of(triple: &str, mut words: impl Iterator<Item = impl AsRef<str>>) -> Self {
        let shared: &[&str] = match triple {
            _ if triple.contains("-apple-") => &["dylib", "tbd", "so"],
            _ if triple.contains("-windows") => &[],
            _ => &["so"],
        };
        let makes_static = |word: &str| {
            let words = ["crt-static", "-static", "-Bstatic"];
            words.iter().any(|flag| word.contains(flag))
        };
        let is_static = triple.contains("musl") || words.any(|word| makes_static(word.as_ref()));
        Self {
            shared,
            prefers_shared: !is_static,
        }
    }
}
