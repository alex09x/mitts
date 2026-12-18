/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A freshly linked executable: stored, then placed in `target/` as a cache hit places it.
//!
//! It used to be copied into the store and renamed into `target/`, two full copies on a
//! filesystem without reflinks: a test executable of tens of megabytes was kept twice in
//! every target (issue 323). Now the staging file moves into the store (one rename, no
//! bytes copied) and `target/` gets it through [`ContentAddressedStore::restore_object`]:
//! a reflink, or else a read-only link to the sealed object, or with
//! `MITTS_STORE_HARDLINKS=0` a writable copy. The executable is as isolated as one a cache
//! hit restores: the link has no write bits, and an object someone made writable is
//! re-hashed before it is used again.

use crate::core::cas::ContentAddressedStore;
use std::fs;
use std::path::Path;

/// Stores the executable at `staged` and places it at `dest`. `inspect` sees the stored
/// bytes. `None` when it could not be stored: it is then only moved to `dest`.
pub(super) fn store_and_place(
    cas: &ContentAddressedStore,
    staged: &Path,
    dest: &Path,
    roots: &[&Path],
    inspect: impl FnMut(&[u8]),
) -> Option<(String, u64)> {
    let adopted = cas.adopt_file(staged, inspect).ok();
    if let Some(parent) = dest.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Some(adopted) = adopted else {
        place_staged(staged, dest, roots);
        return None;
    };
    if cas.restore_object(&adopted.hash, dest, true).is_ok() {
        if !adopted.moved && staged != dest {
            let _ = fs::remove_file(staged);
        }
    } else if staged.exists() {
        place_staged(staged, dest, roots);
    } else {
        // Moved into the store but not placed (an I/O error): a plain copy of the object.
        let _ = fs::copy(cas.object_path(&adopted.hash), dest);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(dest, fs::Permissions::from_mode(0o755));
        }
    }
    Some((adopted.hash, adopted.size))
}

/// The previous publication path: the staging file itself becomes `dest`.
fn place_staged(staged: &Path, dest: &Path, roots: &[&Path]) {
    if staged != dest && fs::rename(staged, dest).is_err() {
        let _ = crate::core::link_intra_workspace(staged, dest, roots, true);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::core::reflink::StoreHardlinks;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    fn setup(policy: StoreHardlinks) -> (tempfile::TempDir, ContentAddressedStore) {
        let dir = tempfile::tempdir().unwrap();
        let cas = ContentAddressedStore::new(dir.path().join("cas"))
            .unwrap()
            .with_store_hardlinks(policy);
        (dir, cas)
    }

    #[test]
    fn one_copy_on_disk_and_a_read_only_executable_in_target() {
        let (dir, cas) = setup(StoreHardlinks::Always);
        let staged = dir.path().join("staging/test-bin");
        let dest = dir.path().join("target/debug/deps/test-bin");
        fs::create_dir_all(staged.parent().unwrap()).unwrap();
        fs::write(&staged, b"\x7fELF test executable").unwrap();
        let (hash, size) = store_and_place(&cas, &staged, &dest, &[], |_| {}).unwrap();
        assert_eq!(size, 20);
        assert!(!staged.exists());
        let placed = fs::metadata(&dest).unwrap();
        let object = fs::metadata(cas.object_path(&hash)).unwrap();
        assert_eq!(placed.ino(), object.ino(), "one inode, not two copies");
        assert_eq!(placed.permissions().mode() & 0o777, 0o555);
        assert_eq!(fs::read(&dest).unwrap(), b"\x7fELF test executable");
    }

    #[test]
    fn without_store_links_target_gets_its_own_writable_copy() {
        let (dir, cas) = setup(StoreHardlinks::Never);
        let staged = dir.path().join("test-bin");
        let dest = dir.path().join("deps/test-bin");
        fs::write(&staged, b"bytes").unwrap();
        let (hash, _) = store_and_place(&cas, &staged, &dest, &[], |_| {}).unwrap();
        let placed = fs::metadata(&dest).unwrap();
        // A copy (or a reflink, where the filesystem has them): never the store's inode.
        assert_ne!(
            placed.ino(),
            fs::metadata(cas.object_path(&hash)).unwrap().ino()
        );
        assert_eq!(placed.permissions().mode() & 0o777, 0o755);
        // Writing to it leaves the store object as it was.
        fs::write(&dest, b"changed").unwrap();
        assert!(cas.verify_object(&hash).unwrap());
    }

    #[test]
    fn a_staging_file_already_at_its_destination_is_placed_once() {
        let (dir, cas) = setup(StoreHardlinks::Always);
        let dest = dir.path().join("deps/test-bin");
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&dest, b"in place").unwrap();
        let (hash, _) = store_and_place(&cas, &dest, &dest, &[], |_| {}).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"in place");
        assert_eq!(
            fs::metadata(&dest).unwrap().ino(),
            fs::metadata(cas.object_path(&hash)).unwrap().ino()
        );
    }
}
