// Mitts Build — CMake cache exchange through a loopback S3 fixture.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::Server;
use std::fs;
use std::path::Path;
use std::process::Command;

fn fixture(dir: &Path, value: u32) {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("CMakeLists.txt"),
        "cmake_minimum_required(VERSION 3.16)\nproject(s3 CXX)\n\
         add_library(lib STATIC lib.cpp)\nadd_library(shared SHARED shared.cpp)\n\
         add_executable(app main.cpp)\ntarget_link_libraries(app PRIVATE lib shared)\n",
    )
    .unwrap();
    fs::write(dir.join("value.h"), format!("#define VALUE {value}\n")).unwrap();
    fs::write(
        dir.join("lib.cpp"),
        "#include \"value.h\"\nint val() {return VALUE;}\n",
    )
    .unwrap();
    fs::write(dir.join("shared.cpp"), "int add(){return 2;}\n").unwrap();
    fs::write(
        dir.join("main.cpp"),
        "int val(); int add(); int main(){return val()+add();}\n",
    )
    .unwrap();
}

fn available() -> bool {
    ["cmake", "g++"].iter().all(|tool| {
        Command::new(tool)
            .arg("--version")
            .output()
            .is_ok_and(|r| r.status.success())
    })
}

fn build(
    server: &Server,
    dir: &Path,
    cache: &str,
    mode: &str,
    flags: &[&str],
    code: i32,
) -> String {
    let result = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(dir)
        .args(["cmake", "build", "-j4", "-v"])
        .args(flags)
        .env("MITTS_CACHE_DIR", dir.parent().unwrap().join(cache))
        .env("MITTS_S3_MODE", mode)
        .env("MITTS_S3_BUCKET", "test")
        .env("MITTS_S3_REGION", "us-west-1")
        .env("MITTS_S3_PREFIX", "team/cxx")
        .env("MITTS_S3_ENDPOINT", &server.endpoint)
        .env("AWS_ACCESS_KEY_ID", "fixture-id")
        .env("AWS_SECRET_ACCESS_KEY", "fixture-secret")
        .env_remove("AWS_SESSION_TOKEN")
        .env_remove("MITTS_S3_CA_BUNDLE")
        .env_remove("MITTS_S3_PROFILE")
        .env("CXX", "g++")
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&[result.stdout, result.stderr].concat()).into_owned();
    for private in ["fixture-secret", "fixture-id", "X-Amz-Signature"] {
        assert!(!log.contains(private));
    }
    assert!(result.status.success(), "{log}");
    let status = Command::new(dir.join("build/app")).status().unwrap();
    assert_eq!(status.code(), Some(code), "{log}");
    log
}

fn clear(dir: &Path) {
    fs::remove_dir_all(dir.join("build")).unwrap();
}

#[test]
fn all_local_outputs_reach_s3_and_restore_in_an_empty_store() {
    if !available() {
        return;
    }
    let server = Server::start();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("src");
    fixture(&dir, 40);
    build(&server, &dir, "one", "write-only", &[], 42);
    let root = tmp.path().join("one");
    let stores = mitts::core::cache_namespace::list(&root).unwrap();
    assert!(stores.len() >= 2);
    let files = stores
        .iter()
        .flat_map(|ns| mitts::core::cache_layout::entries(ns.path(&root).join("cas")).unwrap())
        .map(|e| e.unwrap().path())
        .collect::<Vec<_>>();
    // Three objects, three depfiles, static and shared libraries and the executable.
    assert!(files.len() >= 9, "{files:?}");
    {
        let mut bucket = server.bucket.lock().unwrap();
        assert!(bucket.requests.iter().all(|r| r.starts_with("PUT ")));
        for file in files {
            let suffix = file.strip_prefix(&root).unwrap().to_str().unwrap();
            assert!(
                bucket.objects.iter().any(|(key, bytes)| {
                    key.ends_with(&format!("/team/cxx/{suffix}"))
                        && *bytes == fs::read(&file).unwrap()
                }),
                "missing {suffix}"
            );
        }
        for ns in stores {
            for file in mitts::core::cache_layout::entries(ns.path(&root).join("actions")).unwrap()
            {
                let path = file.unwrap().path();
                let rel = path.strip_prefix(&root).unwrap().to_str().unwrap();
                assert!(
                    bucket
                        .objects
                        .keys()
                        .any(|k| k.ends_with(&format!("/team/cxx/{rel}"))),
                    "missing {rel}"
                );
            }
        }
        bucket.requests.clear();
    }
    clear(&dir);
    let log = build(&server, &dir, "two", "read-only", &[], 42);
    assert!(log.contains("(0 ran, 6 from cache"), "{log}");
    assert!(dir.join("build/CMakeFiles/lib.dir/lib.cpp.o.d").is_file());
    {
        let mut bucket = server.bucket.lock().unwrap();
        assert!(!bucket.requests.is_empty());
        assert!(bucket.requests.iter().all(|r| r.starts_with("GET ")));
        bucket.requests.clear();
    }
    clear(&dir);
    let offline = build(&server, &dir, "two", "off", &[], 42);
    assert!(offline.contains("(0 ran, 6 from cache"), "{offline}");
    clear(&dir);
    build(&server, &dir, "three", "read-write", &["--no-cache"], 42);
    assert!(server.bucket.lock().unwrap().requests.is_empty());
    clear(&dir);
    fixture(&dir, 61);
    build(&server, &dir, "four", "read-only", &[], 63);
    clear(&dir);
    fixture(&dir, 40);
    fs::write(
        dir.join("lib.cpp"),
        "#include \"value.h\"\nint val(){return VALUE+OFFSET;}\n",
    )
    .unwrap();
    for (cache, mode, offset) in [("five", "write-only", 2), ("six", "read-only", 7)] {
        let flags = format!("-DCMAKE_CXX_FLAGS=-DOFFSET={offset}");
        build(&server, &dir, cache, mode, &["--", &flags], 42 + offset);
        clear(&dir);
    }
}

#[test]
fn portable_compile_crosses_checkouts_and_keeps_depfiles_local() {
    if !available() {
        return;
    }
    let server = Server::start();
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("producer");
    let b = tmp.path().join("consumer");
    fixture(&a, 40);
    fixture(&b, 40);
    build(&server, &a, "one", "read-write", &["--portable"], 42);
    let hit = build(&server, &b, "two", "read-only", &["--portable"], 42);
    assert!(hit.contains("lib.cpp.o (portable)"), "{hit}");
    let deps = fs::read_to_string(b.join("build/CMakeFiles/lib.dir/lib.cpp.o.d")).unwrap();
    assert!(deps.contains("consumer/value.h") && !deps.contains("producer/"));
}

#[test]
fn enabling_writes_seeds_a_warm_store_and_single_pass_round_trips() {
    if !available() {
        return;
    }
    let server = Server::start();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("src");
    fixture(&dir, 40);
    let flags = ["--single-pass"];
    build(&server, &dir, "one", "off", &flags, 42);
    assert!(server.bucket.lock().unwrap().objects.is_empty());
    build(&server, &dir, "one", "write-only", &flags, 42);
    clear(&dir);
    let log = build(&server, &dir, "two", "read-only", &flags, 42);
    assert!(log.contains("(0 ran, 6 from cache"), "{log}");
}

#[test]
fn invalid_records_and_corrupt_blobs_fall_back_to_local_compilation() {
    if !available() {
        return;
    }
    let server = Server::start();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("src");
    fixture(&dir, 40);
    let flags = ["--single-pass"];
    build(&server, &dir, "writer", "write-only", &flags, 42);
    let original = server.bucket.lock().unwrap().objects.clone();
    for bad in ["key", "shape", "size", "digest", "missing", "bytes", "path"] {
        {
            let mut bucket = server.bucket.lock().unwrap();
            bucket.objects.clone_from(&original);
            if bad == "missing" {
                bucket.objects.retain(|k, _| !k.contains("/cas/"));
            }
            for (name, data) in &mut bucket.objects {
                if bad == "bytes" && name.contains("/cas/") {
                    if let Some(b) = data.first_mut() {
                        *b ^= 1;
                    }
                }
                if !name.contains("/actions/") {
                    continue;
                }
                let mut record: serde_json::Value = serde_json::from_slice(data).unwrap();
                match bad {
                    "key" => record["action"] = "f".repeat(64).into(),
                    "shape" => record["outputs"] = serde_json::json!([]),
                    "size" => record["outputs"][0]["size"] = 1.into(),
                    "digest" => record["outputs"][0]["digest"] = "../escape".into(),
                    "path" => record["outputs"][0]["path"] = "../escape".into(),
                    _ => {}
                }
                *data = serde_json::to_vec(&record).unwrap();
            }
        }
        clear(&dir);
        let log = build(&server, &dir, bad, "read-only", &flags, 42);
        assert!(log.contains("(6 ran, 0 from cache"), "{bad}: {log}");
        assert!(!dir.join("escape").exists());
    }
}

#[test]
fn a_failed_upload_never_publishes_the_action_and_retries_on_a_warm_build() {
    if !available() {
        return;
    }
    let server = Server::start();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("src");
    fixture(&dir, 40);
    server.bucket.lock().unwrap().fail_blobs = true;
    let log = build(&server, &dir, "local", "write-only", &[], 42);
    assert!(log.contains("HTTP 403"), "{log}");
    {
        let mut bucket = server.bucket.lock().unwrap();
        assert!(bucket.requests.iter().all(|s| !s.contains("/actions/")));
        bucket.fail_blobs = false;
    }
    build(&server, &dir, "local", "write-only", &[], 42);
    clear(&dir);
    let log = build(&server, &dir, "empty", "read-only", &[], 42);
    assert!(log.contains("(0 ran, 6 from cache"), "{log}");
}

#[test]
fn large_outputs_round_trip_in_ordered_parts() {
    if !available() {
        return;
    }
    let server = Server::start();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("src");
    fixture(&dir, 40);
    fs::write(
        dir.join("lib.cpp"),
        "unsigned char payload[9*1024*1024] = {40}; int val(){return payload[0];}\n",
    )
    .unwrap();
    let flags = ["--single-pass"];
    build(&server, &dir, "w", "write-only", &flags, 42);
    let app = dir.join("build/app");
    let bytes = fs::read(&app).unwrap();
    assert!(bytes.len() > 8 << 20);
    assert!(server
        .bucket
        .lock()
        .unwrap()
        .objects
        .values()
        .any(|v| v.len() == 8 << 20));
    clear(&dir);
    let log = build(&server, &dir, "r", "read-only", &flags, 42);
    assert!(log.contains("(0 ran, 6 from cache"), "{log}");
    assert!(fs::read(app).unwrap() == bytes);
    let root = tmp.path().join("r");
    for ns in mitts::core::cache_namespace::list(&root).unwrap() {
        assert_eq!(
            ns.path(&root).join("cas/tmp").read_dir().unwrap().count(),
            0
        );
    }
}
