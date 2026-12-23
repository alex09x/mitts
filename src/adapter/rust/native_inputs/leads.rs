/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Files that a library only leads to: the members of a thin archive (`ar crT`, as Meson makes
//! them) and what stands in a linker script with the name of a library.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

const THIN: &[u8] = b"!<thin>\n";
/// A linker script is a few lines long.
const SCRIPT_SIZE: usize = 64 * 1024;

pub(super) fn of(library: &Path) -> Vec<PathBuf> {
    let mut start = Vec::new();
    let Ok(mut file) = File::open(library) else {
        return Vec::new();
    };
    let limit = SCRIPT_SIZE as u64 + 1;
    let _ = file.by_ref().take(limit).read_to_end(&mut start);
    let dir = library.parent().unwrap_or(Path::new("."));
    if start.starts_with(THIN) {
        let _ = file.read_to_end(&mut start);
        let members = thin_members(&start[THIN.len()..]);
        return members.into_iter().map(|member| dir.join(member)).collect();
    }
    match std::str::from_utf8(&start) {
        Ok(script) if start.len() <= SCRIPT_SIZE => in_script(script, dir),
        _ => Vec::new(),
    }
}

/// The paths of the members. Only the tables at the start have contents in the archive itself.
fn thin_members(mut rest: &[u8]) -> Vec<String> {
    let (mut names, mut members) = (&[][..], Vec::new());
    while let Some((header, after)) = rest.split_at_checked(60) {
        rest = after;
        let text = |from, to| {
            std::str::from_utf8(&header[from..to])
                .unwrap_or("")
                .trim_end()
        };
        let name = text(0, 16);
        if matches!(name, "/" | "//" | "/SYM64/") {
            let size: usize = text(48, 58).parse().unwrap_or(rest.len());
            let table = &rest[..size.min(rest.len())];
            if name == "//" {
                names = table;
            }
            rest = rest.get(size + size % 2..).unwrap_or_default();
            continue;
        }
        let digits = |text: &str| text.split(':').next().and_then(|n| n.parse::<usize>().ok());
        let long = name.strip_prefix('/').and_then(digits);
        let long = long.and_then(|at| names.get(at..)).map(|name| {
            let end = name.iter().position(|byte| *byte == b'\n');
            String::from_utf8_lossy(&name[..end.unwrap_or(name.len())]).into_owned()
        });
        let name = long.unwrap_or(name.to_string());
        members.push(name.strip_suffix('/').unwrap_or(&name).to_string());
    }
    members
}

/// `INPUT(...)` or `GROUP(...)` in a text file like `/usr/lib/libc.so`.
fn in_script(script: &str, dir: &Path) -> Vec<PathBuf> {
    if !["INPUT", "GROUP"].iter().any(|word| script.contains(word)) {
        return Vec::new();
    }
    let words = script.split(|c: char| c.is_whitespace() || "(),\"".contains(c));
    let files = words.filter(|word| !word.is_empty()).flat_map(|word| {
        let names = match word.strip_prefix("-l") {
            Some(name) => vec![format!("lib{name}.so"), format!("lib{name}.a")],
            None => vec![word.to_string()],
        };
        names.into_iter().map(|name| dir.join(name))
    });
    files.filter(|path| path.is_file()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(name: &str, size: usize) -> String {
        format!("{name:<16}{:<12}{:<6}{:<6}{:<8}{size:<10}`\n", 0, 0, 0, 644)
    }

    #[test]
    fn the_members_of_a_thin_archive_are_elsewhere() {
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("libfoo.a");
        let names = "a.o/\nsub/a longer name.o/\n";
        let mut archive = String::from("!<thin>\n");
        // A table of an odd size is followed by a byte that is not part of it.
        archive += &(member("/", 3) + "abc\n" + &member("//", names.len()) + names);
        archive += if names.len() % 2 == 1 { "\n" } else { "" };
        archive += &(member("/0", 9000) + &member("/5", 7) + &member("b.o/", 1));
        std::fs::write(&library, archive).unwrap();
        let all = ["a.o", "sub/a longer name.o", "b.o"].map(|name| temp.path().join(name));
        assert_eq!(of(&library), all);
        for other in ["!<arch>\n", "", "\x7fELF", "!<thin>\nshort"] {
            std::fs::write(&library, other).unwrap();
            assert!(of(&library).is_empty(), "{other:?}");
        }
    }

    #[test]
    fn a_linker_script_names_the_real_libraries() {
        let temp = tempfile::tempdir().unwrap();
        let path = |name: &str| temp.path().join(name);
        for file in ["libfoo.so.6", "libbar.a", "other.a"] {
            std::fs::write(path(file), "").unwrap();
        }
        let other = path("other.a").display().to_string();
        let script = format!("/* GNU ld script */\nGROUP ( libfoo.so.6 -lbar {other} gone.a )\n");
        std::fs::write(path("libfoo.so"), script).unwrap();
        let all = ["libfoo.so.6", "libbar.a", "other.a"].map(path);
        assert_eq!(of(&path("libfoo.so")), all);
        std::fs::write(path("libfoo.so"), "install-name: libbar.a\n").unwrap();
        assert!(of(&path("libfoo.so")).is_empty());
    }
}
