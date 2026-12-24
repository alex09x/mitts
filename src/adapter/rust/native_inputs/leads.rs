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
//! them) and what stands in a linker script, often one with the name of a library.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

const THIN: &[u8] = b"!<thin>\n";
const ARCHIVE: &[u8] = b"!<arch>\n";
/// The stub of a library in an Apple SDK. It is text, but not a linker script.
const STUB: &[u8] = b"--- !tapi";
/// Object files and libraries have a zero byte in so many at the start.
const START: u64 = 512;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Leads {
    pub(super) members: Vec<PathBuf>,
    /// What a script asks the linker for, as arguments: `-lfoo`, `libfoo.so.6`, `-L/opt/foo`.
    pub(super) arguments: Vec<String>,
}

/// Of most files only the first bytes are read. A linker takes every file that it does not know
/// for a script, so whatever is text is one here, however long it is.
pub(super) fn of(library: &Path) -> Leads {
    let mut leads = Leads::default();
    let mut start = Vec::new();
    let Ok(mut file) = File::open(library) else {
        return leads;
    };
    let _ = file.by_ref().take(START).read_to_end(&mut start);
    let is_binary = start.starts_with(ARCHIVE) || start.contains(&0);
    if start.starts_with(THIN) {
        let _ = file.read_to_end(&mut start);
        let dir = library.parent().unwrap_or(Path::new("."));
        let members = thin_members(&start[THIN.len()..]).into_iter();
        leads.members = members.map(|member| dir.join(member)).collect();
    } else if !is_binary && !start.starts_with(STUB) {
        let _ = file.read_to_end(&mut start);
        leads.arguments = in_script(&String::from_utf8_lossy(&start));
    }
    leads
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

/// What the commands of a linker script name that lead to other files, as `GROUP(...)` does in
/// `/usr/lib/libc.so`.
fn in_script(script: &str) -> Vec<String> {
    let words = words(script);
    let mut words = words.iter().map(String::as_str);
    let mut arguments = Vec::new();
    while let Some(word) = words.next() {
        match word {
            "INCLUDE" => arguments.extend(words.next().map(str::to_string)),
            "INPUT" | "GROUP" | "STARTUP" | "SEARCH_DIR" => {
                let mut depth = 0;
                for inside in words.by_ref() {
                    match inside {
                        "(" => depth += 1,
                        ")" => depth -= 1,
                        "AS_NEEDED" => {}
                        dir if word == "SEARCH_DIR" => arguments.push(format!("-L{dir}")),
                        file => arguments.push(file.to_string()),
                    }
                    if depth <= 0 {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    arguments
}

/// The words of a script, with each bracket as one of them.
fn words(script: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut rest = script;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || ",;".contains(c));
        let Some(first) = rest.chars().next() else {
            return words;
        };
        let size = if rest.starts_with("/*") {
            rest = rest.split_once("*/").map_or("", |(_, rest)| rest);
            continue;
        } else if first == '"' {
            let text = &rest[1..];
            let end = text.find('"').unwrap_or(text.len());
            words.push(text[..end].to_string());
            rest = text.get(end + 1..).unwrap_or("");
            continue;
        } else if "()".contains(first) {
            1
        } else {
            let is_end = |c: char| c.is_whitespace() || "(),;\"".contains(c);
            rest.find(is_end).unwrap_or(rest.len())
        };
        words.push(rest[..size].to_string());
        rest = &rest[size..];
    }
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
        assert_eq!(of(&library).members, all);
        for other in [
            "!<arch>\nINPUT(a.a)",
            "",
            "\x7fELF\x02\0INPUT(a.a)",
            "!<thin>\nshort",
            "--- !tapi-tbd\nINPUT(a.a)",
        ] {
            std::fs::write(&library, other).unwrap();
            assert_eq!(of(&library), Leads::default(), "{other:?}");
        }
    }

    #[test]
    fn a_linker_script_names_the_real_libraries() {
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("libfoo.so");
        let long = format!(
            "/* {} */\nINPUT(-llast)",
            "a line of a licence\n".repeat(5000)
        );
        for (script, arguments) in [
            (long.as_str(), &["-llast"][..]),
            ("/* скрипт */ INPUT(a.a)", &["a.a"]),
            (
                "/* GNU ld script (c) */ OUTPUT_FORMAT(elf64-x86-64)\n\
                 GROUP ( /lib/libfoo.so.6 AS_NEEDED ( -lbar, \"/my libs/x.a\" ) y.a ) z.a",
                &["/lib/libfoo.so.6", "-lbar", "/my libs/x.a", "y.a"],
            ),
            ("INPUT(-lfoo_real)", &["-lfoo_real"]),
            (
                "SEARCH_DIR(/opt/foo); INCLUDE memory.x\nSECTIONS { .text : { *(.text) } }",
                &["-L/opt/foo", "memory.x"],
            ),
            ("GROUP", &[]),
            ("install-name: libbar.a", &[]),
        ] {
            std::fs::write(&library, script).unwrap();
            assert_eq!(of(&library).arguments, arguments, "{script}");
        }
    }
}
