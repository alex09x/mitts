/*
 * Mitts Link — publish matching PE and PDB outputs
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub(super) fn pair(exe: &Path, image: &[u8], pdb: &Path, debug: &[u8]) -> Result<()> {
    let previous = backup(pdb).map_err(|e| format!("{}: {e}", pdb.display()))?;
    if let Err(error) = crate::publish(pdb, &[debug], 0o644, true) {
        if let Some(path) = previous {
            if let Err(cleanup) = fs::remove_file(&path) {
                return Err(format!(
                    "{}: {error}; failed to remove backup {}: {cleanup}",
                    pdb.display(),
                    path.display()
                ));
            }
        }
        return Err(format!("{}: {error}", pdb.display()));
    }
    if let Err(error) = crate::publish(exe, &[image], 0o755, true) {
        let restored = match previous {
            Some(path) => fs::rename(path, pdb),
            None => fs::remove_file(pdb),
        };
        return match restored {
            Ok(()) => Err(format!("{}: {error}", exe.display())),
            Err(restore) => Err(format!(
                "{}: {error}; failed to restore {}: {restore}",
                exe.display(),
                pdb.display()
            )),
        };
    }
    if let Some(path) = previous {
        fs::remove_file(&path).map_err(|e| {
            format!(
                "outputs published but {} could not be removed: {e}",
                path.display()
            )
        })?;
    }
    Ok(())
}

fn backup(path: &Path) -> io::Result<Option<PathBuf>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.file_type().is_file() {
        return Err(io::Error::other("existing PDB is not a regular file"));
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    for _ in 0..100 {
        let candidate = path.with_file_name(format!(
            ".mitts-link-pdb-{}-{}.bak",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::hard_link(path, &candidate) {
            Ok(()) => return Ok(Some(candidate)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => {}
        }
        let mut dest = match fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&candidate)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let copy = fs::File::open(path)
            .and_then(|mut source| io::copy(&mut source, &mut dest))
            .map(|_| ());
        drop(dest);
        let copied = copy.and_then(|()| fs::set_permissions(&candidate, metadata.permissions()));
        if let Err(error) = copied {
            let _ = fs::remove_file(&candidate);
            return Err(error);
        }
        return Ok(Some(candidate));
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not reserve PDB backup",
    ))
}
