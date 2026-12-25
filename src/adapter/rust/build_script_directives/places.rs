/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The places outside of `OUT_DIR` that a record of a build script depends on.
//!
//! What a script prints is used again without running it. It can name a directory the script has
//! filled itself, as `ort-sys` does with the library it downloads: a cache restored on a new
//! machine does not bring that along (issue 430). And it can name the directory of its own
//! package, which is in Cargo's registry on one machine and in Mitts' store on another
//! (issue 433).

use super::BuildScriptDirectives;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Written down after the script has run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Places {
    /// Where the package was: as the script was told, and without links if that differs.
    package: Vec<PathBuf>,
    /// A file in `OUT_DIR` names the package's directory, so the record is good only there.
    #[serde(default)]
    is_bound: bool,
    /// What the script named outside of `OUT_DIR` and was there after the run.
    #[serde(default)]
    found: Vec<PathBuf>,
}

impl Places {
    /// For a script that has just run in `package` and said `directives`. What is in `staging`
    /// goes after the build: some scripts look for the target directory above `OUT_DIR`.
    pub(crate) fn after_run(
        directives: &BuildScriptDirectives,
        package: &Path,
        staging: &Path,
    ) -> Self {
        let given = std::path::absolute(package).unwrap_or_else(|_| package.to_path_buf());
        let real = fs::canonicalize(&given).ok().filter(|real| *real != given);
        let package: Vec<PathBuf> = [Some(given), real].into_iter().flatten().collect();
        let out_dir = directives.out_dir.as_deref();
        Self {
            is_bound: out_dir.is_some_and(|out| names_any(out, &spellings(&package), false)),
            found: named_outside(directives)
                .filter(|path| !path.starts_with(staging) && path.exists())
                .collect(),
            package,
        }
    }

    pub(super) fn package(&self) -> Option<&Path> {
        self.package.first().map(PathBuf::as_path)
    }

    /// For the name of the record: another run with the same inputs may find other places.
    pub(super) fn text(&self) -> String {
        format!("{:?}{}{:?}", self.package, self.is_bound, self.found)
    }
}

impl BuildScriptDirectives {
    /// Makes this record one of the package in `package`. `false` when it is of no use there:
    /// the script has to run.
    pub(crate) fn settle_in(&mut self, package: &Path) -> bool {
        let Some(places) = self.places.clone() else {
            return false;
        };
        let package = std::path::absolute(package).unwrap_or_else(|_| package.to_path_buf());
        if places.package() == Some(&package) {
            return places.found.iter().all(|path| path.exists());
        }
        if places.is_bound {
            return false;
        }
        let to = package.to_string_lossy().into_owned();
        for from in spellings(&places.package) {
            self.for_each_text(|text| {
                if let Some(moved) = replace_dir(text, &from, &to) {
                    *text = moved;
                }
            });
        }
        let was = std::mem::take(&mut self.rerun_if_changed_hashes);
        self.rerun_if_changed_hashes = renamed(was, &places.package, &to);
        let was = std::mem::take(&mut self.script_inputs);
        self.script_inputs = renamed(was, &places.package, &to);
        let moved = |path: &PathBuf| -> PathBuf {
            let inside = |from: &PathBuf| Some(package.join(path.strip_prefix(from).ok()?));
            let inside = places.package.iter().find_map(inside);
            inside.unwrap_or_else(|| path.clone())
        };
        let found: Vec<PathBuf> = places.found.iter().map(moved).collect();
        let is_there = found.iter().all(|path| path.exists());
        self.places = Some(Places {
            package: vec![package.clone()],
            is_bound: false,
            found,
        });
        is_there
    }

    /// Everything the script said that can name a file, but for the names of records.
    fn for_each_text(&mut self, mut change: impl FnMut(&mut String)) {
        let lists = [
            &mut self.flags,
            &mut self.link_searches,
            &mut self.link_args,
            &mut self.rerun_if_changed,
            &mut self.warnings,
        ];
        lists.into_iter().flatten().for_each(&mut change);
        let scoped = self.scoped_link_args.iter_mut().map(|(_, arg)| arg);
        scoped.for_each(&mut change);
        self.envs.values_mut().for_each(&mut change);
        self.metadata.values_mut().for_each(&mut change);
    }
}

fn renamed(
    files: std::collections::HashMap<String, String>,
    from: &[PathBuf],
    to: &str,
) -> std::collections::HashMap<String, String> {
    let from = spellings(from);
    let rename = |(file, digest): (String, String)| {
        let moved = from.iter().find_map(|from| replace_dir(&file, from, to));
        (moved.unwrap_or(file), digest)
    };
    files.into_iter().map(rename).collect()
}

/// How a script may write these directories.
fn spellings(dirs: &[PathBuf]) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for dir in dirs {
        let text = dir.to_string_lossy();
        all.extend(crate::adapter::rust::build_script_cas::path_spellings(
            &text,
        ));
    }
    all
}

/// `text` with the directory `from` in it changed to `to`, `None` if it does not name it. What
/// only begins with the same letters (`foo-0.1.1` and `foo-0.1.10`) is another directory.
fn replace_dir(text: &str, from: &str, to: &str) -> Option<String> {
    let (mut done, mut rest, mut is_changed) = (String::new(), text, false);
    while let Some(at) = rest.find(from).filter(|_| !from.is_empty()) {
        let (before, after) = (&rest[..at], &rest[at + from.len()..]);
        let goes_on = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '+');
        let is_whole = !after.starts_with(goes_on);
        // `-L/dir`, `KEY=/dir` and `/a:/dir`, but not `/other/dir`.
        let word = before.rsplit([' ', '\t', ',', '=', ':', ';', '"', '\'']);
        let word = word.into_iter().next().unwrap_or_default();
        let is_first = word.starts_with(['-', '@']) || word.chars().all(|c| c == '/');
        done += before;
        done += match is_whole && is_first {
            true => to,
            false => from,
        };
        is_changed |= is_whole && is_first;
        rest = after;
    }
    is_changed.then(|| done + rest)
}

/// The files and directories outside of `OUT_DIR` that the script named by their whole path.
fn named_outside(directives: &BuildScriptDirectives) -> impl Iterator<Item = PathBuf> {
    let mut named: BTreeSet<PathBuf> = BTreeSet::new();
    let names = directives.link_libs.iter().filter_map(|lib| {
        let name = lib.rsplit('=').next()?.split(':').next()?;
        (!name.is_empty()).then_some(name)
    });
    let names: Vec<&str> = names.collect();
    for search in &directives.link_searches {
        let kinds = ["native", "dependency", "crate", "framework", "all"];
        let dir = search
            .split_once('=')
            .filter(|(kind, _)| kinds.contains(kind));
        let dir = Path::new(dir.map_or(search.as_str(), |(_, dir)| dir));
        named.insert(dir.to_path_buf());
        // The directory may still be there without the library.
        for name in &names {
            named.extend(library_files(name).map(|file| dir.join(file)));
        }
    }
    let scoped = directives.scoped_link_args.iter().map(|(_, arg)| arg);
    let args = directives.link_args.iter().chain(scoped);
    for arg in args.chain(&directives.flags) {
        for word in arg.split([' ', ',', '=']) {
            let flags = ["-L", "-F", "-T", "-B", "@"];
            let path = flags.iter().find_map(|flag| word.strip_prefix(flag));
            // `/LIBPATH:C:\dir`
            let msvc = word
                .strip_prefix('/')
                .and_then(|word| Some(word.split_once(':')?.1))
                .filter(|_| cfg!(windows));
            named.insert(path.or(msvc).unwrap_or(word).into());
        }
    }
    for value in directives.envs.values().chain(directives.metadata.values()) {
        named.extend(std::env::split_paths(value));
    }
    let out_dir = directives.out_dir.clone();
    named.into_iter().filter(move |path| {
        path.is_absolute() && !out_dir.as_ref().is_some_and(|out| path.starts_with(out))
    })
}

fn library_files(name: &str) -> impl Iterator<Item = String> + '_ {
    let affixes = [
        ("lib", ".a"),
        ("lib", ".so"),
        ("lib", ".dylib"),
        ("lib", ".tbd"),
        ("lib", ".dll.a"),
        ("", ".lib"),
    ];
    affixes
        .into_iter()
        .map(move |(before, after)| format!("{before}{name}{after}"))
}

/// Whether a file below `dir` that can matter to a later compile names one of `places`. Objects
/// and libraries have the paths of their sources in the debug info, which nobody opens. A CMake
/// build tree is full of paths too: there only sources count.
fn names_any(dir: &Path, places: &[String], is_cmake: bool) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let is_cmake = is_cmake || dir.join("CMakeCache.txt").is_file();
    let matters = |path: &Path| {
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let sources = [
            "rs", "h", "hh", "hpp", "hxx", "inc", "c", "cc", "cpp", "cxx",
        ];
        let made = ["o", "obj", "a", "lib", "rlib", "d", "pdb"];
        match is_cmake {
            true => sources.contains(&extension),
            false => !made.contains(&extension),
        }
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_symlink() => fs::read_link(&path).is_ok_and(|target| {
                let target = target.to_string_lossy();
                places.iter().any(|place| target.contains(place.as_str()))
            }),
            Ok(kind) if kind.is_dir() => names_any(&path, places, is_cmake),
            Ok(kind) if kind.is_file() && matters(&path) => {
                // What cannot be read may name it.
                fs::read(&path).map_or(true, |bytes| {
                    let has = |place: &String| memchr::memmem::find(&bytes, place.as_bytes());
                    places.iter().any(|place| has(place).is_some())
                })
            }
            _ => false,
        }
    })
}

#[cfg(test)]
#[path = "places_tests.rs"]
mod tests;
