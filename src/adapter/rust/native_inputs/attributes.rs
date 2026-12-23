/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `#[link(name = "foo", kind = "static")]` in the sources of a crate.
//!
//! The text is searched, not parsed. A comment that has such an attribute in it, or one behind a
//! `cfg` that does not hold, asks for a library too many, and that only means to look for one more
//! file. An attribute that could not be read asks for a library without a name, and so does a
//! source that lies somewhere else. An attribute that a macro of another crate writes is not seen.

use super::Library;
use crate::adapter::rust::unit_inputs::clean_path;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// The libraries that the sources of a crate name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Attributes {
    pub(crate) libraries: BTreeSet<Library>,
    pub(crate) has_unknown: bool,
}

impl Attributes {
    /// The attributes in all `.rs` files in `dir`, without those of packages below it.
    pub(crate) fn in_dir(dir: &Path) -> Self {
        let mut all = Self::default();
        let mut dirs: Vec<_> = dir.canonicalize().into_iter().collect();
        // A link may lead back to where it is.
        let mut seen: HashSet<PathBuf> = dirs.iter().cloned().collect();
        let mut sources = Vec::new();
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let (mut path, name) = (entry.path(), entry.file_name());
                if path.is_dir() {
                    let is_other = name == "target" || name == ".git" || name == ".mitts";
                    if entry.file_type().is_ok_and(|kind| kind.is_symlink()) {
                        path = path.canonicalize().unwrap_or(path);
                    }
                    if !is_other && !path.join("Cargo.toml").is_file() && seen.insert(path.clone())
                    {
                        dirs.push(path);
                    }
                } else if path.extension().is_some_and(|end| end == "rs") {
                    sources.push(path);
                }
            }
        }
        let mut seen = HashSet::new();
        while let Some(path) = sources.pop() {
            if !seen.insert(path.clone()) {
                continue;
            }
            let source = std::fs::read(&path).unwrap_or_default();
            all.read(&source);
            for other in others(&source) {
                match other {
                    Other::Scanned => {}
                    Other::At(file) => {
                        let file = path.with_file_name(file);
                        let is_there = file.is_file();
                        // In a module within a file the path starts deeper.
                        all.has_unknown |= !is_there;
                        sources.extend(is_there.then(|| clean_path(&file)));
                    }
                    Other::Unknown => all.has_unknown = true,
                }
            }
        }
        all
    }

    pub(crate) fn add(&mut self, other: &Self) {
        self.libraries.extend(other.libraries.iter().cloned());
        self.has_unknown |= other.has_unknown;
    }

    fn read(&mut self, source: &[u8]) {
        for at in memchr::memmem::find_iter(source, b"link") {
            let is_word = |byte: Option<&u8>| {
                byte.is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
            };
            if is_word(at.checked_sub(1).and_then(|before| source.get(before))) {
                continue;
            }
            let rest = after_trivia(&source[at + 4..]);
            let Some(rest) = rest.strip_prefix(b"(") else {
                continue;
            };
            // To the end of the attribute, or of a call of a function `link`.
            let end = memchr::memchr(b')', rest).unwrap_or(rest.len());
            let inside = String::from_utf8_lossy(&rest[..end]);
            let is_no_file = matches!(value(&inside, "kind"), Value::Text(kind)
                if kind == "raw-dylib" || kind == "framework");
            match value(&inside, "name") {
                Value::None => {}
                _ if is_no_file => {}
                Value::Unknown => self.has_unknown = true,
                Value::Text(name) => {
                    let kind = match value(&inside, "kind") {
                        Value::Text(kind) => kind,
                        Value::None => "dylib".to_string(),
                        // Static, to be on the safe side.
                        Value::Unknown => "static".to_string(),
                    };
                    let is_verbatim = inside.contains("+verbatim");
                    let modifiers = if is_verbatim { ":+verbatim" } else { "" };
                    let spec = format!("{kind}{modifiers}={name}");
                    self.libraries.extend(Library::parse(&spec));
                }
            }
        }
    }
}

/// Without spaces and comments at the start.
fn after_trivia(mut source: &[u8]) -> &[u8] {
    loop {
        source = source.trim_ascii_start();
        let end = match source {
            [b'/', b'/', ..] => memchr::memchr(b'\n', source),
            [b'/', b'*', ..] => memchr::memmem::find(source, b"*/").map(|at| at + 1),
            _ => return source,
        };
        source = end.map_or(&[][..], |end| &source[end + 1..]);
    }
}

/// A source that is read by the name another one gives it.
#[derive(Debug, PartialEq, Eq)]
enum Other {
    /// It lies where all sources are read.
    Scanned,
    /// Relative to the source that names it.
    At(String),
    Unknown,
}

/// What `include!` and `#[path]` in `source` name.
fn others(source: &[u8]) -> Vec<Other> {
    let mut others = Vec::new();
    for at in memchr::memmem::find_iter(source, b"include!") {
        let names = literals(&source[at + 8..]);
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        others.push(match names[..] {
            [file] => Other::At(file.to_string()),
            // `concat!(env!("OUT_DIR"), "/bindings.rs")`: what the script wrote is read, too.
            ["OUT_DIR" | "CARGO_MANIFEST_DIR", .., end]
                if end.ends_with(".rs") && !names.iter().any(|name| name.contains("..")) =>
            {
                Other::Scanned
            }
            _ => Other::Unknown,
        });
    }
    for at in memchr::memmem::find_iter(source, b"path") {
        // `#[path = "..."]` or `#[cfg_attr(unix, path = "...")]`, and nobody else's attribute.
        let before = source[..at].trim_ascii_end().last();
        let Some(rest) = after_trivia(&source[at + 4..]).strip_prefix(b"=") else {
            continue;
        };
        let rest = after_trivia(rest);
        if !matches!(before, Some(b'[' | b',')) || !matches!(rest, [b'"' | b'r', ..]) {
            continue;
        }
        let end = memchr::memchr2(b']', b'\n', rest).unwrap_or(rest.len());
        if let Some(file) = literals(&[b"(", &rest[..end], b")"].concat()).first() {
            if before == Some(&b'[') || file.ends_with(".rs") {
                others.push(Other::At(file.clone()));
            }
        }
    }
    others
}

/// The strings between a bracket at the start of `source` and the one that closes it.
fn literals(source: &[u8]) -> Vec<String> {
    let source = after_trivia(source);
    let (mut depth, mut at, mut found) = (0, 0, Vec::new());
    while let Some(byte) = source.get(at) {
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'"' => {
                let rest = &source[at + 1..];
                let end = memchr::memchr(b'"', rest).unwrap_or(rest.len());
                found.push(String::from_utf8_lossy(&rest[..end]).into_owned());
                at += end + 1;
            }
            _ => {}
        }
        at += 1;
        if depth <= 0 {
            break;
        }
    }
    found
}

enum Value {
    None,
    Text(String),
    Unknown,
}

/// The value of `key = "..."` among the words of an attribute.
fn value(inside: &str, key: &str) -> Value {
    let mut parts = inside.split(',');
    let part = parts.find_map(|part| {
        let rest = part.trim_start().strip_prefix(key)?.trim_start();
        rest.strip_prefix('=').filter(|rest| !rest.starts_with('='))
    });
    let Some(text) = part.map(str::trim) else {
        // Among comments or in another form.
        let has_key = inside.contains("name") && inside.contains('=') && key == "name";
        return if has_key { Value::Unknown } else { Value::None };
    };
    let text = text.strip_prefix('r').unwrap_or(text);
    let quoted = text.trim_matches('#').strip_prefix('"');
    match quoted.and_then(|text| text.strip_suffix('"')) {
        Some(text) if !text.contains(['"', '\\']) => Value::Text(text.to_string()),
        _ => Value::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(source: &str) -> (Vec<String>, bool) {
        let mut all = Attributes::default();
        all.read(source.as_bytes());
        let name = |library: &Library| {
            let kind = if library.is_static { "static" } else { "dylib" };
            format!("{kind}={}", library.name)
        };
        (all.libraries.iter().map(name).collect(), all.has_unknown)
    }

    #[test]
    fn the_libraries_of_link_attributes_are_named() {
        for (source, name) in [
            (
                "#[link(name = \"foo\", kind = \"static\")]\nextern {}",
                "static=foo",
            ),
            ("#[ link ( kind=\"static\" , name=\"foo\" ) ]", "static=foo"),
            ("#[cfg_attr(unix, link(name = \"foo\"))]", "dylib=foo"),
            ("#[link(name = r\"foo\")]", "dylib=foo"),
            (
                "#[link /* ( */ // name\n (name = \"foo\", kind = \"static\")]",
                "static=foo",
            ),
            (
                "#[link(name = r#\"foo\"#, modifiers = \"-bundle\")]",
                "dylib=foo",
            ),
        ] {
            assert_eq!(read(source), (vec![name.to_string()], false), "{source}");
        }
        for source in [
            "#[link(name = $name, kind = \"static\")]",
            "#[link(name = concat!(\"a\", \"b\"))]",
            "#[link(/* the name */ name = \"foo\")]",
            "#[link /* the name */ (/**/ name = \"foo\")]",
        ] {
            assert!(read(source).1, "{source}");
        }
        for source in [
            "std::fs::hard_link(name, other)",
            "link(from, to)",
            "#[link(name = \"Foo\", kind = \"framework\")]",
            "#[link(name = $library, kind = \"raw-dylib\")]",
            "#[link(wasm_import_module = \"host\")]",
            "let link = name;",
        ] {
            assert_eq!(read(source), (Vec::new(), false), "{source}");
        }
    }

    #[test]
    fn sources_that_are_named_are_followed() {
        let at = |file: &str| vec![Other::At(file.to_string())];
        for (source, other) in [
            ("include!(\"ffi.inc\");", at("ffi.inc")),
            ("include! { \"a.rs\" } \"b.rs\"", at("a.rs")),
            ("#[path = \"../b.rs\"] mod b;", at("../b.rs")),
            ("#[ path=r\"../b.rs\" ]\nmod b;", at("../b.rs")),
            ("#[cfg_attr(unix, path = \"/c.rs\")] mod c;", at("/c.rs")),
            (
                "include!(concat!(env!(\"OUT_DIR\"), \"/\", $name, \".rs\"));",
                vec![Other::Scanned],
            ),
            (
                "include!(concat!(env!(\"OUT_DIR\"), \"/a.inc\"));",
                vec![Other::Unknown],
            ),
            (
                "include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../a.rs\"));",
                vec![Other::Unknown],
            ),
            (
                "include!(concat!(env!(\"SOMEWHERE\"), \"/a.rs\"));",
                vec![Other::Unknown],
            ),
            ("include!(file!());", vec![Other::Unknown]),
            ("include_str!(\"notes.md\"); let path = \"x\";", vec![]),
            ("#[template(source = 1, path = \"a.html\")]", vec![]),
            ("include!(\"", at("")),
        ] {
            assert_eq!(others(source.as_bytes()), other, "{source}");
        }
        let temp = tempfile::tempdir().unwrap();
        let write = |file: &str, text: &str| {
            let path = temp.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "a/src/lib.rs",
            "include!(\"a.inc\"); #[path = \"../../b.rs\"] mod b;",
        );
        write(
            "a/src/a.inc",
            "#[link(name = \"a\")] extern {} include!(\"a.inc\");",
        );
        write("b.rs", "#[link(name = \"b\")] extern {}");
        let all = Attributes::in_dir(&temp.path().join("a"));
        assert_eq!((all.libraries.len(), all.has_unknown), (2, false));
        std::fs::remove_file(temp.path().join("b.rs")).unwrap();
        assert!(Attributes::in_dir(&temp.path().join("a")).has_unknown);
    }

    #[test]
    fn every_source_of_the_package_is_read() {
        let temp = tempfile::tempdir().unwrap();
        for (file, name) in [
            ("src/lib.rs", "a"),
            ("src/deep/ffi.rs", "b"),
            ("other/src/lib.rs", "c"),
            ("target/made.rs", "d"),
            ("notes.txt", "e"),
        ] {
            let path = temp.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, format!("#[link(name = \"{name}\")]")).unwrap();
        }
        std::fs::write(temp.path().join("other/Cargo.toml"), "").unwrap();
        #[cfg(unix)]
        for link in ["src/up", "src/deep/up"] {
            std::os::unix::fs::symlink(temp.path(), temp.path().join(link)).unwrap();
        }
        let all = Attributes::in_dir(temp.path());
        let names: Vec<_> = all.libraries.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["a", "b"]);
    }
}
