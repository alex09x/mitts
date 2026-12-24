/*
 * Mitts Build — tests for the versions that can answer a requirement
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::super::super::registry_config::{RegistryConfig, CRATES_IO_LOCK_SOURCE};
use super::super::super::sparse_index::SparseIndexClient;
use super::*;

/// A version with `rust-version`, if any.
type Version<'a> = (&'a str, Option<&'a str>);

struct Published<'a> {
    versions: &'a [Version<'a>],
    yanked: &'a [&'a str],
    locked: &'a [&'a str],
    members: &'a [Release],
}

const NONE: Published<'_> = Published {
    versions: &[],
    yanked: &[],
    locked: &[],
    members: &[],
};

/// The versions of `kit` that answer `req`, in order.
fn order(published: Published<'_>, req: &str) -> Vec<String> {
    let temp = tempfile::tempdir().unwrap();
    let key = (CRATES_IO_LOCK_SOURCE.to_string(), "kit".to_string());
    let client = SparseIndexClient::for_cache_dir(Some(temp.path()));
    let resolver = NativeResolver::with_client(client.unwrap());
    let locked = published.locked.iter().map(|v| v.to_string()).collect();
    *resolver.preferred.lock().unwrap() = HashMap::from([(key.clone(), locked)]);
    *resolver.rust_versions.lock().unwrap() = published.members.to_vec();
    let config = RegistryConfig::default();
    let mut local = LocalPackages::new(Some(temp.path()), config, HashMap::new());
    let mut packages = Packages::new(&resolver, &mut local, &[], true);
    let shared = Rc::new(key.clone());
    let ids = published.versions.iter().map(|(version, rust)| {
        let entry = SparseIndexEntry {
            rust_version: rust.map(str::to_string),
            yanked: published.yanked.contains(version),
            ..SparseIndexEntry::unpublished("kit", version)
        };
        packages.list(&shared, entry, None)
    });
    let ids = ids.collect();
    packages.published.insert(key.clone(), Ok(ids));
    let found = packages.candidates(&(key, req.to_string())).unwrap();
    let version = |id: &Id| packages.get(*id).entry.vers.clone();
    found.iter().map(version).collect()
}

#[test]
fn the_highest_version_comes_first_and_a_locked_one_before_it() {
    let versions = [
        ("0.10.0-rc.19", None),
        ("0.10.0", None),
        ("0.9.9", None),
        ("0.10.2", None),
        ("not a version", None),
    ];
    let published = Published {
        versions: &versions,
        ..NONE
    };
    let all = ["0.10.2", "0.10.0", "0.10.0-rc.19"];
    assert_eq!(order(published, "0.10.0-rc.19"), all);
    let locked = Published {
        versions: &versions,
        locked: &["0.10.0"],
        ..NONE
    };
    let all = ["0.10.0", "0.10.2", "0.10.0-rc.19"];
    assert_eq!(order(locked, "0.10.0-rc.19"), all);
    let locked = Published {
        versions: &versions,
        locked: &["0.10.0"],
        ..NONE
    };
    // One that the requirement does not take any more is not kept.
    assert_eq!(order(locked, "=0.9.9"), ["0.9.9"]);
}

#[test]
fn a_yanked_version_is_there_only_when_it_is_locked() {
    let versions = [("1.0.1", None), ("1.0.0", None)];
    let published = Published {
        versions: &versions,
        yanked: &["1.0.1"],
        ..NONE
    };
    assert_eq!(order(published, "1"), ["1.0.0"]);
    let locked = Published {
        versions: &versions,
        yanked: &["1.0.1"],
        locked: &["1.0.1"],
        ..NONE
    };
    assert_eq!(order(locked, "1"), ["1.0.1", "1.0.0"]);
}

#[test]
fn versions_that_suit_more_members_come_first() {
    let versions = [("1.0.0", Some("1.70")), ("1.1.0", Some("1.90"))];
    let with = |members: &[Release]| {
        let published = Published {
            versions: &versions,
            members,
            ..NONE
        };
        order(published, "1").join(" ")
    };
    let (old, middle, new) = ((1, 60, 0), (1, 80, 0), (1, 95, 0));
    assert_eq!(with(&[]), "1.1.0 1.0.0");
    assert_eq!(with(&[middle]), "1.0.0 1.1.0");
    // Nothing suits the only member.
    assert_eq!(with(&[old]), "1.1.0 1.0.0");
    // Bevy's members name four versions of Rust, and nothing suits the oldest of them.
    assert_eq!(with(&[old, middle, new]), "1.0.0 1.1.0");
    assert_eq!(with(&[old, new, new]), "1.1.0 1.0.0");
}
