// Mitts Build — S3 remote cache
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

#[path = "support/cache_namespace.rs"]
mod cache_ns;
use cache_ns::rust_cache;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;

fn reply(mut stream: TcpStream, missing: bool) -> bool {
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut lines = BufReader::new(&stream).lines();
    let line = lines.next().unwrap().unwrap();
    for header in lines {
        if header.unwrap().is_empty() {
            break;
        }
    }
    let path = line
        .split_whitespace()
        .nth(1)
        .unwrap()
        .split('?')
        .next()
        .unwrap();
    let suffix = path.strip_prefix("/test/mitts/v2/").unwrap();
    let parts: Vec<_> = suffix.split('/').collect();
    let [target, compiler, kind, first, second, third, id] = parts.as_slice() else {
        panic!("unexpected S3 path: {path}");
    };
    assert_eq!(compiler.len(), 64);
    assert!(!target.is_empty());
    assert_eq!(id.len(), 64);
    assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!([*first, *second, *third], [&id[..2], &id[2..4], &id[4..6]]);
    assert!(matches!(*kind, "cas" | "actions"));
    let is_blob = *kind == "cas";
    let (status, body) = if !is_blob {
        ("200 OK",serde_json::json!([id,[{"relative_path":"libitoa.rlib","cas_hash":"0".repeat(64),"file_size":4,"executable":false}]]).to_string())
    } else if missing {
        ("404 Not Found", String::new())
    } else {
        ("200 OK", "junk".into())
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    is_blob
}

fn fallback(missing: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let stop = done.clone();
    let worker = std::thread::spawn(move || {
        let mut blobs = 0;
        while !stop.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((stream, _)) => blobs += usize::from(reply(stream, missing)),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(e) => panic!("{e}"),
            }
        }
        blobs
    });
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::create_dir(dir.join("src")).unwrap();
    for path in ["Cargo.toml", "Cargo.lock", "src/main.rs"] {
        std::fs::copy(
            std::path::Path::new("fixtures/hello-rust").join(path),
            dir.join(path),
        )
        .unwrap();
    }
    let result = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(dir)
        .args(["build", "--locked", "-v"])
        .env("CARGO_HOME", dir.join("home"))
        .env("MITTS_CACHE_DIR", dir.join("cache"))
        .env("MITTS_S3_MODE", "read-only")
        .env("MITTS_S3_REGION", "us-east-1")
        .env("MITTS_S3_BUCKET", "test")
        .env("MITTS_S3_PREFIX", "mitts")
        .env("MITTS_S3_ENDPOINT", format!("http://{addr}"))
        .env("AWS_ACCESS_KEY_ID", "fixture")
        .env("AWS_SECRET_ACCESS_KEY", "fixture")
        .env_remove("AWS_SESSION_TOKEN")
        .env_remove("MITTS_S3_PROFILE")
        .env_remove("MITTS_S3_CA_BUNDLE")
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .output();
    done.store(true, Ordering::Release);
    let blobs = worker.join().unwrap();
    let result = result.unwrap();
    let log = String::from_utf8_lossy(&result.stderr);
    assert!(
        result.status.success() && blobs > 0,
        "requests={blobs} {log}"
    );
    let objects = rust_cache(dir.join("cache")).join("cas");
    assert!(!objects.join("00/00/00").join("0".repeat(64)).exists());
    assert!(!objects.join("0".repeat(64)).exists());
    let run = Command::new(
        dir.join("target/debug")
            .join(format!("hello-rust{}", std::env::consts::EXE_SUFFIX)),
    )
    .output()
    .unwrap();
    assert!(run.status.success());
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim(),
        "Hello from Mitts fixture: 42"
    );
}

#[test]
fn missing_remote_blob_compiles_locally() {
    fallback(true)
}
#[test]
fn corrupt_remote_blob_compiles_locally() {
    fallback(false)
}
