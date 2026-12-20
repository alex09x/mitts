// Mitts Build — shared local and S3 artifact addresses.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

//! An artifact address starts with the same three components on disk and
//! in a bucket. Only the adapter knows the target and tools for an action.
use super::action_cache::ActionCache;
use super::cas::ContentAddressedStore;
use super::hash::Sha256;
use anyhow::{ensure, Result};
use std::fs;
use std::path::{Path, PathBuf};

pub const VERSION: &str = "v2";
pub const ACTIONS: &str = "actions";
pub const CAS: &str = "cas";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Namespace {
    target: String,
    fingerprint: String,
}

/// Some adapters already use a content digest as their S3 action ID.
/// Others also have composite keys and hash the entire key for S3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionNames {
    Digest,
    HashKey,
}

#[derive(Debug, Clone)]
pub struct Stores {
    pub cas: ContentAddressedStore,
    pub ac: ActionCache,
}

fn component(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.len() <= 255
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Namespace {
    pub fn new(target: &str, fingerprint: &str) -> Result<Self> {
        ensure!(
            component(target) && digest(fingerprint),
            "invalid artifact namespace"
        );
        Ok(Self {
            target: target.into(),
            fingerprint: fingerprint.into(),
        })
    }

    pub fn for_version(target: &str, version: &str) -> Self {
        // Custom target specifications can be absolute paths. Never interpret
        // a user-provided target string as a directory hierarchy.
        let target = if component(target) && !target.ends_with(".json") {
            target.to_owned()
        } else {
            format!("custom-{}", Sha256::digest(target.as_bytes()))
        };
        Self {
            target,
            fingerprint: Sha256::digest(version.as_bytes()),
        }
    }

    pub fn prefix(&self) -> String {
        format!("{VERSION}/{}/{}", self.target, self.fingerprint)
    }

    pub fn path(&self, root: &Path) -> PathBuf {
        root.join(VERSION)
            .join(&self.target)
            .join(&self.fingerprint)
    }

    pub fn open(&self, root: &Path, names: ActionNames) -> Result<Stores> {
        let mut path = root.to_owned();
        fs::create_dir_all(root)?;
        for component in [VERSION, &self.target, &self.fingerprint] {
            path.push(component);
            directory(&path)?;
        }
        for sub in [CAS, ACTIONS, "locks"] {
            directory(&path.join(sub))?;
        }
        Ok(Stores {
            cas: ContentAddressedStore::scoped(path.join(CAS))?,
            ac: ActionCache::scoped(path.join(ACTIONS), names)?,
        })
    }
}

fn directory(path: &Path) -> std::io::Result<()> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(e)
            if e.kind() == std::io::ErrorKind::AlreadyExists
                && fs::symlink_metadata(path)?.is_dir() =>
        {
            Ok(())
        }
        Err(e) => Err(e),
    }
}

pub(crate) fn owner(cas: &Path) -> Option<&Path> {
    let ns = cas.parent()?;
    let target = ns.parent()?;
    let version = target.parent()?;
    if cas.file_name()? == CAS
        && version.file_name()? == VERSION
        && digest(ns.file_name()?.to_str()?)
        && component(target.file_name()?.to_str()?)
    {
        version.parent()
    } else {
        None
    }
}

/// GC walks only valid, non-symlink namespace directories. Never recurse
/// into arbitrary user paths underneath the cache root.
pub fn list(root: &Path) -> std::io::Result<Vec<Namespace>> {
    let mut result = Vec::new();
    let v2 = root.join(VERSION);
    match fs::symlink_metadata(&v2) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Ok(result),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(result),
        Err(e) => return Err(e),
    }
    for target in fs::read_dir(v2)? {
        let target = target?;
        let name = target.file_name();
        let Some(name) = name.to_str().filter(|s| component(s)) else {
            continue;
        };
        if !target.file_type()?.is_dir() {
            continue;
        }
        for tools in fs::read_dir(target.path())? {
            let tools = tools?;
            if !tools.file_type()?.is_dir() {
                continue;
            }
            if let Some(id) = tools.file_name().to_str().filter(|s| digest(s)) {
                result.push(Namespace {
                    target: name.into(),
                    fingerprint: id.into(),
                });
            }
        }
    }
    Ok(result)
}

/// MSVC's assembler rejects long -Fo paths even when Rust can open them.
/// Use a short working directory on the same volume for shared compiler
/// staging. Keep the CAS's atomic publication paths and the S3 keys intact.
pub(crate) fn compiler_tmp(cas: &Path) -> PathBuf {
    scratch_path(cas, cfg!(windows))
}

fn scratch_path(cas: &Path, short: bool) -> PathBuf {
    if short {
        if let Some(base) = owner(cas) {
            let scope = Sha256::digest(cas.as_os_str().as_encoded_bytes());
            return base.join(".stage").join(&scope[..16]);
        }
    }
    cas.join("tmp")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msvc_staging_shortens_the_blake3_object_path_only_for_shared_stores() {
        let root = Path::new(r"C:\Users\RUNNER~1\AppData\Local\Temp\.tmp123456\cache");
        let store = |version| {
            Namespace::for_version("x86_64-pc-windows-msvc", version)
                .path(root)
                .join("cas")
        };
        let cas = store("rustc");
        let obj = "stage_blake3_6776_95d2bcd435a75cb2/release/build/blake3/out/aaf99da1167dd115-blake3_sse2_x86-64_windows_msvc.o";
        let short = scratch_path(&cas, true);
        assert!(cas.join("tmp").join(obj).as_os_str().len() >= 256);
        assert!(short.join(obj).as_os_str().len() < 200);
        assert_ne!(short, scratch_path(&store("other"), true));
        assert_eq!(scratch_path(&cas, false), cas.join("tmp"));
        let private = root.join("target/.mitts-store/cas");
        assert_eq!(scratch_path(&private, true), private.join("tmp"));
    }
}
