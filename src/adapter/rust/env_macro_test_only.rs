/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Whether a source file is compiled only under `cfg(test)` (issue 293).
//!
//! A library whose `src/tests.rs` reads `CARGO_MANIFEST_DIR` behind `#[cfg(test)] mod
//! tests;` never compiles that read outside its unit tests, yet the per-package `env!`
//! scan keyed the plain library on the absolute checkout path, so a second checkout
//! rebuilt it. A file counts as test-only when the module chain from the target's root
//! file down to it passes a declaration `#[cfg(test)] mod name;` (also as
//! `#[cfg(test)] #[path = "name_tests.rs"] mod name_tests;` from a sibling file), or when
//! all its reads sit in inline `#[cfg(test)] mod name { }` blocks (issue 297). Anything
//! this textual walk cannot follow (an inline parent module, a `#[path]` to another
//! directory, a name declared twice, a parent file that cannot be read) answers "not
//! test-only", keeping the lock, and the publish-time workspace-path scan stays the
//! safety net behind it.

use std::path::{Path, PathBuf};

/// True when `file` is reached from `root` (the target's root source file) only through a
/// `#[cfg(test)] mod name;` declaration.
pub fn is_test_only(root: &Path, file: &Path) -> bool {
    let Some(root_dir) = root.parent() else {
        return false;
    };
    let mut current = file.to_path_buf();
    // Bounded by the depth of the path; each step moves one directory or file up.
    for _ in 0..64 {
        if current == root {
            return false;
        }
        let is_mod_rs = current.file_name().is_some_and(|n| n == "mod.rs");
        let (name, decl_dir) = if is_mod_rs {
            let Some(dir) = current.parent() else {
                return false;
            };
            match (dir.file_name(), dir.parent()) {
                (Some(name), Some(parent)) => (name.to_os_string(), parent.to_path_buf()),
                _ => return false,
            }
        } else {
            match (current.file_stem(), current.parent()) {
                (Some(stem), Some(parent)) => (stem.to_os_string(), parent.to_path_buf()),
                _ => return false,
            }
        };
        if !decl_dir.starts_with(root_dir) {
            return false;
        }
        let standard = parent_file(root, root_dir, &decl_dir).and_then(|parent| {
            let text = std::fs::read_to_string(&parent).ok()?;
            Some((
                parent,
                declaration_is_cfg_test(&text, &name.to_string_lossy())?,
            ))
        });
        match standard.or_else(|| path_declaration(&current)) {
            Some((_, true)) => return true,
            Some((parent, false)) => current = parent,
            None => return false,
        }
    }
    false
}

/// The file that declares the modules of `decl_dir`: the root file for its own directory,
/// else exactly one of `decl_dir.rs` and `decl_dir/mod.rs`.
fn parent_file(root: &Path, root_dir: &Path, decl_dir: &Path) -> Option<std::path::PathBuf> {
    if decl_dir == root_dir {
        return Some(root.to_path_buf());
    }
    let named = decl_dir.with_extension("rs");
    let mod_rs = decl_dir.join("mod.rs");
    match (named.is_file(), mod_rs.is_file()) {
        (true, false) => Some(named),
        (false, true) => Some(mod_rs),
        _ => None,
    }
}

/// Whether the single out-of-line declaration `mod name;` in `text` carries
/// `#[cfg(test)]`. `None` when there is no such declaration, more than one, or it has a
/// `#[path]` attribute.
fn declaration_is_cfg_test(text: &str, name: &str) -> Option<bool> {
    let mut found = None;
    for (declared, attrs) in out_of_line_mods(text) {
        if declared != name {
            continue;
        }
        if found.is_some() || attrs.contains("#[path") {
            return None;
        }
        found = Some(attrs_cfg_test(&attrs));
    }
    found
}

use super::env_macro_inline_test::attrs_cfg_test;

/// The file that declares `file` as `#[path = "<its name>"] mod x;` from a sibling file
/// (a `#[path]` on an out-of-line module is relative to the declaring file's directory),
/// and whether that declaration carries `#[cfg(test)]`. `None` unless exactly one exists.
fn path_declaration(file: &Path) -> Option<(PathBuf, bool)> {
    let dir = file.parent()?;
    let wanted = format!("#[path=\"{}\"]", file.file_name()?.to_str()?);
    let mut found = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path == file || path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for (_, attrs) in out_of_line_mods(&text) {
            if attrs.contains(&wanted) {
                if found.is_some() {
                    return None;
                }
                found = Some((path.clone(), attrs_cfg_test(&attrs)));
            }
        }
    }
    found
}

/// Every out-of-line `mod name;` in `text` with its attributes (same line, then the lines
/// just above, comments skipped), whitespace removed.
pub(super) fn out_of_line_mods(text: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut mods = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let code = line.trim();
        if code.starts_with("//") {
            continue;
        }
        let Some((before, name)) = declared_here(code) else {
            continue;
        };
        let mut attrs = before.to_string();
        for prev in lines[..i].iter().rev() {
            let prev = prev.trim();
            if prev.starts_with("#[") {
                attrs.push_str(prev);
            } else if !prev.starts_with("//") {
                break;
            }
        }
        let attrs: String = attrs.chars().filter(|c| !c.is_whitespace()).collect();
        mods.push((name.to_string(), attrs));
    }
    mods
}

/// For a line declaring `mod name;` (any visibility), the text before `mod` and the name.
fn declared_here(code: &str) -> Option<(&str, &str)> {
    let at = code.find("mod ")?;
    if at > 0 && !code[..at].ends_with([' ', ')', ']']) {
        return None;
    }
    let rest = code[at + 4..].trim_start();
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    let (name, tail) = rest.split_at(end);
    (!name.is_empty() && tail.trim_start().starts_with(';')).then_some((&code[..at], name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::TempDir::new().unwrap();
        for (rel, text) in files {
            let path = dir.path().join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        dir
    }

    #[test]
    fn a_cfg_test_module_file_and_its_children_are_test_only() {
        let d = tree(&[
            (
                "src/lib.rs",
                "pub fn a() {}\n#[cfg(test)]\nmod tests;\nmod util;\n",
            ),
            ("src/tests.rs", "mod accounting;\n"),
            (
                "src/tests/accounting.rs",
                "const R: &str = env!(\"CARGO_MANIFEST_DIR\");\n",
            ),
            (
                "src/util.rs",
                "const R: &str = env!(\"CARGO_MANIFEST_DIR\");\n",
            ),
        ]);
        let root = d.path().join("src/lib.rs");
        assert!(is_test_only(&root, &d.path().join("src/tests.rs")));
        assert!(is_test_only(
            &root,
            &d.path().join("src/tests/accounting.rs")
        ));
        assert!(!is_test_only(&root, &d.path().join("src/util.rs")));
        assert!(!is_test_only(&root, &root));
    }

    #[test]
    fn same_line_attributes_and_mod_rs_layouts() {
        let d = tree(&[
            ("src/lib.rs", "#[cfg(test)] pub(crate) mod tests;\n"),
            ("src/tests/mod.rs", "mod paths;\n"),
            ("src/tests/paths.rs", ""),
        ]);
        let root = d.path().join("src/lib.rs");
        assert!(is_test_only(&root, &d.path().join("src/tests/mod.rs")));
        assert!(is_test_only(&root, &d.path().join("src/tests/paths.rs")));
    }

    #[test]
    fn anything_unclear_keeps_the_lock() {
        for lib in [
            // Not test-only: cfg(any(test, ...)) and cfg(not(test)).
            "#[cfg(any(test, feature = \"x\"))]\nmod tests;\n",
            "#[cfg(not(test))]\nmod tests;\n",
            // Declared twice, or through #[path] without cfg(test) or to another directory.
            "#[cfg(test)]\nmod tests;\n#[cfg(not(test))]\nmod tests;\n",
            "#[path = \"tests.rs\"]\nmod checks;\n",
            "#[cfg(test)]\n#[path = \"sub/tests.rs\"]\nmod checks;\n",
            // Only a commented-out or no declaration.
            "// #[cfg(test)] mod tests;\n",
            "pub fn a() {}\n",
        ] {
            let d = tree(&[("src/lib.rs", lib), ("src/tests.rs", "")]);
            let root = d.path().join("src/lib.rs");
            assert!(
                !is_test_only(&root, &d.path().join("src/tests.rs")),
                "{lib}"
            );
        }
        // Inline parent module: `mod a { mod b; }` has no `src/a.rs` to read.
        let d = tree(&[
            ("src/lib.rs", "#[cfg(test)]\nmod a { mod b; }\n"),
            ("src/a/b.rs", ""),
        ]);
        assert!(!is_test_only(
            &d.path().join("src/lib.rs"),
            &d.path().join("src/a/b.rs")
        ));
    }

    #[test]
    fn a_cfg_test_path_declaration_in_a_sibling_file_is_test_only() {
        // Mailcraft: `browser.rs` holds `#[cfg(test)] #[path = "browser_tests.rs"] mod ...;`.
        let d = tree(&[
            ("src/main.rs", "mod browser;\nfn main() {}\n"),
            (
                "src/browser.rs",
                "#[cfg(test)]\n#[path = \"browser_tests.rs\"]\nmod browser_tests;\n",
            ),
            ("src/browser_tests.rs", ""),
            (
                "src/lib.rs",
                "#[cfg(test)] #[path = \"tests.rs\"] mod checks;\n",
            ),
            ("src/tests.rs", ""),
        ]);
        let main = d.path().join("src/main.rs");
        assert!(is_test_only(&main, &d.path().join("src/browser_tests.rs")));
        let lib = d.path().join("src/lib.rs");
        assert!(is_test_only(&lib, &d.path().join("src/tests.rs")));
    }

    #[test]
    fn cfg_all_with_test_is_test_only() {
        let d = tree(&[
            (
                "src/lib.rs",
                "#[cfg(all(test, not(target_arch = \"wasm32\")))]\nmod tests;\n\
                 #[cfg(all(feature = \"x\", unix))]\nmod other;\n",
            ),
            ("src/tests.rs", ""),
            ("src/other.rs", ""),
        ]);
        let root = d.path().join("src/lib.rs");
        assert!(is_test_only(&root, &d.path().join("src/tests.rs")));
        assert!(!is_test_only(&root, &d.path().join("src/other.rs")));
    }

    #[test]
    fn a_doc_comment_between_attribute_and_declaration_is_skipped() {
        let d = tree(&[
            (
                "src/main.rs",
                "#[cfg(test)]\n/// Unit tests.\nmod tests;\nfn main() {}\n",
            ),
            ("src/tests.rs", ""),
        ]);
        assert!(is_test_only(
            &d.path().join("src/main.rs"),
            &d.path().join("src/tests.rs")
        ));
    }
}
