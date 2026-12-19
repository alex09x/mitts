/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue #340: a workspace file restored as a hard link to a read-only store object, and
//! the alias linked to it, share the object's permissions. Cleaning the target (a single
//! file, or a whole directory) must remove those names without making the store object
//! writable (Windows: clearing its read-only attribute; unix: `chmod 0644`).

use mitts::adapter::rust::build_script_cas::remove_dir_all_readonly_safe;
use mitts::core::reflink::{link_intra_workspace, restore_store_object, StoreHardlinks};
use std::fs;
use std::path::Path;

fn read_only_object(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"store bytes").unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(path, perms).unwrap();
}

fn assert_object_untouched(object: &Path) {
    let meta = fs::metadata(object).expect("the store object must survive");
    assert!(
        meta.permissions().readonly(),
        "the store object became writable"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(meta.permissions().mode() & 0o777, 0o555);
    }
    assert_eq!(fs::read(object).unwrap(), b"store bytes");
}

fn make_writable(path: &Path) {
    let mut perms = fs::metadata(path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    fs::set_permissions(path, perms).unwrap();
}

#[test]
fn removing_linked_target_files_leaves_the_store_object_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let object = dir.path().join("cache/objects/ab/cdef");
    read_only_object(&object);
    let target = dir.path().join("target");
    let hashed = target.join("debug/deps/app-0123.exe");
    let alias = target.join("debug/app.exe");

    restore_store_object(&object, &hashed, true, StoreHardlinks::Always).unwrap();
    link_intra_workspace(&hashed, &alias, &[&target], true).unwrap();
    assert!(mitts::core::file_id::same_file(&object, &hashed));
    assert!(mitts::core::file_id::same_file(&object, &alias));
    assert_object_untouched(&object);

    assert!(mitts::core::unlink::removed(&alias));
    assert!(!alias.exists());
    assert_object_untouched(&object);

    remove_dir_all_readonly_safe(&target).unwrap();
    assert!(!target.exists());
    assert_object_untouched(&object);

    make_writable(&object);
}
