// Mitts Build — cache paths, compatibility and eviction.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use mitts::core::action_cache::{ActionCache, ActionCacheEntry, CachedOutput};
use mitts::core::cache_layout::entries;
use mitts::core::cas::ContentAddressedStore;
use mitts::core::gc::{CacheGc, GcOptions};
use mitts::core::hash::Sha256;
use mitts::core::lock::FileLock;
use std::fs;
use std::path::Path;

fn put(ac: &ActionCache, key: &str, blob: &(String, u64)) {
    ac.put(&ActionCacheEntry {
        action_key: key.into(),
        action_id: "example::bin:app".into(),
        created_at_secs: 1,
        outputs: vec![CachedOutput {
            relative_path: "app".into(),
            cas_hash: blob.0.clone(),
            file_size: blob.1,
            executable: true,
        }],
        stdout: String::new(),
        stderr: String::new(),
        exit_code: 0,
        target_scopes: vec![],
    })
    .unwrap();
}

#[test]
fn shards_are_lazy_and_flat_entries_remain_readable() {
    let tmp = tempfile::tempdir().unwrap();
    let cas = ContentAddressedStore::new(tmp.path().join("cas")).unwrap();
    let ac = ActionCache::new(tmp.path().join("ac")).unwrap();
    let key = format!("0012ef{}", "a".repeat(58));
    let shard = Path::new("00/12/ef");
    assert!(ac.get(&key).unwrap().is_none());
    assert!(!ac.root().join("00").exists());
    assert_eq!(
        ac.lock_path(&key).parent().unwrap(),
        ac.locks_dir().join(shard)
    );
    let input = tmp.path().join("input");
    fs::write(&input, b"abc").unwrap();
    let blob = cas.store_file(&input).unwrap();
    let objects = cas.root().join("objects");
    assert_eq!(
        cas.object_path(&blob.0),
        objects.join("ba/78/16").join(&blob.0)
    );
    put(&ac, &key, &blob);
    assert_eq!(
        ac.entry_path(&key),
        ac.root().join(shard).join(format!("{key}.json"))
    );
    ac.record_manifest_entry(&key, vec![], &key).unwrap();
    assert_eq!(
        ac.manifest_path(&key).parent().unwrap(),
        ac.manifest_dir().join(shard)
    );
    assert_eq!(entries(ac.root()).unwrap().count(), 1);
    fs::rename(cas.object_path(&blob.0), objects.join(&blob.0)).unwrap();
    for p in [ac.entry_path(&key), ac.manifest_path(&key)] {
        let flat = p.ancestors().nth(4).unwrap().join(p.file_name().unwrap());
        fs::rename(&p, flat).unwrap();
    }
    assert!(cas.verify_object(&blob.0).unwrap());
    assert_eq!(ac.get(&key).unwrap().unwrap().action_key, key);
    assert!(ac.get_manifest(&key).unwrap().is_some());
    assert_eq!(cas.store_bytes(b"abc").unwrap(), blob);
    assert_eq!(entries(&objects).unwrap().count(), 1);
    let report = CacheGc::new(&cas, &ac)
        .prune(&GcOptions {
            max_bytes: Some(0),
            max_age: None,
        })
        .unwrap();
    assert_eq!(report.objects_pruned, 1);
    assert!(ac.get(&key).unwrap().is_none());
}

#[test]
fn eviction_removes_both_actions_sharing_an_object_and_keeps_an_active_one() {
    let tmp = tempfile::tempdir().unwrap();
    let cas = ContentAddressedStore::new(tmp.path().join("cas")).unwrap();
    let ac = ActionCache::new(tmp.path().join("ac")).unwrap();
    let shared = cas.store_bytes(b"same executable").unwrap();
    let other = cas.store_bytes(b"unrelated executable").unwrap();
    let a = Sha256::digest(b"source A");
    let b = Sha256::digest(b"source B");
    let c = Sha256::digest(b"source C");
    put(&ac, &a, &shared);
    put(&ac, &b, &shared);
    put(&ac, &c, &other);
    let old = ac.root().join(format!("{b}.json"));
    fs::rename(ac.entry_path(&b), &old).unwrap();
    let _active = FileLock::acquire_exclusive(&ac.lock_path(&c)).unwrap();
    let report = CacheGc::new(&cas, &ac)
        .prune(&GcOptions {
            max_bytes: Some(0),
            max_age: None,
        })
        .unwrap();
    assert_eq!(report.objects_examined, 2);
    assert_eq!(report.objects_pruned, 1);
    assert_eq!(report.bytes_freed, shared.1);
    assert!(!cas.object_path(&shared.0).exists());
    assert!(!ac.entry_path(&a).exists());
    assert!(!old.exists());
    assert!(cas.verify_object(&other.0).unwrap());
    assert!(ac.get(&c).unwrap().is_some());
}

#[test]
fn scan_skips_unrelated_subtrees_and_misplaced_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("objects");
    for sub in ["tmp", "ab/cd/ef", "ab/cd/ef/12", "manifests"] {
        let dir = root.join(sub);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("00".repeat(32)), b"other").unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&root, root.join("00")).unwrap();
    assert_eq!(entries(&root).unwrap().count(), 0);
}
