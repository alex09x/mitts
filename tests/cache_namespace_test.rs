// Mitts Build — local artifact namespaces and a shared GC budget.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use mitts::adapter::rust::RustAdapter;
use mitts::core::hash::Sha256;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn run(root: &Path, args: &[&str]) -> String {
    let result = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(root)
        .env("MITTS_CACHE_DIR", root.join("cache"))
        .env("MITTS_S3_MODE", "off")
        .env("MITTS_FAST_LOCK", "0")
        .env("MITTS_SHARE_WORKSPACE_CRATES", "1")
        .env_remove("CARGO_BUILD_TARGET")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .args(args)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&[result.stdout, result.stderr].concat()).into_owned();
    assert!(result.status.success(), "{log}");
    log
}

fn leaf(root: &Path, hash: &str) -> PathBuf {
    root.join(&hash[0..2])
        .join(&hash[2..4])
        .join(&hash[4..6])
        .join(hash)
}

#[test]
fn rust_stores_both_halves_under_the_target_and_toolchain() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='scoped'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn value() -> u32 {42}\n").unwrap();
    let tc = RustAdapter::detect_toolchain().unwrap();
    let base = root
        .join("cache/v2")
        .join(tc.target_triple.unwrap())
        .join(Sha256::digest(tc.version.as_bytes()));
    run(root, &["build"]);
    let actions = base.join("actions");
    let entries: Vec<_> = mitts::core::cache_layout::entries(&actions)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert!(!entries.is_empty());
    for path in entries {
        let e: mitts::core::action_cache::ActionCacheEntry =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            path,
            leaf(&actions, &Sha256::digest(e.action_key.as_bytes()))
        );
        assert!(!e.outputs.is_empty());
        for out in e.outputs {
            let blob = leaf(&base.join("cas"), &out.cas_hash);
            assert_eq!(Sha256::digest_file(&blob).unwrap(), out.cas_hash);
        }
    }
    assert!(!root.join("cache/ac").exists());
    assert!(!root.join("cache/cas").exists());
    let other = base.parent().unwrap().join("a".repeat(64));
    fs::rename(&base, &other).unwrap();
    fs::remove_dir_all(root.join("target")).unwrap();
    run(root, &["build"]);
    assert!(actions.is_dir());
    assert!(other.join("actions").is_dir());
}

#[test]
fn gc_uses_one_limit_and_evicts_only_the_matching_namespace() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let digest = Sha256::digest(b"same");
    let key = Sha256::digest(b"example");
    let mut pairs = Vec::new();
    for (i, target) in ["aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu"]
        .iter()
        .enumerate()
    {
        let dir = root.join("cache/v2").join(target).join("a".repeat(64));
        let blob = leaf(&dir.join("cas"), &digest);
        let action = leaf(&dir.join("actions"), &Sha256::digest(key.as_bytes()));
        fs::create_dir_all(blob.parent().unwrap()).unwrap();
        fs::create_dir_all(action.parent().unwrap()).unwrap();
        fs::write(&blob, b"same").unwrap();
        fs::File::options()
            .write(true)
            .open(&blob)
            .unwrap()
            .set_modified(
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(1000000 + i as u64 * 10),
            )
            .unwrap();
        let entry = serde_json::json!({
            "action_key": key, "action_id": "example", "created_at_secs": 1,
            "exit_code": 0, "stdout": "", "stderr": "",
            "outputs":[{"relative_path":"lib.rlib","cas_hash":digest,"file_size":4,"executable":false}]
        });
        fs::write(&action, entry.to_string()).unwrap();
        pairs.push((blob, action));
    }
    run(root, &["gc", "--max-bytes", "4"]);
    assert!(!pairs[0].0.exists() && !pairs[0].1.exists());
    assert!(pairs[1].0.is_file() && pairs[1].1.is_file());
}

#[test]
fn first_idle_build_removes_pre_v2_artifacts_even_without_quota_gc() {
    use mitts::core::{cache_namespace::*, gc::CacheLease, ContentAddressedStore};
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    let legacy = ContentAddressedStore::new(cache.join("cas")).unwrap();
    let scope = Namespace::for_version("x86_64-unknown-linux-gnu", "test");
    let active = scope.open(&cache, ActionNames::HashKey).unwrap();
    let (hash, _) = active.cas.store_bytes(b"good").unwrap();
    let (old, _) = legacy.store_bytes(b"old!").unwrap();
    fs::create_dir(tmp.path().join("src")).unwrap();
    fs::write(
        tmp.path().join("Cargo.toml"),
        "[package]\nname='upgrade'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    fs::write(tmp.path().join("src/lib.rs"), "pub fn x() {}").unwrap();
    let source = cache.join("sources/keep");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, "keep").unwrap();
    let unrelated = cache.join("cas/objects/README");
    fs::write(&unrelated, "not a cache entry").unwrap();
    let unrelated_alias = cache.join("cas/artifacts/keep");
    fs::create_dir_all(unrelated_alias.parent().unwrap()).unwrap();
    fs::write(&unrelated_alias, "keep").unwrap();
    let ac = mitts::core::ActionCache::new(cache.join("ac")).unwrap();
    let key = Sha256::digest(b"missing object");
    let record = ac.entry_path(&key);
    fs::create_dir_all(record.parent().unwrap()).unwrap();
    fs::write(
        &record,
        serde_json::json!({
            "action_key": key,"action_id":"old","created_at_secs":0,
            "outputs":[], "stdout":"","stderr":"","exit_code":0
        })
        .to_string(),
    )
    .unwrap();
    ac.record_manifest_entry(&key, vec![], &key).unwrap();
    let directives = leaf(&cache.join("cas/metadata"), &key).with_extension("toml");
    fs::create_dir_all(directives.parent().unwrap()).unwrap();
    fs::write(&directives, "cfgs = []").unwrap();
    let build = || {
        let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .current_dir(tmp.path())
            .args(["build", "--offline"])
            .env("MITTS_CACHE_DIR", &cache)
            .env("MITTS_CACHE_MAX_BYTES", "off")
            .env("MITTS_S3_MODE", "off")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    let lease = CacheLease::acquire_for_cas_root(active.cas.root());
    build();
    assert!(legacy.has_object(&old) && record.is_file());
    drop(lease);
    let lock = mitts::core::FileLock::acquire_exclusive(&ac.lock_path(&key)).unwrap();
    build();
    assert!(legacy.has_object(&old) && record.is_file());
    drop(lock);
    build();
    assert!(!legacy.has_object(&old));
    assert!(!directives.exists());
    assert!(!record.exists() && !ac.manifest_path(&key).exists());
    assert!(unrelated.exists() && unrelated_alias.exists());
    assert!(active.cas.has_object(&hash));
    assert_eq!(fs::read_to_string(source).unwrap(), "keep");
    assert!(!run(tmp.path(), &["gc", "--help"]).contains("--legacy"));
}

#[test]
fn automatic_retirement_preserves_private_and_unrecognized_data() {
    use mitts::core::{cache_retire, ActionCache, ContentAddressedStore};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for name in ["cache", "target/debug/.mitts-store"] {
        let base = root.join(name);
        let cas = ContentAddressedStore::new(base.join("cas")).unwrap();
        let ac = ActionCache::new(base.join("ac")).unwrap();
        let (digest, _) = cas.store_bytes(b"artifact").unwrap();
        let alias = cas.named_artifact_path("test", &digest, "rlib").unwrap();
        let checkout = base.join("published");
        fs::hard_link(&alias, &checkout).unwrap();
        let old = ac.lock_path(&digest);
        drop(mitts::core::FileLock::acquire_exclusive(&old).unwrap());
        fs::write(base.join(".gc.lock"), "").unwrap();
        let run = base.join("cas/build_scripts").join(&digest).join(&digest);
        fs::create_dir_all(&run).unwrap();
        fs::write(run.join("meta.toml"), "").unwrap();
        let unrelated = base.join("notes");
        fs::write(&unrelated, "untouched").unwrap();
        cache_retire::before_build(Some(&base));
        let private = name != "cache";
        for dir in ["cas", "ac", "locks"] {
            assert_eq!(base.join(dir).exists(), private, "{dir}");
        }
        assert_eq!(fs::read(checkout).unwrap(), b"artifact");
        assert_eq!(fs::read(unrelated).unwrap(), b"untouched");
    }
}

#[cfg(unix)]
#[test]
fn automatic_retirement_never_traverses_links() {
    use mitts::core::{cache_retire, ActionCache, ContentAddressedStore};
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let cas = ContentAddressedStore::new(base.join("cas")).unwrap();
    let _ac = ActionCache::new(base.join("ac")).unwrap();
    fs::write(base.join(".gc.lock"), "").unwrap();
    let keep = base.join("keep");
    fs::create_dir_all(&keep).unwrap();
    fs::write(keep.join(".owner.lock"), "").unwrap();
    let file = keep.join(Sha256::digest(b"safe"));
    fs::write(&file, "safe").unwrap();
    std::os::unix::fs::symlink(&keep, cas.root().join("tmp/deps-42")).unwrap();
    std::os::unix::fs::symlink(&keep, base.join("ac/ws_leak")).unwrap();
    cache_retire::before_build(Some(base));
    assert_eq!(fs::read(file).unwrap(), b"safe");
}

#[test]
fn namespace_components_never_escape_the_cache() {
    use mitts::core::cache_namespace::Namespace;
    for target in ["..", ".", "a/b", "/bad", r"C:\tmp\spec.json"] {
        assert!(Namespace::new(target, &"a".repeat(64)).is_err());
        assert!(Namespace::for_version(target, "v")
            .prefix()
            .starts_with("v2/custom-"));
    }
    assert!(Namespace::new("aarch64-apple-darwin", "../x").is_err());
}

#[cfg(unix)]
#[test]
fn a_symlink_is_not_a_namespace() {
    use mitts::core::cache_namespace::{self, ActionNames, Namespace};
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    let outside = tmp.path().join("keep");
    fs::create_dir_all(cache.join("v2")).unwrap();
    let ns = Namespace::for_version("x86_64-unknown-linux-gnu", "test");
    fs::create_dir_all(outside.join("a".repeat(64))).unwrap();
    std::os::unix::fs::symlink(&outside, cache.join("v2/x86_64-unknown-linux-gnu")).unwrap();
    assert!(cache_namespace::list(&cache).unwrap().is_empty());
    assert!(ns.open(&cache, ActionNames::HashKey).is_err());
    run(tmp.path(), &["gc", "--max-bytes", "0"]);
    assert!(outside.join("a".repeat(64)).is_dir());
}

#[test]
fn cross_build_keeps_the_proc_macro_in_the_host_partition() {
    use mitts::core::cache_namespace::Namespace;
    let tc = RustAdapter::detect_toolchain().unwrap();
    let host = tc.target_triple.as_deref().unwrap();
    let target = "aarch64-unknown-linux-gnu";
    if host == target {
        return;
    }
    let dir = Command::new("rustc")
        .args(["--print", "target-libdir", "--target", target])
        .output()
        .unwrap();
    if !dir.status.success() || !Path::new(String::from_utf8_lossy(&dir.stdout).trim()).is_dir() {
        eprintln!("skipped, target {target} unavailable");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir_all(root.join("helper/src")).unwrap();
    fs::write(root.join("Cargo.toml"), "[package]\nname='scoped'\nversion='0.1.0'\nedition='2021'\n[dependencies]\nhelper={path='helper'}\n").unwrap();
    fs::write(
        root.join("helper/Cargo.toml"),
        "[package]\nname='helper'\nversion='0.1.0'\nedition='2021'\n[lib]\nproc-macro=true\n",
    )
    .unwrap();
    fs::write(root.join("helper/src/lib.rs"), "extern crate proc_macro; use proc_macro::TokenStream; #[proc_macro] pub fn identity(t:TokenStream)->TokenStream{t}").unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "helper::identity!(pub fn x()->u32{42});",
    )
    .unwrap();
    let build = ["build", "--lib", "--target", target];
    run(root, &build);
    for (triple, expected, other) in [(host, "helper@", "scoped@"), (target, "scoped@", "helper@")]
    {
        let actions = Namespace::for_version(triple, &tc.version)
            .path(&root.join("cache"))
            .join("actions");
        let ids: Vec<_> = mitts::core::cache_layout::entries(actions)
            .unwrap()
            .map(|p| {
                let entry: mitts::core::action_cache::ActionCacheEntry =
                    serde_json::from_slice(&fs::read(p.unwrap().path()).unwrap()).unwrap();
                entry.action_id
            })
            .collect();
        assert!(
            ids.iter().any(|s| s.contains(expected)),
            "{triple}: {ids:?}"
        );
        assert!(!ids.iter().any(|s| s.contains(other)), "{triple}: {ids:?}");
    }
    fs::remove_dir_all(root.join("target")).unwrap();
    run(root, &build);
}
