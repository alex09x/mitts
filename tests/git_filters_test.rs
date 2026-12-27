/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Git dependencies have the files that Cargo writes: without the filter programs and hooks of
//! the user's Git configuration (issue 442). A file in Git LFS stays the text that stands for it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// As `git lfs install` leaves it, for a server that does not have the files.
const CONFIG: &str = "[protocol \"file\"]\n\tallow = always\n\
                      [core]\n\tautocrlf = false\n\thooksPath = <DIR>/hooks\n\
                      [filter \"lfs\"]\n\tsmudge = false\n\tprocess = false\n\trequired = true\n\
                      [filter \"upper\"]\n\tsmudge = tr a-z A-Z\n";
const ATTRIBUTES: &str = "*.big filter=lfs\n*.upper filter=upper\n*.crlf text eol=crlf\n";
const EXPECTED: &str = "\"pointer\\n\" \"small\\n\" \"line\\r\\n\" \"pointer\\n\"";

struct Fixture {
    _temp: tempfile::TempDir,
    dir: PathBuf,
    /// Of the package `tool`, which has the repository `data` as a submodule.
    url: String,
}

fn url(dir: &Path) -> String {
    let path = dir.to_string_lossy().replace('\\', "/");
    format!("file:///{}", path.trim_start_matches('/'))
}

fn write(file: PathBuf, text: &str) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

/// Without any configuration, so that the files are committed as they are.
fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", dir.join("none"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git {args:?}: {text}");
}

fn fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().to_path_buf();
    let data = dir.join("data");
    write(data.join(".gitattributes"), ATTRIBUTES);
    write(data.join("c.big"), "pointer\n");
    git(&data, &["init", "-q", "-b", "main"]);
    git(&data, &["add", "."]);
    git(&data, &["commit", "-q", "-m", "one"]);

    let tool = dir.join("tool");
    let manifest = "[package]\nname = \"tool\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let files = ["a.big", "b.upper", "d.crlf", "data/c.big"];
    let files = files.map(|file| format!("include_str!(\"../{file}\")"));
    let library = format!(
        "pub const FILES: [&str; 4] = [{}];\n\
         pub fn say() {{ let [a, b, c, d] = FILES; println!(\"{{a:?}} {{b:?}} {{c:?}} {{d:?}}\") }}\n",
        files.join(", ")
    );
    write(tool.join("Cargo.toml"), manifest);
    write(tool.join("src/lib.rs"), &library);
    write(tool.join("src/main.rs"), "fn main() { tool::say() }\n");
    write(tool.join(".gitattributes"), ATTRIBUTES);
    write(tool.join("a.big"), "pointer\n");
    write(tool.join("b.upper"), "small\n");
    write(tool.join("d.crlf"), "line\n");
    git(&tool, &["init", "-q", "-b", "main"]);
    git(&tool, &["submodule", "add", "-q", &url(&data), "data"]);
    git(&tool, &["add", "."]);
    git(&tool, &["commit", "-q", "-m", "one"]);

    let slashes = dir.to_string_lossy().replace('\\', "/");
    write(dir.join("config"), &CONFIG.replace("<DIR>", &slashes));
    let hook = dir.join("hooks/post-checkout");
    let text = format!("#!/bin/sh\necho ran >> \"{slashes}/hook-ran\"\n");
    write(hook.clone(), &text);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let app = format!(
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\
         [dependencies]\ntool = {{ git = \"{}\" }}\n",
        url(&tool)
    );
    write(dir.join("app/Cargo.toml"), &app);
    write(dir.join("app/src/main.rs"), "fn main() { tool::say() }\n");
    Fixture {
        url: url(&tool),
        _temp: temp,
        dir,
    }
}

impl Fixture {
    fn mitts(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args(args)
            .current_dir(self.dir.join("app"))
            // Git runs in other directories.
            .env("MITTS_CACHE_DIR", "../cache")
            .env("CARGO_HOME", self.dir.join("cargo"))
            .env("GIT_CONFIG_GLOBAL", self.dir.join("config"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("RUSTFLAGS")
            .output()
            .unwrap()
    }

    fn succeeds(&self, args: &[&str]) {
        let output = self.mitts(args);
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "mitts {args:?}\n{text}");
    }

    /// What is in the directory with the checkouts of `tool`.
    fn checkouts(&self) -> Vec<String> {
        let all = self.dir.join("cache/git/checkouts");
        let of_tool = fs::read_dir(all).unwrap().next().unwrap().unwrap().path();
        let entries = fs::read_dir(of_tool).unwrap();
        let name = |entry: std::io::Result<fs::DirEntry>| entry.unwrap().file_name();
        entries
            .map(|entry| name(entry).into_string().unwrap())
            .collect()
    }
}

fn says(program: PathBuf) -> String {
    let program = program.with_extension(std::env::consts::EXE_EXTENSION);
    let output = Command::new(program).output().unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

#[test]
fn a_dependency_has_its_files_as_cargo_writes_them() {
    let fixture = fixture();
    fixture.succeeds(&["update"]);
    fixture.succeeds(&["build"]);
    assert_eq!(says(fixture.dir.join("app/target/debug/app")), EXPECTED);
    assert!(!fixture.dir.join("hook-ran").exists(), "a hook has run");
    let checkouts = fixture.checkouts();
    assert_eq!(checkouts.len(), 1, "{checkouts:?}");
}

#[test]
fn an_installed_package_has_its_files_as_cargo_writes_them() {
    let fixture = fixture();
    let root = fixture.dir.join("root").display().to_string();
    for reference in [&[][..], &["--branch", "main"], &["--rev", "main"]] {
        let install = ["install", "--force", "--root", &root, "--git", &fixture.url];
        fixture.succeeds(&[&install[..], reference].concat());
        assert_eq!(says(fixture.dir.join("root/bin/tool")), EXPECTED);
    }
    assert!(!fixture.dir.join("hook-ran").exists(), "a hook has run");
}

#[test]
fn a_checkout_that_fails_leaves_nothing() {
    let fixture = fixture();
    fs::rename(fixture.dir.join("data"), fixture.dir.join("gone")).unwrap();
    let output = fixture.mitts(&["update"]);
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && text.contains("submodules of"),
        "{text}"
    );
    assert_eq!(fixture.checkouts(), [""; 0]);
    fs::rename(fixture.dir.join("gone"), fixture.dir.join("data")).unwrap();
    fixture.succeeds(&["update"]);
}
