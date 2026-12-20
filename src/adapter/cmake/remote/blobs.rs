// Mitts Build — bounded S3 transfer of CMake artifacts.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use crate::core::action_cache::CachedOutput;
use crate::core::cas::ContentAddressedStore;
use crate::core::hash::{bytes_to_hex, Sha256};
use crate::core::s3::Store;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::PathBuf;

// Small files use their local CAS digest directly. Large libraries and
// executables use ordered content-addressed parts, not a file-size cutoff.
const PART: u64 = 8 << 20;

struct Staging(PathBuf);

impl Staging {
    fn create(cas: &ContentAddressedStore) -> std::io::Result<(Self, std::fs::File)> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static ID: AtomicU64 = AtomicU64::new(0);
        let mut opts = std::fs::OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        loop {
            let id = ID.fetch_add(1, Ordering::Relaxed);
            let name = format!("cmake-s3-{}-{id}", std::process::id());
            let path = cas.root().join("tmp").join(name);
            match opts.open(&path) {
                Ok(file) => return Ok((Self(path), file)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Blob {
    digest: String,
    size: u64,
    executable: bool,
    parts: Vec<String>,
}

pub(super) fn valid(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Blob {
    pub(super) fn upload(
        remote: &Store,
        cas: &ContentAddressedStore,
        item: &CachedOutput,
    ) -> Result<Self> {
        ensure!(valid(&item.cas_hash), "invalid local digest");
        let mut file = std::fs::File::open(cas.object_path(&item.cas_hash))?;
        ensure!(file.metadata()?.len() == item.file_size, "size mismatch");
        let mut parts = Vec::new();
        let mut bytes = vec![0; item.file_size.min(PART) as usize];
        let mut remaining = item.file_size;
        let mut whole = Sha256::new();
        loop {
            let n = remaining.min(PART) as usize;
            file.read_exact(&mut bytes[..n])?;
            let hash = Sha256::digest(&bytes[..n]);
            if item.file_size <= PART {
                ensure!(hash == item.cas_hash, "corrupt local object");
            } else {
                whole.update(&bytes[..n]);
                parts.push(hash.clone());
            }
            remote.create("cas", &hash, &bytes[..n])?;
            remaining -= n as u64;
            if remaining == 0 {
                break;
            }
        }
        if !parts.is_empty() {
            ensure!(bytes_to_hex(&whole.finalize()) == item.cas_hash, "bad file");
        }
        Ok(Self {
            digest: item.cas_hash.clone(),
            size: item.file_size,
            executable: item.executable,
            parts,
        })
    }

    pub(super) fn for_output(&self, executable: bool) -> Self {
        Self {
            executable,
            ..self.clone()
        }
    }

    fn check(&self) -> Result<()> {
        ensure!(valid(&self.digest), "invalid digest");
        if self.size <= PART {
            ensure!(self.parts.is_empty(), "unexpected parts");
        } else {
            ensure!(
                self.size.div_ceil(PART) == self.parts.len() as u64
                    && self.parts.iter().all(|h| valid(h)),
                "invalid parts"
            );
        }
        Ok(())
    }

    fn get(remote: &Store, hash: &str, n: u64) -> Result<Vec<u8>> {
        let bytes = remote.get("cas", hash, n)?.context("missing object")?;
        ensure!(
            bytes.len() as u64 == n && Sha256::digest(&bytes) == hash,
            "corrupt remote object"
        );
        Ok(bytes)
    }

    fn install(&self, remote: &Store, cas: &ContentAddressedStore) -> Result<()> {
        let installed = if self.parts.is_empty() {
            cas.store_bytes(&Self::get(remote, &self.digest, self.size)?)?
        } else {
            let (stage, mut file) = Staging::create(cas)?;
            let mut whole = Sha256::new();
            let mut remaining = self.size;
            for hash in &self.parts {
                let data = Self::get(remote, hash, remaining.min(PART))?;
                file.write_all(&data)?;
                whole.update(&data);
                remaining -= data.len() as u64;
            }
            ensure!(bytes_to_hex(&whole.finalize()) == self.digest, "bad file");
            file.flush()?;
            drop(file);
            cas.store_file(&stage.0)?
        };
        ensure!(
            installed.0 == self.digest && installed.1 == self.size,
            "invalid local object"
        );
        Ok(())
    }

    pub(super) fn fetch(
        self,
        remote: &Store,
        cas: &ContentAddressedStore,
        path: PathBuf,
    ) -> Result<CachedOutput> {
        self.check()?;
        let present = std::fs::metadata(cas.object_path(&self.digest))
            .is_ok_and(|m| m.is_file() && m.len() == self.size)
            && cas.verify_object(&self.digest).unwrap_or(false);
        if !present {
            self.install(remote, cas)?;
        }
        Ok(CachedOutput {
            relative_path: path,
            cas_hash: self.digest,
            file_size: self.size,
            executable: self.executable,
        })
    }
}
