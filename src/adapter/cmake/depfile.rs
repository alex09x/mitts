/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Make-style dependency files as GCC and Clang write them with `-MD`: every prerequisite
//! of every target, in order and without duplicates.

use anyhow::{bail, Result};

pub fn prerequisites(text: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut chars = text.chars().peekable();
    let mut seen_colon = false;
    let mut line_start = 0;
    let flush = |word: &mut String, words: &mut Vec<(String, bool)>, colon: bool| {
        if !word.is_empty() {
            words.push((std::mem::take(word), colon));
        }
    };
    let mut tagged: Vec<(String, bool)> = Vec::new();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.peek() {
                Some('\n') => {
                    chars.next();
                    flush(&mut word, &mut tagged, seen_colon);
                }
                Some('\r') => {
                    chars.next();
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    flush(&mut word, &mut tagged, seen_colon);
                }
                // `\ ` and `\#` are escapes; `\\` is one literal backslash.
                Some(&n @ (' ' | '#' | '\\')) => {
                    word.push(n);
                    chars.next();
                }
                _ => word.push('\\'),
            },
            '$' if chars.peek() == Some(&'$') => {
                chars.next();
                word.push('$');
            }
            ' ' | '\t' => flush(&mut word, &mut tagged, seen_colon),
            '\n' | '\r' => {
                flush(&mut word, &mut tagged, seen_colon);
                if !seen_colon && tagged.len() != line_start {
                    bail!("depfile has no `target:` separator");
                }
                line_start = tagged.len();
                seen_colon = false;
            }
            ':' if matches!(chars.peek(), None | Some(' ' | '\t' | '\n' | '\r')) => {
                flush(&mut word, &mut tagged, seen_colon);
                seen_colon = true;
            }
            other => word.push(other),
        }
    }
    flush(&mut word, &mut tagged, seen_colon);
    if !seen_colon && tagged.len() != line_start {
        bail!("depfile has no `target:` separator");
    }
    let mut unique = std::collections::HashSet::new();
    for (w, after_colon) in &tagged {
        if *after_colon && unique.insert(w.as_str()) {
            words.push(w.clone());
        }
    }
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::prerequisites;

    #[test]
    fn gcc_depfile_with_continuations_and_escapes() {
        let text =
            "obj/a.o: ../src/a.c /usr/include/stdio.h \\\n ../src/my\\ header.h \\\n  gen/x$$.h\n";
        assert_eq!(
            prerequisites(text).unwrap(),
            [
                "../src/a.c",
                "/usr/include/stdio.h",
                "../src/my header.h",
                "gen/x$.h"
            ]
        );
    }

    #[test]
    fn phony_targets_of_mp_do_not_duplicate() {
        let text = "a.o: a.c b.h\nb.h:\n";
        assert_eq!(prerequisites(text).unwrap(), ["a.c", "b.h"]);
    }

    #[test]
    fn tablegen_target_with_no_includes_is_a_valid_rule() {
        assert!(prerequisites("tools/clang/Attributes.inc:\n")
            .unwrap()
            .is_empty());
        assert!(prerequisites("missing-colon\nok:\n").is_err());
    }

    #[test]
    fn text_without_a_target_is_an_error() {
        assert!(prerequisites("a.c b.h\n").is_err());
        assert!(prerequisites("").unwrap().is_empty());
    }
}
