/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue 224: a git package that depends on two versions of one crate under two names (slint's
//! `wgpu-29` and `wgpu-30`, both the crate `wgpu`) must list both in the `Cargo.lock` Mitts
//! writes, as "name version" entries. A bare "wgpu" made the next read of the lock fail with
//! "Ambiguous dependency specification".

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

/// A crates.io stand-in holding `twin` 1.0.0 and 2.0.0; returns its base URL.
fn registry() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let mut routes: HashMap<String, Vec<u8>> = HashMap::new();
    let mut index = String::new();
    // twin 1 has an optional dependency `helper` behind its feature `more`.
    let helper_dep = r#"{"name":"helper","req":"^1","features":[],"optional":true,"default_features":true,"target":null,"kind":"normal"}"#;
    for (version, value, deps, features) in [
        (
            "1.0.0",
            1,
            format!("[{helper_dep}]"),
            r#"{"more":["helper"]}"#,
        ),
        ("2.0.0", 2, "[]".to_string(), "{}"),
    ] {
        let (bytes, sum) = crate_archive(
            "twin",
            version,
            &format!("pub fn v() -> u32 {{ {value} }}\n"),
        );
        index.push_str(&format!(
            "{{\"name\":\"twin\",\"vers\":\"{version}\",\"deps\":{deps},\"cksum\":\"{sum}\",\"features\":{features},\"yanked\":false}}\n"
        ));
        routes.insert(format!("/twin/twin-{version}.crate"), bytes);
    }
    routes.insert("/index/tw/in/twin".to_string(), index.into_bytes());
    let (bytes, sum) = crate_archive("helper", "1.0.0", "pub fn h() {}\n");
    routes.insert(
        "/index/he/lp/helper".to_string(),
        format!("{{\"name\":\"helper\",\"vers\":\"1.0.0\",\"deps\":[],\"cksum\":\"{sum}\",\"features\":{{}},\"yanked\":false}}\n").into_bytes(),
    );
    routes.insert("/helper/helper-1.0.0.crate".to_string(), bytes);
    routes.insert(
        "/index/config.json".to_string(),
        format!("{{\"dl\":\"{base}/dl\",\"api\":\"{base}\"}}").into_bytes(),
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

fn git(dir: &Path, args: &[&str]) {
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
}

fn write(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

#[test]
fn a_git_package_with_two_versions_of_a_renamed_crate_lists_both_in_the_lock() {
    let base = registry();
    let temp = TempDir::new().unwrap();
    // As in slint: the renames live in the git repository's `[workspace.dependencies]`.
    let repo = temp.path().join("repo");
    write(
        &repo.join("Cargo.toml"),
        "[workspace]\nmembers = [\"user\"]\nresolver = \"2\"\n\n[workspace.dependencies]\n\
         twin-1 = { package = \"twin\", version = \"1\" }\n\
         twin-2 = { package = \"twin\", version = \"2\" }\n",
    );
    write(
        &repo.join("user/Cargo.toml"),
        "[package]\nname = \"user\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\n\
         more = [\"twin-1/more\"]\n\n[dependencies]\n\
         twin-1 = { workspace = true }\ntwin-2 = { workspace = true }\n",
    );
    write(
        &repo.join("user/src/lib.rs"),
        "pub fn sum() -> u32 { twin_1::v() * 10 + twin_2::v() }\n",
    );
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "user"]);

    let app = temp.path().join("app");
    write(
        &app.join("Cargo.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n\
             user = {{ git = \"file://{}\" }}\n",
            repo.display()
        ),
    );
    write(
        &app.join("src/main.rs"),
        "fn main() { println!(\"{}\", user::sum()); }\n",
    );
    let cargo_home = temp.path().join("cargo_home");
    fs::create_dir_all(&cargo_home).unwrap();

    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args(args)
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
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "mitts {args:?} failed:\n{text}");
    };

    run(&["build"]);
    let lock = fs::read_to_string(app.join("Cargo.lock")).unwrap();
    let user = lock
        .split("[[package]]")
        .find(|p| p.contains("name = \"user\""))
        .expect("user in the lock");
    assert!(
        user.contains("\"twin 1.0.0\"") && user.contains("\"twin 2.0.0\""),
        "both versions listed, qualified:\n{user}"
    );
    // The git package's `more = ["twin-1/more"]` enters the lock, as Cargo would write it
    // for a default build that turns `more` on: twin 1's optional `helper` is locked.
    let twin1 = lock
        .split("[[package]]")
        .find(|p| p.contains("name = \"twin\"") && p.contains("version = \"1.0.0\""))
        .expect("twin 1 in the lock");
    assert!(
        twin1.contains("\"helper\"") && lock.contains("name = \"helper\""),
        "the git package's features reach its registry dependencies:\n{lock}"
    );
    let out = Command::new(app.join("target/debug/app")).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "12");

    // The lock reads back: a second build plans from it without an ambiguity.
    run(&["build"]);
}
