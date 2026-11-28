/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue 223: `--features sel/mcp` turns on an optional build-dependency of a git package
//! that `Cargo.lock` does not hold (Cargo locks optional dependencies of non-members only for
//! the features the workspace turns on). Cargo resolves it in memory for the build and leaves
//! the lock alone; Mitts failed with "Active build-dependency 'helper' ... was not resolved".

#![cfg(unix)]

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn crate_archive(name: &str, version: &str, body: &str) -> (Vec<u8>, String) {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    {
        let mut tar = tar::Builder::new(&mut gz);
        let mut add = |path: String, data: &str| {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            tar.append_data(&mut h, path, data.as_bytes()).unwrap();
        };
        add(
            format!("{name}-{version}/Cargo.toml"),
            &format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2021\"\n"),
        );
        add(format!("{name}-{version}/src/lib.rs"), body);
        tar.finish().unwrap();
    }
    let bytes = gz.finish().unwrap();
    let sum = format!("{:x}", Sha256::digest(&bytes));
    (bytes, sum)
}

/// A crates.io stand-in holding `helper` 1.0.0; returns its base URL.
fn registry() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let (bytes, sum) = crate_archive("helper", "1.0.0", "pub fn seven() -> u32 { 7 }\n");
    let mut routes: HashMap<String, Vec<u8>> = HashMap::new();
    routes.insert(
        "/index/he/lp/helper".to_string(),
        format!("{{\"name\":\"helper\",\"vers\":\"1.0.0\",\"deps\":[],\"cksum\":\"{sum}\",\"features\":{{}},\"yanked\":false}}\n").into_bytes(),
    );
    routes.insert("/helper/helper-1.0.0.crate".to_string(), bytes);
    routes.insert(
        "/index/config.json".to_string(),
        format!("{{\"dl\":\"{base}\",\"api\":\"{base}\"}}").into_bytes(),
    );
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
            let (status, body) = match routes.get(&path) {
                Some(b) => ("200 OK", b.clone()),
                None => ("404 Not Found", Vec::new()),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(&body);
        }
    });
    base
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

#[test]
fn a_command_line_feature_needing_a_package_the_lock_lacks_builds_and_leaves_the_lock() {
    let base = registry();
    let temp = TempDir::new().unwrap();
    // As in slint: `sel/mcp` -> `testing/mcp` -> the optional build-dependency `helper`.
    let repo = temp.path().join("repo");
    write(
        &repo.join("Cargo.toml"),
        "[workspace]\nmembers = [\"sel\", \"testing\"]\nresolver = \"2\"\n",
    );
    write(
        &repo.join("sel/Cargo.toml"),
        "[package]\nname = \"sel\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\n\
         mcp = [\"testing/mcp\"]\n\n[dependencies]\ntesting = { path = \"../testing\" }\n",
    );
    write(
        &repo.join("sel/src/lib.rs"),
        "pub fn value() -> u32 { testing::VALUE }\n",
    );
    write(
        &repo.join("testing/Cargo.toml"),
        "[package]\nname = \"testing\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\n\
         mcp = [\"helper\"]\n\n[build-dependencies]\nhelper = { version = \"1\", optional = true }\n",
    );
    write(
        &repo.join("testing/build.rs"),
        "fn main() {\n    #[cfg(feature = \"mcp\")]\n    let v = helper::seven();\n    \
         #[cfg(not(feature = \"mcp\"))]\n    let v = 0;\n    \
         let out = std::env::var(\"OUT_DIR\").unwrap();\n    \
         std::fs::write(format!(\"{out}/v.rs\"), format!(\"{v}\")).unwrap();\n}\n",
    );
    write(
        &repo.join("testing/src/lib.rs"),
        "pub const VALUE: u32 = include!(concat!(env!(\"OUT_DIR\"), \"/v.rs\"));\n",
    );
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "sel and testing"]);
    let sha = git(&repo, &["rev-parse", "HEAD"]);
    let url = format!("file://{}", repo.display());

    let app = temp.path().join("app");
    write(
        &app.join("Cargo.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n\
             sel = {{ git = \"{url}\" }}\n"
        ),
    );
    write(
        &app.join("src/main.rs"),
        "fn main() { println!(\"{}\", sel::value()); }\n",
    );
    // The lock Cargo writes for this project: no `mcp`, so no `helper`.
    let source = format!("git+{url}#{sha}");
    let lock = format!(
        "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\n\
         version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\n \"sel\",\n]\n\n\
         [[package]]\nname = \"sel\"\nversion = \"0.1.0\"\nsource = \"{source}\"\ndependencies = [\n \"testing\",\n]\n\n\
         [[package]]\nname = \"testing\"\nversion = \"0.1.0\"\nsource = \"{source}\"\n"
    );
    write(&app.join("Cargo.lock"), &lock);
    let cargo_home = temp.path().join("cargo_home");
    fs::create_dir_all(&cargo_home).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .args(["build", "--features", "sel/mcp"])
        .arg("--manifest-path")
        .arg(app.join("Cargo.toml"))
        .arg("--cache-dir")
        .arg(temp.path().join("cache"))
        .env("CI", "true")
        .env("CARGO_HOME", &cargo_home)
        .env("MITTS_SPARSE_INDEX_URL", format!("{base}/index"))
        .env("MITTS_CRATES_IO_URL", &base)
        .env_remove("MITTS_CACHE_DIR")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "mitts build --features sel/mcp failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(app.join("target/debug/app")).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim(),
        "7",
        "the build script ran with its optional build-dependency"
    );
    assert_eq!(
        fs::read_to_string(app.join("Cargo.lock")).unwrap(),
        lock,
        "the lock is left as it was, as Cargo leaves it"
    );
}
