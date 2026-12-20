/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Cache keys of compiles, archives and links, and their entries in the shared store. A
//! compile's key has two levels, as ccache's direct mode: the base key covers what is known
//! before it runs (command, source, compiler, environment); the headers its depfile reports
//! extend it through an action manifest that lists every header set seen for that base.

use super::classify::{Cacheable, Kind};
use super::hasher::Hasher;
use super::ninja::Edge;
use super::toolchain;
use crate::core::action_cache::{ActionCache, ActionCacheEntry, CachedOutput};
use crate::core::cas::ContentAddressedStore;
use crate::core::hash::Sha256;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

// Older result keys could alias two expansions with different source columns.
const SCHEMA: &str = "mitts-cmake-v2";

pub struct Store {
    pub(super) mirror: std::sync::Arc<super::remote::Mirror>,
    pub(super) namespace: crate::core::cache_namespace::Namespace,
    pub cas: ContentAddressedStore,
    pub ac: ActionCache,
}

/// The key of everything known before the edge runs; `None` when an input cannot be
/// accounted for (then the edge runs uncached).
pub fn base_key(
    edge: &Edge,
    plan: &Cacheable,
    build_dir: &Path,
    hasher: &Hasher,
) -> Option<String> {
    base_payload(edge, plan, build_dir, hasher, true)
}

/// The base key without the content of the edge's inputs, for keys that also
/// hold the preprocessed text: that text already contains the source.
pub fn text_base(
    edge: &Edge,
    plan: &Cacheable,
    build_dir: &Path,
    hasher: &Hasher,
) -> Option<String> {
    base_payload(edge, plan, build_dir, hasher, false)
}

fn base_payload(
    edge: &Edge,
    plan: &Cacheable,
    build_dir: &Path,
    hasher: &Hasher,
    inputs: bool,
) -> Option<String> {
    let cwd = if plan.portable {
        std::borrow::Cow::Borrowed("/mitts/build")
    } else {
        build_dir.to_string_lossy()
    };
    let mut payload = format!("{SCHEMA}\nkind {:?}\ncwd {cwd}\n", plan.kind);
    let command = if inputs {
        None
    } else {
        without_preprocessor_options(&edge.command)
    };
    payload.push_str(&format!(
        "command {}\n",
        command.as_deref().unwrap_or(&edge.command)
    ));
    if !edge.rspfile.is_empty() {
        payload.push_str(&format!("rsp {}\n{}\n", edge.rspfile, edge.rspfile_content));
    }
    for program in &plan.programs {
        payload.push_str(&format!(
            "program {} {}\n",
            program.display(),
            toolchain::tool_identity(program, hasher)?
        ));
    }
    if plan.kind == Kind::Link {
        let driver = plan.driver.as_deref()?;
        payload.push_str(&format!(
            "runtime {}\n",
            toolchain::runtime_identity(driver, hasher)?
        ));
        for name in &plan.libraries {
            let file = toolchain::resolve_library(driver, name, &plan.search_dirs, hasher)?;
            payload.push_str(&format!(
                "-l{name} {} {}\n",
                file.display(),
                hasher.hash(&file)?
            ));
        }
    }
    payload.push_str(&toolchain::environment());
    if inputs && plan.kind == Kind::Compile {
        super::header_search::Search::new(build_dir, edge)?.append_optional(&mut payload)?;
    }
    if !inputs {
        payload.push_str("inputs by text\n");
    }
    for input in edge.data_inputs().iter().filter(|_| inputs) {
        payload.push_str(&format!(
            "in {input} {}\n",
            hasher.hash(&build_dir.join(input))?
        ));
    }
    for file in &plan.named_files {
        let path = locate(file, build_dir, &plan.search_dirs)?;
        payload.push_str(&format!("file {file} {}\n", hasher.hash(&path)?));
    }
    Some(Sha256::digest(payload.as_bytes()))
}

/// A compile command without the options that only steer the preprocessor
/// (`-I`, `-isystem`, `-iquote`, `-idirafter`, `-D`, `-U`): their effect is in
/// the preprocessed text and its line markers, and GCC leaves them out of the
/// debug producer string. As ccache's preprocessor mode, for the text key only.
fn without_preprocessor_options(command: &str) -> Option<String> {
    const SPLIT: [&str; 6] = ["-I", "-isystem", "-iquote", "-idirafter", "-D", "-U"];
    let words = super::classify::split(command)?;
    if words.iter().any(|w| w == "&&" || w == ";" || w == "|") {
        return None;
    }
    let mut kept = Vec::with_capacity(words.len());
    let mut skip = false;
    for word in words {
        if std::mem::take(&mut skip) {
            continue;
        }
        if SPLIT.contains(&word.as_str()) {
            skip = true;
        } else if !SPLIT.iter().any(|p| word.starts_with(p)) {
            kept.push(super::ninja::shell_escape(&word));
        }
    }
    Some(kept.join(" "))
}

fn locate(file: &str, build_dir: &Path, search_dirs: &[PathBuf]) -> Option<PathBuf> {
    let direct = build_dir.join(file);
    if direct.is_file() {
        return Some(direct);
    }
    search_dirs
        .iter()
        .map(|d| d.join(file))
        .find(|p| p.is_file())
}

/// The full key of a compile from its base and the inputs its depfile named, with their
/// hashes; `None` when one of them is gone.
pub fn result_key(
    base: &str,
    discovered: &[String],
    build_dir: &Path,
    hasher: &Hasher,
) -> Option<(String, Vec<(String, String)>)> {
    let mut hashed = Vec::with_capacity(discovered.len());
    for path in discovered {
        hashed.push((path.clone(), hasher.hash(&build_dir.join(path))?));
    }
    hashed.sort();
    hashed.dedup();
    Some((key_from(base, &hashed), hashed))
}

pub(super) fn key_from(base: &str, hashed: &[(String, String)]) -> String {
    key_from_refs(base, hashed)
}

pub(super) fn key_from_refs<'a>(
    base: &str,
    hashed: impl IntoIterator<Item = &'a (String, String)>,
) -> String {
    let mut payload = format!("{SCHEMA}\nbase {base}\n");
    for (path, hash) in hashed {
        payload.push_str(&format!("dep {path} {hash}\n"));
    }
    Sha256::digest(payload.as_bytes())
}

/// Do the recorded inputs still have their recorded content?
pub fn still_matches<'a>(
    hashed: impl IntoIterator<Item = &'a (String, String)>,
    build_dir: &Path,
    hasher: &Hasher,
) -> bool {
    hashed
        .into_iter()
        .all(|(path, hash)| hasher.hash(&build_dir.join(path)).as_deref() == Some(hash.as_str()))
}

/// A cache hit: its key, its entry and the inputs its depfile named, with their hashes.
pub type Hit = (String, ActionCacheEntry, Vec<(String, String)>);

/// A stored result for the edge: for a compile, the first header set in the manifest that
/// matches the files as they are now.
pub fn lookup(
    store: &Store,
    kind: Kind,
    base: &str,
    build_dir: &Path,
    hasher: &Hasher,
) -> Option<Hit> {
    if kind != Kind::Compile {
        let entry = store.ac.get(base).ok().flatten()?;
        return Some((base.to_string(), entry, Vec::new()));
    }
    let manifest = store.ac.get_manifest(base).ok().flatten()?;
    for candidate in manifest.entries.iter().rev() {
        if still_matches(&candidate.extra_inputs, build_dir, hasher) {
            let key = key_from(base, &candidate.extra_inputs);
            if key != candidate.result_key {
                continue;
            }
            if let Some(entry) = store.ac.get(&key).ok().flatten() {
                if entry
                    .outputs
                    .iter()
                    .all(|o| store.cas.has_object(&o.cas_hash))
                {
                    return Some((key, entry, candidate.extra_inputs.clone()));
                }
            }
        }
    }
    None
}

/// Puts the entry's outputs into the build directory.
pub fn restore(
    store: &Store,
    entry: &ActionCacheEntry,
    build_dir: &Path,
    hasher: &Hasher,
) -> Result<()> {
    for output in &entry.outputs {
        let dest = build_dir.join(&output.relative_path);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        hasher.forget(&dest);
        let _ = std::fs::remove_file(&dest);
        store
            .cas
            .restore_object(&output.cas_hash, &dest, output.executable)
            .with_context(|| format!("failed to restore {}", dest.display()))?;
    }
    Ok(())
}

/// Records a finished edge: its outputs into the store, the entry under `key`, and for a
/// compile the header set under its base key.
pub fn publish(
    store: &Store,
    edge: &Edge,
    base: &str,
    key: &str,
    discovered: &[(String, String)],
    log: &str,
    shared: &super::job::Shared<'_>,
) -> Result<ActionCacheEntry> {
    let build_dir = shared.build_dir;
    let mut paths: Vec<&str> = edge.outputs.iter().map(String::as_str).collect();
    if !edge.depfile.is_empty() && build_dir.join(&edge.depfile).is_file() {
        paths.push(&edge.depfile);
    }
    let mut outputs = Vec::new();
    for rel in paths {
        let file = build_dir.join(rel);
        let before = shared.hasher.published.begin(&file);
        let (cas_hash, file_size) = store
            .cas
            .store_file(&file)
            .with_context(|| format!("failed to store {}", file.display()))?;
        if let Some(stamp) = before {
            shared.hasher.published.record(&file, stamp, &cas_hash);
        }
        outputs.push(CachedOutput {
            relative_path: PathBuf::from(rel),
            cas_hash,
            file_size,
            executable: is_executable(&file),
        });
    }
    let entry = ActionCacheEntry {
        action_key: key.to_string(),
        action_id: format!("cmake:{}", edge.outputs[0]),
        created_at_secs: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        outputs,
        stdout: log.to_string(),
        stderr: String::new(),
        exit_code: 0,
        target_scopes: Vec::new(),
    };
    store.ac.put(&entry)?;
    super::remote::publish(shared, edge, &entry, false);
    if key != base {
        store
            .ac
            .record_manifest_entry(base, discovered.to_vec(), key)?;
    }
    Ok(entry)
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(_path: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::without_preprocessor_options;

    #[test]
    fn text_keys_leave_out_only_preprocessor_options() {
        let command = "/usr/bin/c++ -DA=1 -I /x -I/y/include -isystem /s -iquote q -U B \
                       -include pre.h -O2 -g -std=c++17 -o a.o -c /src/a.cpp";
        assert_eq!(
            without_preprocessor_options(command).unwrap(),
            "/usr/bin/c++ -include pre.h -O2 -g -std=c++17 -o a.o -c /src/a.cpp"
        );
        assert!(without_preprocessor_options("cc -c a.c && touch b").is_none());
    }
}
