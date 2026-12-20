// Mitts Build — check for newly shadowed CMake headers.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

//! A depfile records the header that won a search, never the places the
//! compiler tried first. A cached result is unsafe if an earlier directory
//! now supplies that relative path. In ambiguous cases let the compiler
//! decide (or use a fresh, validated preprocessing result).

use super::{classify, ninja};
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

pub(super) struct Search {
    build: PathBuf,
    source: PathBuf,
    roots: Vec<PathBuf>,
}

impl Search {
    pub(super) fn new(build: &Path, edge: &ninja::Edge) -> Option<Self> {
        let source = build.join(edge.inputs.first()?);
        let mut quote = vec![source.parent()?.to_owned()];
        let mut user = Vec::new();
        let mut system = Vec::new();
        let mut after = Vec::new();
        let words = classify::split(&edge.command)?;
        let mut args = words.iter().skip(1);
        while let Some(arg) = args.next() {
            for (prefix, list) in [
                ("-I", &mut user),
                ("-iquote", &mut quote),
                ("-isystem", &mut system),
                ("-idirafter", &mut after),
            ] {
                if let Some(rest) = arg.strip_prefix(prefix) {
                    let name = if rest.is_empty() { args.next()? } else { rest };
                    list.push(build.join(name));
                    break;
                }
            }
        }
        let env_dirs = |name: &str, list: &mut Vec<PathBuf>| {
            if let Some(value) = std::env::var_os(name) {
                list.extend(std::env::split_paths(&value).map(|p| build.join(p)));
            }
        };
        env_dirs("CPATH", &mut user);
        env_dirs("C_INCLUDE_PATH", &mut system);
        env_dirs("CPLUS_INCLUDE_PATH", &mut system);
        quote.extend(user);
        quote.extend(system);
        quote.extend(after);
        let mut roots = Vec::new();
        for dir in quote {
            let dir = PathBuf::from(ninja::canonicalize(dir.to_str()?));
            if !roots.contains(&dir) {
                roots.push(dir);
            }
        }
        Some(Self {
            build: build.to_owned(),
            source,
            roots,
        })
    }

    // Keep the search bounded even for -I. or -I/usr/include. Only descend
    // into subdirectories explicitly named by a literal optional include.
    fn optional_paths(&self) -> Option<BTreeSet<PathBuf>> {
        let bytes = std::fs::read(&self.source).ok()?;
        let token = b"__has_include";
        let mut paths = BTreeSet::new();
        for pos in memchr::memmem::find_iter(&bytes, token) {
            let tail = &bytes[pos + token.len()..];
            let tail = tail
                .strip_prefix(b"_next")
                .unwrap_or(tail)
                .trim_ascii_start();
            let Some(arg) = tail.strip_prefix(b"(") else {
                continue;
            };
            let arg = arg.trim_ascii_start();
            let close = match arg.first() {
                Some(b'<') => b'>',
                Some(b'"') => b'"',
                _ => continue,
            };
            let Some(end) = memchr::memchr(close, &arg[1..]) else {
                continue;
            };
            let name = std::str::from_utf8(&arg[1..1 + end]).ok()?;
            paths.extend(self.roots.iter().map(|root| root.join(name)));
        }
        Some(paths)
    }

    // An absent optional header (__has_include) has no depfile entry.
    // The build directory itself can be an include root, so listing all
    // files here would also key the compile on its own link outputs.
    pub(super) fn append_optional(&self, payload: &mut String) -> Option<()> {
        for path in self.optional_paths()? {
            let present = match std::fs::metadata(&path) {
                Ok(m) => m.is_file(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                Err(_) => return None,
            };
            payload.push_str(&format!("optional {path:?} {present}\n"));
        }
        Some(())
    }

    fn earlier<'a>(&'a self, path: &'a Path) -> impl Iterator<Item = PathBuf> + 'a {
        self.roots
            .iter()
            .enumerate()
            .skip(1)
            .flat_map(move |(i, root)| {
                path.strip_prefix(root)
                    .ok()
                    .into_iter()
                    .flat_map(move |name| self.roots[..i].iter().map(move |dir| dir.join(name)))
            })
    }

    pub(super) fn clear<'a>(&self, deps: impl IntoIterator<Item = &'a (String, String)>) -> bool {
        deps.into_iter().all(|(name, _)| {
            self.earlier(&self.build.join(name)).all(|candidate| {
                std::fs::metadata(candidate)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            })
        })
    }

    /// Include the parent of the candidate, even if that parent does not
    /// exist yet. Watching only the include root misses nested api/value.h.
    pub(super) fn watch<'a>(
        &self,
        deps: impl Iterator<Item = &'a (String, String)>,
        dirs: &mut HashSet<PathBuf>,
    ) -> Option<()> {
        for file in self.optional_paths()? {
            dirs.insert(file.parent()?.to_owned());
        }
        let mut parents = HashSet::new();
        for (name, _) in deps {
            if let Some(parent) = Path::new(name).parent() {
                if parents.insert(parent) {
                    dirs.extend(self.earlier(&self.build.join(parent)));
                }
            }
        }
        Some(())
    }
}
