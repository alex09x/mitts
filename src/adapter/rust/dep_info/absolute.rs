/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! rustc writes dep-info paths as it was given them. A workspace member gets its crate root
//! relative to the workspace root (#348), so its `.d` lists `src/lib.rs`, not the absolute
//! path. Cargo resolves those against rustc's working directory when it reads dep-info;
//! Mitts rewrites the file once, right after rustc, so every reader and every copy in the
//! target directory keeps seeing absolute paths.

use std::fs;
use std::path::Path;

/// Rewrites the relative paths of every `.d` file directly in `dir` against `cwd`.
pub fn absolutize_dir(dir: &Path, cwd: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|e| e.path()) {
        if path.extension().is_none_or(|e| e != "d") {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        if let Some(rewritten) = absolutize(&content, cwd) {
            let _ = fs::write(&path, rewritten);
        }
    }
}

/// The dep-info with relative paths made absolute, or `None` when none is relative.
pub fn absolutize(content: &str, cwd: &Path) -> Option<String> {
    let mut changed = false;
    let mut out = String::with_capacity(content.len() + 64);
    for line in content.lines() {
        match (line.starts_with('#'), super::split_dep_target(line)) {
            (false, Some((target, deps))) => {
                let target = rewrite(target, cwd, &mut changed);
                let deps = rewrite(deps, cwd, &mut changed);
                out.push_str(&target);
                out.push(':');
                if !deps.is_empty() {
                    out.push(' ');
                    out.push_str(&deps);
                }
            }
            _ => out.push_str(line),
        }
        out.push('\n');
    }
    changed.then_some(out)
}

fn rewrite(part: &str, cwd: &Path, changed: &mut bool) -> String {
    super::tokenize_dep_info_paths(part)
        .into_iter()
        .map(|token| {
            let path = Path::new(&token);
            let token = if path.is_relative() {
                *changed = true;
                cwd.join(path).to_string_lossy().into_owned()
            } else {
                token
            };
            escape(&token)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// rustc's escaping: a backslash before whitespace and `#`.
fn escape(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for ch in path.chars() {
        if matches!(ch, ' ' | '\t' | '#') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::absolutize;
    use std::path::Path;

    #[test]
    fn relative_paths_resolve_against_the_working_directory() {
        let d = "/t/demo-1.d: tests/demo.rs src/a\\ b.rs /abs/x.rs\n\ntests/demo.rs:\n\n# env-dep:CARGO_PKG_NAME=probe\n";
        let out = absolutize(d, Path::new("/w")).unwrap();
        assert_eq!(
            out,
            "/t/demo-1.d: /w/tests/demo.rs /w/src/a\\ b.rs /abs/x.rs\n\n/w/tests/demo.rs:\n\n# env-dep:CARGO_PKG_NAME=probe\n"
        );
    }

    #[test]
    fn an_absolute_dep_info_is_left_alone() {
        assert_eq!(absolutize("/t/a.d: /w/src/lib.rs\n", Path::new("/w")), None);
    }
}
