/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! As much of the grammar of Rust as the search for attributes needs: comments, strings, brackets.

/// `source` with a space in place of each comment.
pub(super) fn without_comments(source: &[u8]) -> Vec<u8> {
    let mut text = Vec::with_capacity(source.len());
    let mut at = 0;
    while let Some(rest) = source.get(at..).filter(|rest| !rest.is_empty()) {
        let comment = match rest {
            [b'/', b'/', ..] => memchr::memchr(b'\n', rest).unwrap_or(rest.len()),
            [b'/', b'*', ..] => block_comment(rest),
            _ => 0,
        };
        if comment > 0 {
            text.push(b' ');
            at += comment;
            continue;
        }
        let size = string(rest).unwrap_or(1);
        text.extend_from_slice(&rest[..size]);
        at += size;
    }
    text
}

/// The size of a comment, which may have others in it.
fn block_comment(source: &[u8]) -> usize {
    let (mut depth, mut at) = (0, 0);
    while let Some(step) = memchr::memchr2(b'/', b'*', &source[at..]) {
        at += step;
        match source[at..] {
            [b'/', b'*', ..] => depth += 1,
            [b'*', b'/', ..] => depth -= 1,
            _ => {
                at += 1;
                continue;
            }
        }
        at += 2;
        if depth == 0 {
            return at;
        }
    }
    source.len()
}

/// The size of a string or a character at the start of `source`. A lifetime is none.
fn string(source: &[u8]) -> Option<usize> {
    let size = match source {
        [b'"', ..] => escaped(source, b'"'),
        [b'\'', b'\\', ..] => escaped(source, b'\''),
        [b'\'', first, ..] => {
            let width = match first {
                0..=0x7f => 1,
                0x80..=0xdf => 2,
                0xe0..=0xef => 3,
                _ => 4,
            };
            (source.get(width + 1) == Some(&b'\'')).then_some(width + 2)?
        }
        [b'r', ..] => {
            let marks = source[1..].iter().take_while(|byte| **byte == b'#').count();
            let text = source[marks + 1..].strip_prefix(b"\"")?;
            let end = [&b"\""[..], &b"#".repeat(marks)].concat();
            let size = memchr::memmem::find(text, &end).map(|at| marks + 2 + at + end.len());
            size.unwrap_or(source.len())
        }
        _ => return None,
    };
    Some(size)
}

fn escaped(source: &[u8], mark: u8) -> usize {
    let mut at = 1;
    while let Some(step) = memchr::memchr2(b'\\', mark, source.get(at..).unwrap_or_default()) {
        at += step;
        if source[at] == mark {
            return at + 1;
        }
        at += 2;
    }
    source.len()
}

/// What is between the bracket that `text` starts with and the one that closes it. Without the
/// latter it is all the rest.
pub(super) fn group(text: &[u8]) -> Option<&[u8]> {
    let inside = text.trim_ascii_start();
    let inside = inside.strip_prefix(b"(").or(inside.strip_prefix(b"["));
    let inside = inside.or(text.trim_ascii_start().strip_prefix(b"{"))?;
    let (mut depth, mut at) = (1, 0);
    while at < inside.len() {
        match inside[at] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some(&inside[..at]);
        }
        at += string(&inside[at..]).unwrap_or(1);
    }
    Some(inside)
}

/// The contents of the strings in `text`.
pub(super) fn literals(text: &[u8]) -> Vec<String> {
    let (mut at, mut found) = (0, Vec::new());
    while at < text.len() {
        let size = string(&text[at..]).unwrap_or(1).max(1);
        let literal = &text[at..(at + size).min(text.len())];
        let quoted = literal.iter().position(|byte| *byte == b'"');
        if let (Some(start), true) = (quoted, size > 1 && literal[0] != b'\'') {
            let end = literal.iter().rposition(|byte| *byte == b'"').unwrap_or(0);
            let inside = literal.get(start + 1..end).unwrap_or(&literal[start + 1..]);
            found.push(String::from_utf8_lossy(inside).into_owned());
        }
        at += size;
    }
    found
}

/// What follows each `word` that stands by itself in `text`, and the byte before it.
pub(super) fn after<'t>(
    text: &'t [u8],
    word: &'static str,
) -> impl Iterator<Item = (Option<u8>, &'t [u8])> + use<'t> {
    let is_letter = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
    memchr::memmem::find_iter(text, word).filter_map(move |at| {
        let (before, rest) = (&text[..at], &text[at + word.len()..]);
        let is_part = before.last().is_some_and(is_letter) || rest.first().is_some_and(is_letter);
        let before = before.trim_ascii_end().last().copied();
        (!is_part).then(|| (before, rest.trim_ascii_start()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_go_and_strings_stay() {
        for (source, text) in [
            ("a // b\nc", "a  \nc"),
            ("a /* b /* c */ ) */ d", "a   d"),
            ("a /*/ b */ c", "a   c"),
            ("\"http://x\" // y", "\"http://x\"  "),
            (r#""\"/*" /* x */"#, r#""\"/*"  "#),
            ("r#\"\"/*\"# /**/ r#type", "r#\"\"/*\"#   r#type"),
            ("'\"' /* \" */ 'a", "'\"'   'a"),
            ("'\\'' /**/ '\u{444}' /**/", "'\\''   '\u{444}'  "),
            ("a /* b", "a  "),
            ("\"a // b", "\"a // b"),
            ("/", "/"),
        ] {
            let found = without_comments(source.as_bytes());
            assert_eq!(String::from_utf8_lossy(&found), text, "{source}");
        }
    }

    #[test]
    fn a_group_ends_with_its_own_bracket() {
        for (text, inside) in [
            (" (a (b) c) d", Some("a (b) c")),
            ("[\")]\"] d", Some("\")]\"")),
            ("{a", Some("a")),
            ("a (b)", None),
            ("", None),
        ] {
            assert_eq!(group(text.as_bytes()), inside.map(str::as_bytes), "{text}");
        }
        let text = br##"concat!("a", '"', r"b", r#"c"d"#, 'x)"##;
        assert_eq!(literals(text), ["a", "b", "c\"d"]);
    }
}
