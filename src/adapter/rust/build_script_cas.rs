/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod paths;
mod restore;
use crate::core::reflink::reflink_or_copy_dir_recursive;
pub(crate) use paths::ScriptPaths;
pub use restore::try_restore_build_script_cas;
use std::fs;
use std::path::Path;

use super::build_script_directives::{compute_execution_key, BuildScriptDirectives};

/// Minimum age of `.last_used` before a warm CAS hit refreshes its mtime on disk.
/// Coalesces concurrent warm-hit reads while keeping active entries fresh for GC.
pub const LAST_USED_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

fn touch_last_used_throttled(entry_dir: &Path) {
    let last_used = entry_dir.join(".last_used");
    let should_refresh = match fs::metadata(&last_used).and_then(|m| m.modified()) {
        Ok(mtime) => std::time::SystemTime::now()
            .duration_since(mtime)
            .map(|age| age >= LAST_USED_REFRESH_INTERVAL)
            .unwrap_or(true),
        Err(_) => true,
    };
    if should_refresh {
        let _ = fs::write(last_used, b"");
    }
}

pub fn remap_out_dir(directives: &mut BuildScriptDirectives, from: &str, to: &str) {
    if from.is_empty() || from == to {
        return;
    }
    for s in &mut directives.link_searches {
        if s.contains(from) {
            *s = s.replace(from, to);
        }
    }
    for val in directives.envs.values_mut() {
        if val.contains(from) {
            *val = val.replace(from, to);
        }
    }
    for val in directives.metadata.values_mut() {
        if val.contains(from) {
            *val = val.replace(from, to);
        }
    }
    // Link arguments, scoped ones and rustc-flags name OUT_DIR files too: a restored
    // alacritty build script still linked `<OUT_DIR of the run that cached it>/alacritty.lib`,
    // another unit's staging directory (LNK1181 whenever that unit was recreating it).
    super::build_script_directives::rebase_out_dir(directives, Path::new(from), Path::new(to));
}

pub fn save_build_script_cas(
    cas_artifacts_dir: Option<&Path>,
    build_key: &str,
    directives: &mut BuildScriptDirectives,
    profile_name: &str,
    clean_crate: &str,
    out_dir: &Path,
) {
    let artifacts_dir = match cas_artifacts_dir {
        Some(d) => d,
        None => return,
    };

    let cas_root = artifacts_dir.parent().unwrap_or(artifacts_dir);
    let paths = ScriptPaths::new(cas_root, build_key);
    let script_cas_dir = &paths.dir;
    let exec_base = format!("{}:{}", build_key, directives.freshness_digest());
    let mut exec_key = compute_execution_key(
        &exec_base,
        &directives.rerun_if_changed_hashes,
        &directives.envs,
    );
    // Missing watched paths require a fresh execution on each build. Preserve each
    // execution's own outputs even when the watched-input digest is unchanged.
    if directives
        .rerun_if_changed_hashes
        .values()
        .any(|hash| hash == "<missing>")
    {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NONCE: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        exec_key = format!(
            "{exec_key}-{}-{nanos}-{}",
            std::process::id(),
            NONCE.fetch_add(1, Ordering::Relaxed)
        );
    }
    let entry_dir = paths.entry(&exec_key);
    let cas_out = entry_dir
        .join(profile_name)
        .join("build")
        .join(clean_crate)
        .join("out");
    let out_str = out_dir.to_string_lossy();
    let cas_out_str = cas_out.to_string_lossy();

    // An entry without its directives can never be restored: an interrupted writer or a
    // cleanup that could not delete the read-only output tree leaves one behind, and every
    // later build would re-run the script while believing the entry exists. Replace it.
    if entry_dir.exists() && !paths.matches(&entry_dir, Some(&exec_key)) {
        return;
    }
    if entry_dir.exists() && !entry_dir.join("meta.toml").is_file() {
        let _ = remove_dir_all_readonly_safe(&entry_dir);
    }

    if !entry_dir.exists() {
        let _ = fs::create_dir_all(script_cas_dir);
        let pid = std::process::id();
        let tmp_entry_dir = script_cas_dir.join(format!(".tmp.{}.{}", exec_key, pid));
        let _ = remove_dir_all_readonly_safe(&tmp_entry_dir);

        if fs::create_dir_all(&tmp_entry_dir).is_ok() {
            let mut ok = paths.record(&tmp_entry_dir, &exec_key).is_ok();
            if out_dir.is_dir() {
                let tmp_out = tmp_entry_dir
                    .join(profile_name)
                    .join("build")
                    .join(clean_crate)
                    .join("out");
                if let Some(p) = tmp_out.parent() {
                    let _ = fs::create_dir_all(p);
                }
                if reflink_or_copy_dir_recursive(out_dir, &tmp_out).is_err() {
                    ok = false;
                } else {
                    ok &= rewrite_out_dir(&tmp_out, &out_str, &cas_out_str).is_ok();
                    // In a project's store (inside its target) the files are read-only but
                    // the directories stay writable, so `rm -rf target` still works.
                    make_tree_readonly_recursive(
                        &tmp_out,
                        !super::member_store::is_inside(cas_root),
                    );
                }
            }
            if ok {
                let _ = fs::write(tmp_entry_dir.join(".last_used"), b"");
                let mut cas_d = directives.clone();
                cas_d.out_dir = Some(cas_out.clone());
                remap_out_dir(&mut cas_d, &out_str, &cas_out_str);
                if let Ok(toml_str) = toml::to_string(&cas_d) {
                    if fs::write(tmp_entry_dir.join("meta.toml"), toml_str).is_ok() {
                        if fs::rename(&tmp_entry_dir, &entry_dir).is_err() {
                            let _ = remove_dir_all_readonly_safe(&tmp_entry_dir);
                        }
                    } else {
                        let _ = remove_dir_all_readonly_safe(&tmp_entry_dir);
                    }
                } else {
                    let _ = remove_dir_all_readonly_safe(&tmp_entry_dir);
                }
            } else {
                let _ = remove_dir_all_readonly_safe(&tmp_entry_dir);
            }
        }
    }

    if cas_out.is_dir() && paths.matches(&entry_dir, Some(&exec_key)) {
        directives.out_dir = Some(cas_out.clone());
        remap_out_dir(directives, &out_str, &cas_out_str);
    }
}

/// Rewrites the staging `OUT_DIR` path in the text files and links of a saved output tree. A
/// build script that writes the absolute `OUT_DIR` into its generated sources (grpc-xds:
/// `#[path = "<OUT_DIR>/generated/cel/mod.rs"] pub mod cel;`) works under Cargo because
/// Cargo's `OUT_DIR` is permanent; Mitts ran the script in a staging directory that is
/// gone by the next build, so every restore would hand rustc files pointing nowhere. The
/// directives get the same remap (`remap_out_dir`); binary files are left alone. A tree that
/// could not be rewritten is of no use.
fn rewrite_out_dir(dir: &Path, from: &str, to: &str) -> std::io::Result<()> {
    if from.is_empty() || from == to {
        return Ok(());
    }
    // A Windows path may be written escaped (a Rust literal) or with `/`: each spelling of
    // `from` becomes the same spelling of `to`.
    for (from, to) in path_spellings(from).iter().zip(path_spellings(to).iter()) {
        rewrite_spelling(dir, from, to)?;
    }
    Ok(())
}

/// The ways a path is written into generated text: as given and, when it has backslashes
/// (Windows), escaped as in a Rust or C string literal (`\\`) and with `/` separators. The
/// same index names the same spelling for any path, so two lists can be zipped.
pub(crate) fn path_spellings(path: &str) -> Vec<String> {
    if !path.contains('\\') {
        return vec![path.to_string()];
    }
    vec![
        path.to_string(),
        path.replace('\\', "\\\\"),
        path.replace('\\', "/"),
    ]
}

fn rewrite_spelling(dir: &Path, from: &str, to: &str) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            redirect_link(&path, from, to)?;
            continue;
        }
        if ft.is_dir() {
            rewrite_spelling(&path, from, to)?;
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        let bytes = fs::read(&path)?;
        if !bytes.windows(from.len()).any(|w| w == from.as_bytes()) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        // A fresh inode: the copy may share one with the staging file (hard link), and
        // the staging tree is what the running compile may still read.
        let tmp = free_name_beside(&path);
        fs::write(&tmp, text.replace(from, to))?;
        fs::set_permissions(&tmp, fs::metadata(&path)?.permissions())?;
        fs::rename(&tmp, &path)?;
    }
    Ok(())
}

/// Leads a link that names a place in `from` to the same place in `to`.
fn redirect_link(link: &Path, from: &str, to: &str) -> std::io::Result<()> {
    let target = fs::read_link(link)?;
    let Ok(inside) = target.strip_prefix(from) else {
        return Ok(());
    };
    let tmp = free_name_beside(link);
    crate::core::reflink::make_link(&Path::new(to).join(inside), link, &tmp)
        .map_err(std::io::Error::other)?;
    fs::rename(&tmp, link)
}

/// A name in the directory of `path` that nothing has: a script may give its files any.
fn free_name_beside(path: &Path) -> std::path::PathBuf {
    let mut names = (0..).map(|n: u32| path.with_file_name(format!(".mitts-{n}")));
    names
        .find(|path| fs::symlink_metadata(path).is_err())
        .unwrap_or_else(|| path.to_path_buf())
}

/// Sets files to `0o444` (`0o555` when they were executable: a vendored `protoc` written
/// into `OUT_DIR` must still run from the store) and directories to `0o555` recursively
/// (post-order on directories) so shared CAS build script outputs cannot be mutated by
/// downstream build scripts. With `lock_dirs` false the directories are left writable.
pub fn make_tree_readonly_recursive(dir: &Path, lock_dirs: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_symlink() {
                    continue;
                }
                if ft.is_dir() {
                    make_tree_readonly_recursive(&path, lock_dirs);
                } else if ft.is_file() {
                    let executable = entry
                        .metadata()
                        .map(|m| m.permissions().mode() & 0o111 != 0)
                        .unwrap_or(false);
                    let mode = if executable { 0o555 } else { 0o444 };
                    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(mode));
                }
            }
        }
        if lock_dirs {
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o555));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (dir, lock_dirs);
    }
}

/// Removes a tree that may hold read-only `0o555` directories (inside `cas/build_scripts`)
/// and read-only hard links to store objects. Unix: directories get `0o755` back so their
/// entries can be unlinked; files are not touched, since a file's mode belongs to all its
/// names and a store object linked here would lose its read-only (or execute) bits (#340).
/// Windows: each file goes through [`crate::core::unlink::remove_file`] for the same reason.
pub fn remove_dir_all_readonly_safe(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        fn restore_writable(p: &Path) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o755));
            if let Ok(entries) = fs::read_dir(p) {
                for entry in entries.flatten() {
                    if entry.file_type().is_ok_and(|t| t.is_dir()) {
                        restore_writable(&entry.path());
                    }
                }
            }
        }
        if fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
            restore_writable(dir);
        }
        fs::remove_dir_all(dir)
    }
    #[cfg(not(unix))]
    {
        remove_tree(dir)
    }
}

#[cfg(not(unix))]
fn remove_tree(dir: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            remove_tree(&path)?;
        } else if kind.is_symlink() {
            // A directory link or junction is removed as a directory, a file link as a file.
            fs::remove_dir(&path).or_else(|_| fs::remove_file(&path))?;
        } else {
            crate::core::unlink::remove_file(&path)?;
        }
    }
    fs::remove_dir(dir)
}
