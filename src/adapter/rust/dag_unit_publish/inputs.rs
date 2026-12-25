/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::super::dag_cache::ExecutionContext;
use std::path::{Component, Path, PathBuf};

/// More are a loop.
const MAX_LINKS: usize = 100;

/// Records dep-info extra inputs (`include_str!`, `#[path]`, `env-dep:`) into the ExecutionContext for FastBuildLock.
/// Of the files in `out_dir` only those that lie elsewhere: a build script has made a link to
/// them. The others change when the script runs.
pub fn record_extra_inputs_in_ctx(
    ctx: &ExecutionContext,
    ws_root: Option<&Path>,
    out_dir: Option<&Path>,
    extra_inputs: &[(String, String)],
) {
    for (path_str, hash) in extra_inputs {
        if let Some(var_name) = path_str.strip_prefix("env:") {
            if (var_name == "OUT_DIR" && out_dir.is_some())
                || crate::adapter::rust::env_macro_scope::holds_checkout_path(var_name)
                || var_name == "CARGO_CRATE_NAME"
                || var_name == "CARGO_BIN_NAME"
                || var_name.starts_with("CARGO_PKG_")
            {
                continue;
            }
            if let Some(env_map) = ctx.tracked_env_vars {
                env_map
                    .lock()
                    .unwrap()
                    .insert(var_name.to_string(), std::env::var(var_name).ok());
            }
        } else {
            let file_path = if let Some(rel) = path_str.strip_prefix("out:") {
                match out_dir.and_then(|out| linked_from(out, rel)) {
                    Some(file) => file,
                    None => continue,
                }
            } else if let Some(rel) = path_str.strip_prefix("ws:") {
                if let Some(root) = ws_root {
                    root.join(rel)
                } else {
                    PathBuf::from(rel)
                }
            } else {
                PathBuf::from(path_str)
            };
            if let Some(files_map) = ctx.tracked_extra_files {
                files_map.lock().unwrap().insert(file_path, hash.clone());
            }
        }
    }
}

/// Where a link in `out_dir` leads when `rel` is behind it and it leads out. What is there may be
/// a link again, which somebody can lead elsewhere, so it is not followed.
fn linked_from(out_dir: &Path, rel: &str) -> Option<PathBuf> {
    let real = out_dir.canonicalize().ok()?;
    let mut inside = PathBuf::new();
    let mut rest = PathBuf::from(rel);
    let mut links = 0;
    // `inside` has no links in it, and `rest` starts there.
    loop {
        let mut parts = rest.components();
        let part = parts.next()?;
        let after = parts.as_path().to_path_buf();
        match part {
            Component::CurDir => rest = after,
            Component::ParentDir if inside.pop() => rest = after,
            Component::ParentDir => return Some(real.parent()?.join(after)),
            part => {
                let Ok(target) = std::fs::read_link(real.join(&inside).join(part)) else {
                    inside.push(part);
                    rest = after;
                    continue;
                };
                links += 1;
                if links > MAX_LINKS {
                    return None;
                }
                let target = target.join(after);
                let own = [out_dir, &real].map(|out| target.strip_prefix(out));
                let own = own.into_iter().find_map(Result::ok).map(Path::to_path_buf);
                if let Some(own) = own {
                    inside = PathBuf::new();
                    rest = own;
                } else if target.is_absolute() {
                    return Some(target);
                } else {
                    rest = target;
                }
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_link_is_followed_to_the_first_place_outside() {
        let temp = tempfile::tempdir().unwrap();
        let (out, ext) = (temp.path().join("out"), temp.path().join("ext"));
        std::fs::create_dir_all(out.join("sub")).unwrap();
        std::fs::create_dir(&ext).unwrap();
        std::fs::write(ext.join("v1.rs"), "").unwrap();
        std::fs::write(out.join("sub/own.rs"), "").unwrap();
        symlink("v1.rs", ext.join("current.rs")).unwrap();
        symlink(&ext, temp.path().join("latest")).unwrap();
        for (target, link) in [
            (ext.join("current.rs"), "gen.rs"),
            ("../gen.rs".into(), "sub/again.rs"),
            (temp.path().join("latest"), "dir"),
            ("sub/own.rs".into(), "own.rs"),
            ("loop.rs".into(), "loop.rs"),
            ("dir/current.rs".into(), "through.rs"),
            ("../../ext/current.rs".into(), "sub/up.rs"),
            (out.join("dir/v1.rs"), "absolute.rs"),
        ] {
            symlink(target, out.join(link)).unwrap();
        }
        for (rel, file) in [
            ("gen.rs", Some("ext/current.rs")),
            ("sub/again.rs", Some("ext/current.rs")),
            ("dir/current.rs", Some("latest/current.rs")),
            ("own.rs", None),
            ("sub/own.rs", None),
            ("loop.rs", None),
            ("through.rs", Some("latest/current.rs")),
            ("sub/up.rs", Some("ext/current.rs")),
            ("absolute.rs", Some("latest/v1.rs")),
        ] {
            let root = temp.path().canonicalize().unwrap();
            let is_up = rel.ends_with("up.rs");
            let root = if is_up { &root } else { temp.path() };
            let file = file.map(|file| root.join(file));
            assert_eq!(linked_from(&out, rel), file, "{rel}");
        }
    }
}
