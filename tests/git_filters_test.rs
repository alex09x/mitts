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
/// Recent versions of git have hooks in the configuration, too.
const HOOKS: &str = "[hook \"mine\"]\n\tevent = post-checkout\n\tevent = reference-transaction\n\
                     \tcommand = echo configured >> <DIR>/hook-ran\n";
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
    // As it stands next to the package, wherever that is.
    let relative = [
        "config",
        "-f",
        ".gitmodules",
        "submodule.data.url",
        "../data",
    ];
    git(&tool, &relative);
    git(&tool, &["add", "."]);
    git(&tool, &["commit", "-q", "-m", "one"]);

    let slashes = dir.to_string_lossy().replace('\\', "/");
    let config = format!("{CONFIG}{HOOKS}").replace("<DIR>", &slashes);
    write(dir.join("config"), &config);
    for name in ["post-checkout", "reference-transaction"] {
        let hook = dir.join("hooks").join(name);
        let text = format!("#!/bin/sh\necho {name} >> \"{slashes}/hook-ran\"\n");
        write(hook.clone(), &text);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let app = format!(
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\
         [dependencies]\ntool = {{ git = \"{}\" }}\n",
        url(&tool)
    );
    fs::create_dir(dir.join("temp")).unwrap();
    write(dir.join("app/Cargo.toml"), &app);
    write(dir.join("app/src/main.rs"), "fn main() { tool::say() }\n");
    Fixture {
        url: url(&tool),
        _temp: temp,
        dir,
    }
}

/// The message of a command that failed, in one line.
fn message(output: &Output) -> String {
    assert!(!output.status.success());
    let text = String::from_utf8_lossy(&output.stderr).replace('│', "");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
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
            .envs(["TMPDIR", "TMP", "TEMP"].map(|name| (name, self.dir.join("temp"))))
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

    fn no_hook_has_run(&self) {
        let ran = fs::read_to_string(self.dir.join("hook-ran"));
        assert_eq!(ran.unwrap_or_default(), "");
    }

    /// The directory with the checkouts of `tool`.
    fn of_tool(&self) -> PathBuf {
        let mut all = fs::read_dir(self.dir.join("cache/git/checkouts")).unwrap();
        all.next().unwrap().unwrap().path()
    }

    /// What is in there.
    fn checkouts(&self) -> Vec<String> {
        let entries = fs::read_dir(self.of_tool()).unwrap();
        let name = |entry: std::io::Result<fs::DirEntry>| entry.unwrap().file_name();
        entries
            .map(|entry| name(entry).into_string().unwrap())
            .collect()
    }

    fn checkout(&self) -> PathBuf {
        self.of_tool().join(&self.checkouts()[0])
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
    fixture.no_hook_has_run();
    let checkouts = fixture.checkouts();
    assert_eq!(checkouts.len(), 1, "{checkouts:?}");
}

#[test]
fn an_installed_package_has_its_files_as_cargo_writes_them() {
    let fixture = fixture();
    let root = fixture.dir.join("root").display().to_string();
    let install = ["install", "--force", "--root", &root, "--git", &fixture.url];
    fixture.succeeds(&install);
    assert_eq!(says(fixture.dir.join("root/bin/tool")), EXPECTED);
    fixture.no_hook_has_run();
}

#[test]
fn a_branch_and_a_tag_may_have_the_same_name() {
    let fixture = fixture();
    let tool = fixture.dir.join("tool");
    git(&tool, &["tag", "-a", "-m", "first", "same"]);
    for name in ["same", "main"] {
        git(&tool, &["checkout", "-q", "-B", name]);
        let main = format!("fn main() {{ println!(\"branch {name}\") }}\n");
        write(tool.join("src/main.rs"), &main);
        git(&tool, &["commit", "-q", "-a", "-m", name]);
    }
    let root = fixture.dir.join("root").display().to_string();
    let install = ["install", "--force", "--root", &root, "--git", &fixture.url];
    // The order when more than one is given is Cargo's.
    for (reference, expected) in [
        (&["--tag", "same"][..], EXPECTED),
        (&["--branch", "same"], "branch same"),
        (&["--tag", "same", "--branch", "same"], "branch same"),
        (&["--rev", "main", "--tag", "same"], EXPECTED),
        (&["--rev", "main"], "branch main"),
        (&[], "branch main"),
    ] {
        fixture.succeeds(&[&install[..], reference].concat());
        let said = says(fixture.dir.join("root/bin/tool"));
        assert_eq!(said, expected, "{reference:?}");
    }
    for (option, name) in [
        ("--branch", "main~1"),
        ("--branch", "HEAD"),
        ("--tag", "same^{commit}"),
    ] {
        let output = fixture.mitts(&[&install[..], &[option, name]].concat());
        let text = message(&output);
        assert!(text.contains(&format!("`{name}` in `")), "{text}");
    }
}

/// Mitts before 0.6.13 has run the filters that did not fail, and has left its marker empty.
#[test]
fn files_that_an_older_version_has_filtered_are_written_again() {
    let fixture = fixture();
    // Without submodules, the mirror in the cache is enough.
    let tool = fixture.dir.join("tool");
    git(&tool, &["rm", "-q", "-f", "data"]);
    write(tool.join("data/c.big"), "pointer\n");
    git(&tool, &["add", "."]);
    git(&tool, &["commit", "-q", "-m", "two"]);
    fixture.succeeds(&["build"]);
    fs::rename(&tool, fixture.dir.join("gone")).unwrap();
    let checkout = fixture.checkout();
    write(checkout.join("b.upper"), "SMALL\n");
    write(checkout.join(".mitts-ok"), "");
    fixture.succeeds(&["clean"]);
    fixture.succeeds(&["build", "--offline"]);
    assert_eq!(says(fixture.dir.join("app/target/debug/app")), EXPECTED);
    let text = fs::read_to_string(checkout.join("b.upper")).unwrap();
    assert_eq!(text, "small\n");
    assert_eq!(fixture.checkouts().len(), 1);
}

#[test]
fn an_older_checkout_stays_until_the_new_one_has_its_submodules() {
    let fixture = fixture();
    fixture.succeeds(&["build"]);
    let checkout = fixture.checkout();
    write(checkout.join("b.upper"), "SMALL\n");
    write(checkout.join(".mitts-ok"), "");
    fixture.succeeds(&["clean"]);
    let text = message(&fixture.mitts(&["build", "--offline"]));
    let is_said = text.contains("submodules of") && text.contains("offline mode was requested");
    assert!(is_said, "{text}");
    let old = fs::read_to_string(checkout.join("b.upper")).unwrap();
    assert_eq!(old, "SMALL\n");
    assert!(checkout.join("data/c.big").is_file());
    assert_eq!(fixture.checkouts().len(), 1);
    fixture.succeeds(&["build"]);
    assert_eq!(says(fixture.dir.join("app/target/debug/app")), EXPECTED);
    assert_eq!(fixture.checkouts().len(), 1);
}

#[test]
fn a_checkout_that_fails_leaves_nothing() {
    let fixture = fixture();
    fs::rename(fixture.dir.join("data"), fixture.dir.join("gone")).unwrap();
    let output = fixture.mitts(&["update"]);
    let text = message(&output);
    assert!(text.contains("submodules of"), "{text}");
    assert_eq!(fixture.checkouts(), [""; 0]);
    fs::rename(fixture.dir.join("gone"), fixture.dir.join("data")).unwrap();
    fixture.succeeds(&["update"]);

    let root = fixture.dir.join("root").display().to_string();
    fs::rename(fixture.dir.join("data"), fixture.dir.join("gone")).unwrap();
    let output = fixture.mitts(&["install", "--root", &root, "--git", &fixture.url]);
    let text = message(&output);
    assert!(text.contains("submodules of"), "{text}");
    assert_eq!(fs::read_dir(fixture.dir.join("temp")).unwrap().count(), 0);
}
