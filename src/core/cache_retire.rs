// Mitts Build — retire pre-v2 shared artifacts on the first idle build.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

//! This runs before the command takes a build lease, including on a fast
//! lock hit. It does not depend on a GC interval or a size limit.

use super::{cache_layout, cache_root, unlink, FileLock};
use std::fs;
use std::io;
use std::path::Path;

pub fn before_build(cache_dir: Option<&Path>) {
    let root = cache_root::resolve(cache_dir);
    // A new cache (and a successful migration) needs just this one stat.
    if root.join("cas").is_dir() {
        // Read-only stores and busy files must not turn a build into a failure.
        let _ = retire(&root);
    }
}

fn directory(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

fn retire(root: &Path) -> anyhow::Result<()> {
    let cas = root.join("cas");
    let ac = root.join("ac");
    let locks = root.join("locks");
    let lease = root.join(".gc.lock");
    // A cache root is caller-supplied. Require the old store's own layout,
    // never a project's private store or an arbitrary directory named cas.
    if !fs::symlink_metadata(&lease).is_ok_and(|m| m.is_file())
        || root
            .canonicalize()?
            .file_name()
            .is_some_and(|n| n == ".mitts-store")
        || !directory(&cas)
        || !directory(&ac)
        || !directory(&locks)
        || !directory(&cas.join("objects"))
        || !directory(&ac.join("manifests"))
    {
        return Ok(());
    }
    let Some(_guard) = FileLock::try_acquire_exclusive(&lease)? else {
        return Ok(());
    };
    // The global lease excludes builders. An independently held unit lock
    // also defers migration until the next invocation.
    for item in cache_layout::entries(&locks)? {
        let path = item?.path();
        if path.extension().is_some_and(|ext| ext == "lock")
            && FileLock::try_acquire_exclusive(&path)?.is_none()
        {
            return Ok(());
        }
    }

    // Never recurse into unknown names. In particular, leave v2, downloaded
    // sources, the jobserver and unrelated contents of --cache-dir alone.
    for name in ["artifacts", "artifacts-meta"] {
        remove_files(&cas.join(name), |file| {
            let alias = file
                .strip_prefix('.')
                .and_then(|f| f.strip_suffix(".cas_hash"))
                .unwrap_or(file);
            super::gc::sweep::named_artifact(alias)
        })?;
    }
    remove_scripts(&cas.join("build_scripts"))?;
    remove_files(&cas.join("metadata"), |s| digest_file(s, ".toml"))?;
    remove_files(&ac.join("ws_leak"), |s| digest_file(s, ""))?;
    remove_files(&ac, |s| digest_file(s, ".json"))?;
    // Keep the identifying directories until the last pass, so an interrupted
    // cleanup can resume with just the remaining files.
    remove_files(&ac.join("manifests"), |s| digest_file(s, ".json"))?;
    remove_files(&cas.join("objects"), |s| digest_file(s, ""))?;
    remove_files(&locks, |s| {
        digest_file(s, ".manifest.lock")
            || digest_file(s.strip_prefix("target_").unwrap_or(s), ".lock")
    })?;
    let tmp = cas.join("tmp");
    if directory(&tmp) {
        for entry in fs::read_dir(&tmp)? {
            let stage = entry?;
            if stage.file_type()?.is_dir()
                && stage.file_name().to_string_lossy().starts_with("deps-")
                && fs::symlink_metadata(stage.path().join(super::owned_dir::OWNER_LOCK))
                    .is_ok_and(|m| m.is_file())
            {
                super::owned_dir::remove_owned(&stage.path());
            }
        }
        remove_files(&tmp, |s| {
            s.starts_with("stage-incr_") && s.ends_with(".lock")
        })?;
    }
    for path in [
        cas.join("objects"),
        cas.join("metadata"),
        ac.join("manifests"),
        ac.join("ws_leak"),
        cas.join("artifacts"),
        cas.join("artifacts-meta"),
        locks,
    ] {
        if directory(&path) {
            let _ = fs::remove_dir(path);
        }
    }
    for dir in [&cas, &ac] {
        let tmp = dir.join("tmp");
        if directory(&tmp) {
            let _ = fs::remove_dir(tmp);
        }
        let _ = fs::remove_dir(dir);
    }
    Ok(())
}

/// Whether `name` is a key with `suffix` after it.
pub(crate) fn digest_file(name: &str, suffix: &str) -> bool {
    name.strip_suffix(suffix)
        .and_then(cache_layout::levels)
        .is_some()
}

fn remove_files(root: &Path, owned: impl Fn(&str) -> bool) -> io::Result<()> {
    if !directory(root) {
        return Ok(());
    }
    for item in cache_layout::scan(root, true)? {
        let file = item?;
        if file.file_name().to_str().is_some_and(&owned) {
            let path = file.path();
            unlink::remove_file(&path)?;
            cache_layout::trim(root, &path);
        }
    }
    Ok(())
}

fn remove_scripts(scripts: &Path) -> io::Result<()> {
    if !directory(scripts) {
        return Ok(());
    }
    for entry in fs::read_dir(scripts)? {
        let base = entry?;
        if !base.file_type()?.is_dir()
            || !base
                .file_name()
                .to_str()
                .is_some_and(|s| digest_file(s, ""))
        {
            continue;
        }
        for run in fs::read_dir(base.path())? {
            let run = run?;
            if run.file_type()?.is_dir()
                && run.file_name().to_str().is_some_and(|name| {
                    name.split('-')
                        .next()
                        .and_then(cache_layout::levels)
                        .is_some()
                })
                && run.path().join("meta.toml").is_file()
            {
                crate::adapter::rust::build_script_cas::remove_dir_all_readonly_safe(&run.path())?;
            }
        }
        let _ = fs::remove_dir(base.path());
    }
    let _ = fs::remove_dir(scripts);
    Ok(())
}
