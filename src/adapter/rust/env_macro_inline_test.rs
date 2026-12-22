/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Whether every `CARGO_MANIFEST_DIR` in a file sits inside an inline
//! `#[cfg(test)] mod name { ... }` block (issue 297: Mailcraft's `theme.rs` reads it only
//! in its `mod tests { }`). The scan skips comments, strings, raw strings and char
//! literals to match braces; anything it cannot balance answers "no", keeping the lock.

const NEEDLE: &str = "CARGO_MANIFEST_DIR";
/// The manifest's own path, which names no file of the package to include.
const PATH_NEEDLE: &str = "CARGO_MANIFEST_PATH";

/// True when the file at `path` mentions `CARGO_MANIFEST_DIR` and no mention reaches a
/// unit compiled with (`cfg_test`) or without `--test`: each one either names a file of
/// the package for `include_bytes!`/`include_str!` (only its bytes enter the artifact, and
/// the package's files are hashed into the key), or, without `--test`, sits in an inline
/// `#[cfg(test)]` module.
pub fn file_mentions_excused(path: &std::path::Path, cfg_test: bool) -> bool {
    std::fs::read_to_string(path).is_ok_and(|text| mentions_excused(&text, cfg_test))
}

fn mentions_excused(text: &str, cfg_test: bool) -> bool {
    let blocks = if cfg_test {
        Vec::new()
    } else {
        cfg_test_blocks(text).unwrap_or_default()
    };
    let mut any = false;
    for needle in [NEEDLE, PATH_NEEDLE] {
        for (at, _) in text.match_indices(needle) {
            any = true;
            let in_test = blocks.iter().any(|&(open, close)| open < at && at < close);
            if !in_test && (needle == PATH_NEEDLE || !includes_a_package_file(text, at)) {
                return false;
            }
        }
    }
    any
}

/// The mention at `at` is `include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/rel"))` (or
/// `include_str!`) with a relative path that stays inside the package.
fn includes_a_package_file(text: &str, at: usize) -> bool {
    let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let before: Vec<char> = text[..at]
        .chars()
        .rev()
        .filter(|c| !c.is_whitespace())
        .take(32)
        .collect();
    let before: String = before.into_iter().rev().collect();
    if ![
        "include_bytes!(concat!(env!(\"",
        "include_str!(concat!(env!(\"",
    ]
    .iter()
    .any(|p| before.ends_with(p))
    {
        return false;
    }
    let Some(tail) = text.get(at + NEEDLE.len()..) else {
        return false;
    };
    let Some(rest) = compact(tail.get(..tail.len().min(512)).unwrap_or(tail))
        .strip_prefix("\"),\"/")
        .map(str::to_string)
    else {
        return false;
    };
    let Some(end) = rest.find('"') else {
        return false;
    };
    let rel = &rest[..end];
    !rel.is_empty()
        && !rel.contains('\\')
        && rel.split('/').all(|c| !c.is_empty() && c != "..")
        && rest[end..].starts_with("\"))")
}

/// Whether the attributes (whitespace removed, as `#[a]#[b]`) include `cfg(test)` or a
/// `cfg(all(..))` with `test` among its top-level arguments.
pub fn attrs_cfg_test(attrs: &str) -> bool {
    attrs.split("#[").skip(1).any(|attr| {
        // Text after `]` (`pub(crate)` on the same line) is not part of the attribute.
        let attr = attr.split(']').next().unwrap_or_default();
        if attr == "cfg(test)" {
            return true;
        }
        let Some(args) = attr
            .strip_prefix("cfg(all(")
            .and_then(|a| a.strip_suffix("))"))
        else {
            return false;
        };
        let mut depth = 0i32;
        let mut start = 0;
        let mut parts = Vec::new();
        for (i, c) in args.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    parts.push(&args[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        parts.push(&args[start..]);
        depth == 0 && parts.contains(&"test")
    })
}

/// Byte ranges `{ .. }` of inline modules carrying `#[cfg(test)]`; `None` when the braces
/// do not balance.
fn cfg_test_blocks(text: &str) -> Option<Vec<(usize, usize)>> {
    let b = text.as_bytes();
    let mut blocks = Vec::new();
    let mut stack: Vec<(usize, bool)> = Vec::new();
    // Start of the item after a `#[cfg(test)]` attribute, until `;` or `{` ends it.
    let mut pending: Option<usize> = None;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                i = text[i..].find('\n').map_or(b.len(), |n| i + n);
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let mut depth = 0usize;
                while i < b.len() {
                    if b[i..].starts_with(b"/*") {
                        depth += 1;
                        i += 2;
                    } else if b[i..].starts_with(b"*/") {
                        depth -= 1;
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            b'r' if is_raw_string(b, i) => {
                let hashes = b[i + 1..].iter().take_while(|&&c| c == b'#').count();
                let close = format!("\"{}", "#".repeat(hashes));
                let body = i + 2 + hashes;
                i = body + text[body..].find(&close)? + close.len();
                continue;
            }
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'\'' => {
                // A char literal ('x', '\n', '{'); a lifetime has no closing quote.
                if b.get(i + 1) == Some(&b'\\') {
                    i += 3 + text.get(i + 3..)?.find('\'')?;
                } else if let Some(c) = text[i + 1..].chars().next() {
                    if text[i + 1 + c.len_utf8()..].starts_with('\'') {
                        i += 1 + c.len_utf8();
                    }
                }
            }
            b'#' if b.get(i + 1) == Some(&b'[') => {
                let end = i + text[i..].find(']')?;
                let attr: String = text[i..=end].split_whitespace().collect();
                if attrs_cfg_test(&attr) {
                    pending = Some(end + 1);
                }
                i = end;
            }
            b';' => pending = None,
            b'{' => {
                let is_test = pending
                    .take()
                    .is_some_and(|from| is_inline_mod(&text[from..i]));
                stack.push((i, is_test));
            }
            b'}' => {
                let (open, is_test) = stack.pop()?;
                if is_test {
                    blocks.push((open, i));
                }
            }
            _ => {}
        }
        i += 1;
    }
    stack.is_empty().then_some(blocks)
}

fn is_raw_string(b: &[u8], i: usize) -> bool {
    let ident = |j: usize| b[j].is_ascii_alphanumeric() || b[j] == b'_';
    // `br"..."` is a raw byte string; any other identifier character before `r` is a name.
    let prev_ident = i > 0 && ident(i - 1) && !(b[i - 1] == b'b' && (i < 2 || !ident(i - 2)));
    let after = &b[i + 1..];
    let hashes = after.iter().take_while(|&&c| c == b'#').count();
    !prev_ident && after.get(hashes) == Some(&b'"')
}

/// `between` is the text from the attribute to `{`: more attributes, comments,
/// visibility, then `mod name`.
fn is_inline_mod(between: &str) -> bool {
    let mut rest = between.trim();
    loop {
        if rest.starts_with("#[") {
            let Some(end) = rest.find(']') else {
                return false;
            };
            rest = rest[end + 1..].trim_start();
        } else if rest.starts_with("//") {
            rest = rest.find('\n').map_or("", |n| &rest[n..]).trim_start();
        } else {
            break;
        }
    }
    if let Some(after) = rest.strip_prefix("pub") {
        rest = after.trim_start();
        if rest.starts_with('(') {
            let Some(end) = rest.find(')') else {
                return false;
            };
            rest = rest[end + 1..].trim_start();
        }
    }
    let Some(after) = rest.strip_prefix("mod") else {
        return false;
    };
    let name = after.trim();
    after.starts_with(char::is_whitespace)
        && !name.is_empty()
        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    const READ: &str = "env!(\"CARGO_MANIFEST_DIR\")";

    #[test]
    fn a_read_of_the_manifest_path_is_no_better_than_one_of_its_directory() {
        let read = "env!(\"CARGO_MANIFEST_PATH\")";
        let test_only = format!("#[cfg(test)]\nmod t {{ const P: &str = {read}; }}\n");
        assert!(mentions_excused(&test_only, false));
        assert!(!mentions_excused(&test_only, true));
        let include =
            "const T: &str = include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/a.txt\"));\n";
        assert!(mentions_excused(include, false));
        assert!(!mentions_excused(
            &format!("{include}const P: &str = {read};\n"),
            false
        ));
    }

    /// Every mention sits in an inline `#[cfg(test)]` module (a unit without `--test`).
    fn reads_only_in_inline_test_modules(text: &str) -> bool {
        mentions_excused(text, false)
    }

    #[test]
    fn reads_inside_inline_test_modules_only() {
        let text = format!(
            "fn a() {{ let s = \"}}\"; let c = '{{'; }}\n\
             #[cfg(test)]\n/// Tests.\npub(crate) mod tests {{\n  fn t<'a>() {{ let _ = {READ}; }}\n\
             mod inner {{ const X: &str = {READ}; }}\n}}\n"
        );
        assert!(reads_only_in_inline_test_modules(&text));
    }

    #[test]
    fn a_read_outside_or_an_unclear_layout_keeps_the_lock() {
        for text in [
            format!("const R: &str = {READ};\n#[cfg(test)]\nmod tests {{ }}\n"),
            format!(
                "#[cfg(any(test, feature = \"x\"))]\nmod tests {{ const R: &str = {READ}; }}\n"
            ),
            format!("#[cfg(test)]\nfn helper() {{ let _ = {READ}; }}\n"),
            format!("#[cfg(test)]\nmod tests;\nfn f() {{ let _ = {READ}; }}\n"),
            format!("#[cfg(test)]\nmod tests {{ const R: &str = {READ};\n"),
            // A mention in a comment outside the block still counts.
            format!("// {READ}\n#[cfg(test)]\nmod tests {{ const R: &str = {READ}; }}\n"),
            "fn f() {}\n".to_string(),
        ] {
            assert!(!reads_only_in_inline_test_modules(&text), "{text}");
        }
    }

    #[test]
    fn including_a_package_file_is_not_a_path_read() {
        let font = "static F: &[u8] = include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \
                    \"/fonts/a b.ttf\"));\n";
        assert!(mentions_excused(font, true));
        let text = "const T: &str = include_str!(concat!(\n    env!(\"CARGO_MANIFEST_DIR\"),\n    \
                    \"/inputs/x.toml\"\n));\n";
        assert!(mentions_excused(text, true));
        for text in [
            // The path itself enters the artifact.
            "pub const P: &str = concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/inputs/p.toml\");\n",
            // A file outside the package is not hashed into its key.
            "static F: &[u8] = include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \
             \"/../look/f.ttf\"));\n",
            "static F: &[u8] = include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \
             \"/f.ttf\", \"x\"));\n",
        ] {
            assert!(!mentions_excused(text, true), "{text}");
        }
        // An inline test module excuses a read only for a unit compiled without --test.
        let test_read = "#[cfg(all(test, unix))]\nmod tests { const R: &str = env!(\"CARGO_MANIFEST_DIR\"); }\n";
        assert!(mentions_excused(test_read, false));
        assert!(!mentions_excused(test_read, true));
    }

    #[test]
    fn raw_strings_and_block_comments_do_not_unbalance_braces() {
        let text = format!(
            "/* {{ /* nested }} */ */\nconst S: &str = r#\"}}\"#;\n\
             #[cfg(test)]\nmod tests {{ const R: &str = {READ}; }}\n"
        );
        assert!(reads_only_in_inline_test_modules(&text));
    }
}
