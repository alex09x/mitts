/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Removing one name of a file without changing the file (issue #340). A workspace file
//! restored from the store may be a hard link to the read-only store object, and its
//! permissions belong to every name: making it writable to delete it would make the store
//! object and every other workspace's copy writable too.
//!
//! Unix needs no write permission on a file to unlink it, so the file is left alone.
//! Windows refuses to delete a read-only name with `DeleteFileW`; std then retries with
//! POSIX delete semantics that ignore the attribute. Where that is unavailable (an older
//! Windows, a file system without it), the attribute is cleared for the delete and put back
//! through a handle opened beforehand, which still reaches the file under its other names.

use std::io;
use std::path::Path;

/// Removes the name `path`; the file's other names keep their permissions.
pub fn remove_file(path: &Path) -> io::Result<()> {
    let first = match std::fs::remove_file(path) {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    #[cfg(windows)]
    if first.kind() == io::ErrorKind::PermissionDenied {
        return remove_read_only(path).map_err(|_| first);
    }
    Err(first)
}

/// Removes `path` and returns whether it is gone.
pub fn removed(path: &Path) -> bool {
    remove_file(path).is_ok()
}

#[cfg(windows)]
fn remove_read_only(path: &Path) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_READ_ATTRIBUTES: u32 = 0x0080;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
    const FILE_SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;

    let original = std::fs::metadata(path)?.permissions();
    if !original.readonly() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let handle = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES)
        .share_mode(FILE_SHARE_ALL)
        .open(path)?;
    let mut writable = original.clone();
    #[allow(clippy::permissions_set_readonly_false)]
    writable.set_readonly(false);
    std::fs::set_permissions(path, writable)?;
    let result = std::fs::remove_file(path);
    // The file lives on under its other names when it was a hard link: give them their
    // attribute back. (With no other name the file is already marked for deletion.)
    let _ = handle.set_permissions(original);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn removing_a_read_only_hard_link_keeps_the_other_name_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let object = dir.path().join("object");
        let link = dir.path().join("link");
        fs::write(&object, b"x").unwrap();
        let mut perms = fs::metadata(&object).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&object, perms).unwrap();
        fs::hard_link(&object, &link).unwrap();
        #[cfg(unix)]
        let mode_before = {
            use std::os::unix::fs::PermissionsExt;
            fs::metadata(&object).unwrap().permissions().mode()
        };

        remove_file(&link).unwrap();

        assert!(!link.exists());
        let after = fs::metadata(&object).unwrap().permissions();
        assert!(after.readonly(), "the other name became writable");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(after.mode(), mode_before);
        }
        let mut perms = after;
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&object, perms).unwrap();
    }

    #[test]
    fn a_read_only_single_file_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("only");
        fs::write(&file, b"x").unwrap();
        let mut perms = fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&file, perms).unwrap();
        assert!(removed(&file));
        assert!(!file.exists());
    }
}
