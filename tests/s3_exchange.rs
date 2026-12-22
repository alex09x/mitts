// Mitts Build — S3 cache exchange and failure handling
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

#[path = "support/cache_namespace.rs"]
mod cache_ns;
use cache_ns::rust_cache;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[path = "s3_exchange/links.rs"]
mod links;

#[cfg(target_os = "linux")]
#[path = "s3_exchange/cmake.rs"]
mod cmake;

#[derive(Default)]
struct Bucket {
    objects: HashMap<String, Vec<u8>>,
    requests: Vec<String>,
    fail: Option<u16>,
    fail_blobs: bool,
}

impl Bucket {
    fn reply(&mut self, mut socket: TcpStream) {
        // Only accept is polled. The request may arrive after the connection.
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut input = BufReader::new(&socket);
        let mut line = String::new();
        input.read_line(&mut line).unwrap();
        let mut fields = line.split_whitespace();
        let method = fields.next().unwrap();
        let path = fields.next().unwrap().split('?').next().unwrap().to_owned();
        let mut size = 0;
        for header in input.by_ref().lines() {
            let h = header.unwrap().to_ascii_lowercase();
            if h.is_empty() {
                break;
            }
            if let Some(value) = h.strip_prefix("content-length:") {
                size = value.trim().parse().unwrap();
            }
        }
        self.requests.push(format!("{method} {path}"));
        let mut body = Vec::new();
        let code = if self.fail_blobs && path.contains("/cas/") && method == "PUT" {
            input.read_exact(&mut vec![0; size]).unwrap();
            403
        } else if let Some(code) = self.fail {
            if code == 0 {
                return; // Drop a PUT before consuming its body.
            }
            code
        } else if method == "PUT" {
            let mut data = vec![0; size];
            input.read_exact(&mut data).unwrap();
            self.objects.insert(path, data);
            200
        } else if let Some(bytes) = self.objects.get(&path) {
            body.clone_from(bytes);
            200
        } else {
            404
        };
        write!(
            socket,
            "HTTP/1.1 {code} fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        socket.write_all(&body).unwrap();
    }
}

#[test]
fn accepted_socket_waits_for_the_request() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (socket, _) = listener.accept().unwrap();
    socket.set_nonblocking(true).unwrap();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        client.write_all(b"GET /test HTTP/1.1\r\n\r\n").unwrap();
        let mut reply = String::new();
        client.read_to_string(&mut reply).unwrap();
        reply
    });
    Bucket::default().reply(socket);
    assert!(writer.join().unwrap().starts_with("HTTP/1.1 404"));
}

struct Server {
    endpoint: String,
    bucket: Arc<Mutex<Bucket>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let bucket = Arc::new(Mutex::new(Bucket::default()));
        let weak = Arc::downgrade(&bucket);
        let worker = std::thread::spawn(move || {
            while let Some(state) = weak.upgrade() {
                match listener.accept() {
                    Ok((socket, _)) => state.lock().unwrap().reply(socket),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(e) => panic!("{e}"),
                }
            }
        });
        Self {
            endpoint,
            bucket,
            worker: Some(worker),
        }
    }

    fn build(&self, dir: &Path, mode: &str, prefix: &str) -> String {
        if !dir.join("Cargo.toml").exists() {
            std::fs::create_dir_all(dir.join("src")).unwrap();
            for path in ["Cargo.toml", "Cargo.lock", "src/main.rs"] {
                std::fs::copy(Path::new("fixtures/hello-rust").join(path), dir.join(path)).unwrap();
            }
        }
        let log = self.mitts(dir, mode, prefix, &["--locked"], &[]);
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
        log
    }

    /// A project over `serde_json` (libraries with dependencies and build scripts) whose
    /// `.cargo/config.toml` sets `rustflags`, as Zed's does.
    fn build_json(&self, dir: &Path, mode: &str, prefix: &str, rustflags: &str) -> String {
        self.build_json_with(dir, mode, prefix, rustflags, &[], "")
    }

    fn build_json_with(
        &self,
        dir: &Path,
        mode: &str,
        prefix: &str,
        rustflags: &str,
        env: &[(&str, &str)],
        deps: &str,
    ) -> String {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join(".cargo")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            format!(
                "[package]\nname = \"json-app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                 [workspace]\n\n[dependencies]\nserde_json = \"=1.0.140\"\n\
                 serde = {{ version = \"=1.0.219\", features = [\"derive\"] }}\n{deps}"
            ),
        )
        .unwrap();
        // `derive` puts a proc macro (which stays local) under `serde` (which travels).
        std::fs::write(
            dir.join("src/main.rs"),
            "#[derive(serde::Serialize)]\nstruct Answer { answer: u32 }\n\
             fn main() { println!(\"{}\", serde_json::to_string(&Answer { answer: 42 }).unwrap()); }\n",
        )
        .unwrap();
        std::fs::write(
            dir.join(".cargo/config.toml"),
            format!("[target.'cfg(all())']\nrustflags = {rustflags}\n"),
        )
        .unwrap();
        let log = self.mitts(dir, mode, prefix, &[], env);
        let exe = dir
            .join("target/debug")
            .join(format!("json-app{}", std::env::consts::EXE_SUFFIX));
        let run = Command::new(exe).output().unwrap();
        assert!(run.status.success(), "{log}");
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim(),
            "{\"answer\":42}"
        );
        log
    }

    fn mitts(
        &self,
        dir: &Path,
        mode: &str,
        prefix: &str,
        extra: &[&str],
        env: &[(&str, &str)],
    ) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .current_dir(dir)
            .arg("build")
            .args(extra)
            .arg("--cache-dir")
            .arg(dir.join("cache"))
            .arg("--target-dir")
            .arg(dir.join("target"))
            .env("CARGO_HOME", dir.join("home"))
            // Apple's split debug objects stay local; tests that want debug info set it.
            .env("CARGO_PROFILE_DEV_DEBUG", "0")
            .env("MITTS_CACHE_DIR", dir.join("cache"))
            .env("MITTS_LOG_KEYS", "1")
            .env("MITTS_S3_REGION", "us-west-1")
            .env("MITTS_S3_BUCKET", "test")
            .env("MITTS_S3_PREFIX", prefix)
            .env("MITTS_S3_MODE", mode)
            .env("MITTS_S3_ENDPOINT", &self.endpoint)
            .env("AWS_ACCESS_KEY_ID", "fixture-id")
            .env("AWS_SECRET_ACCESS_KEY", "fixture-secret")
            .env("AWS_SESSION_TOKEN", "fixture-token")
            .env_remove("MITTS_S3_PROFILE")
            .env_remove("MITTS_S3_CA_BUNDLE")
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("RUSTC_WRAPPER")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .envs(env.iter().copied())
            .output()
            .unwrap();
        let log = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
        for private in [
            "fixture-secret",
            "fixture-token",
            "fixture-id",
            "X-Amz-Signature",
            "Authorization:",
        ] {
            assert!(
                !log.contains(private),
                "S3 diagnostics exposed signing data"
            );
        }
        assert!(output.status.success(), "{log}");
        log
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.bucket = Arc::default();
        self.worker.take().unwrap().join().unwrap();
    }
}

#[test]
fn concurrent_readers_reuse_only_the_selected_prefix() {
    let server = Server::start();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    server.build(&dir.join("writer"), "write-only", "team/a");
    let read = |name: &str| {
        let log = server.build(&dir.join(name), "read-only", "team/a");
        assert!(log.contains("[mitts::s3] imported itoa"), "{log}");
    };
    std::thread::scope(|scope| {
        scope.spawn(|| read("one"));
        read("two");
    });
    let miss = server.build(&dir.join("other"), "read-only", "team/b");
    assert!(!miss.contains("[mitts::s3] imported"));
    let root = dir.join("one/cache");
    let cache = rust_cache(&root).join("cas");
    {
        let bucket = server.bucket.lock().unwrap();
        assert!(bucket.objects.keys().any(|k| k.contains("/actions/")));
        for key in bucket.objects.keys() {
            let (_, relative) = key.split_once("/team/a/").unwrap();
            assert!(
                root.join(relative).is_file(),
                "missing local counterpart of {relative}"
            );
        }
    }
    let contents = || {
        mitts::core::cache_layout::entries(&cache)
            .unwrap()
            .map(|entry| {
                let p = entry.unwrap().path();
                (p.clone(), std::fs::read(p).unwrap())
            })
            .collect::<HashMap<_, _>>()
    };
    let before = contents();
    assert!(!before.is_empty());
    let count = server.bucket.lock().unwrap().requests.len();
    let source = dir.join("one/src/main.rs");
    std::fs::OpenOptions::new()
        .append(true)
        .open(source)
        .unwrap()
        .write_all(b"\n// edit\n")
        .unwrap();
    server.build(&dir.join("one"), "read-only", "team/a");
    assert_eq!(server.bucket.lock().unwrap().requests.len(), count);
    assert!(before == contents());
}

#[test]
fn libraries_with_dependencies_build_scripts_and_rust_flags_travel() {
    let server = Server::start();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let flags = "['-Csymbol-mangling-version=v0', '--cfg', 'fixture_unstable']";
    let writer = server.build_json(&dir.join("writer"), "write-only", "team", flags);
    assert!(!writer.contains("S3 publication failed"), "{writer}");
    let puts = |b: &Bucket| b.requests.iter().filter(|r| r.starts_with("PUT")).count();
    let written = puts(&server.bucket.lock().unwrap());
    // Another checkout path, Cargo home and cache: the keys must not depend on them.
    let reader = server.build_json(&dir.join("reader"), "read-only", "team", flags);
    for name in ["serde_json", "serde", "itoa", "memchr", "ryu"] {
        assert!(
            reader.contains(&format!("[mitts::s3] imported {name}\n")),
            "{name} did not travel:\n{reader}"
        );
        assert!(
            !reader.contains(&format!("[mitts::compile] • {name} ")),
            "{name} compiled:\n{reader}"
        );
    }
    assert_eq!(puts(&server.bucket.lock().unwrap()), written);
    // Other flags are another key: a miss, never another build's output.
    let other = "['-Csymbol-mangling-version=v0', '--cfg', 'fixture_other']";
    let changed = server.build_json(&dir.join("changed"), "read-only", "team", other);
    assert!(!changed.contains("[mitts::s3] imported"), "{changed}");
    // The host's CPU is not part of the spelling, so the bucket is not asked at all.
    let before = server.bucket.lock().unwrap().requests.len();
    let native = server.build_json(
        &dir.join("native"),
        "read-only",
        "team",
        "['-Ctarget-cpu=native']",
    );
    assert!(!native.contains("[mitts::s3] imported"), "{native}");
    assert_eq!(server.bucket.lock().unwrap().requests.len(), before);
}

/// rustix's build script leaves a rustc probe in `OUT_DIR`; with the build override, proc
/// macros and the host libraries they link have unpacked DWARF too, as in Zed.
#[cfg(target_os = "linux")]
const SPLIT_DWARF_EXTRA: &str = "rustix = { version = \"=1.1.4\", features = [\"std\"] }\n\n\
    [profile.dev.build-override]\ndebug = \"limited\"\nsplit-debuginfo = \"unpacked\"\n";

/// Zed's profile: limited debug info in unpacked DWARF, whose objects name the directory of
/// their `.dwo` files. Writer and reader have different caches, so that name must change on
/// the way: the bucket holds neither, the reader's objects name its own cache.
#[cfg(target_os = "linux")]
#[test]
fn unpacked_split_dwarf_travels_between_caches_and_names_the_readers() {
    let server = Server::start();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let flags = "['-Csymbol-mangling-version=v0', '--cfg', 'fixture_unstable']";
    let env = [
        ("CARGO_PROFILE_DEV_DEBUG", "limited"),
        ("CARGO_PROFILE_DEV_SPLIT_DEBUGINFO", "unpacked"),
    ];
    let writer = server.build_json_with(
        &dir.join("writer"),
        "write-only",
        "team",
        flags,
        &env,
        SPLIT_DWARF_EXTRA,
    );
    assert!(!writer.contains("S3 publication failed"), "{writer}");
    assert!(!writer.contains("kept serde_json local"), "{writer}");
    let reader = server.build_json_with(
        &dir.join("reader"),
        "read-only",
        "team",
        flags,
        &env,
        SPLIT_DWARF_EXTRA,
    );
    // `serde` is keyed over `serde_derive`, compiled by each cache: that key names no cache.
    // rustix's build script leaves a rustc probe in `OUT_DIR`, part of rustix's key.
    for name in [
        "serde_json",
        "serde",
        "itoa",
        "memchr",
        "ryu",
        "syn",
        "quote",
        "rustix",
    ] {
        assert!(
            reader.contains(&format!("[mitts::s3] imported {name}\n")),
            "{name} did not travel:\n{reader}"
        );
    }
    assert!(!reader.contains("[mitts::s3] imported serde_derive"));
    let writer_dir = dir.join("writer").to_string_lossy().into_owned();
    let objects = server.bucket.lock().unwrap().objects.clone();
    assert!(objects.keys().any(|k| k.contains("/cas/")));
    for (key, data) in &objects {
        assert!(
            memchr::memmem::find(data, writer_dir.as_bytes()).is_none(),
            "{key} names the writer"
        );
    }
    // A host library (syn) may be linked into a target binary as well: it is swapped too.
    let deps = dir.join("reader/target/debug/deps");
    for prefix in ["libserde_json-", "libsyn-"] {
        let rlib = std::fs::read_dir(&deps)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| {
                let name = p.file_name().unwrap().to_string_lossy();
                name.starts_with(prefix) && name.ends_with(".rlib")
            })
            .expect(prefix);
        let data = std::fs::read(rlib).unwrap();
        let own = dir
            .join("reader/cache/split-dwarf")
            .to_string_lossy()
            .into_owned();
        assert!(
            memchr::memmem::find(&data, own.as_bytes()).is_some(),
            "{prefix}"
        );
        assert!(
            memchr::memmem::find(&data, b"/mitts-split-dwarf").is_none(),
            "{prefix}"
        );
        assert!(
            memchr::memmem::find(&data, writer_dir.as_bytes()).is_none(),
            "{prefix}"
        );
    }
    let dwo = |root: &Path| -> usize {
        std::fs::read_dir(root)
            .map(|entries| {
                entries
                    .flatten()
                    .flat_map(|unit| std::fs::read_dir(unit.path()).into_iter().flatten())
                    .flatten()
                    .filter(|f| f.path().extension().is_some_and(|e| e == "dwo"))
                    .count()
            })
            .unwrap_or(0)
    };
    assert!(dwo(&dir.join("reader/cache/split-dwarf")) > 0, "{reader}");
}

#[test]
fn denied_throttled_and_interrupted_requests_fall_back_safely() {
    let server = Server::start();
    let tmp = tempfile::tempdir().unwrap();
    for (code, attempts) in [(403, 1), (429, 3), (503, 3), (0, 1)] {
        *server.bucket.lock().unwrap() = Bucket {
            fail: Some(code),
            ..Bucket::default()
        };
        let mode = if code == 0 { "write-only" } else { "read-only" };
        let log = server.build(&tmp.path().join(code.to_string()), mode, "team");
        let bucket = server.bucket.lock().unwrap();
        assert_eq!(bucket.requests.len(), attempts, "{log}");
        if code == 0 {
            assert!(bucket.requests[0].contains("/cas/"));
            assert!(log.contains("S3 publication failed"));
        } else {
            assert!(log.contains(&format!("HTTP {code}")), "{log}");
        }
    }
}
