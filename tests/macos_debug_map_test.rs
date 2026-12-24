/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A program built on macOS has no debug info inside: its debug map names the object files. A
//! backtrace had no line for the project's own code, and a debugger no source (#415).

#![cfg(target_os = "macos")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// `app` with a test of its own, the member `kit` with one, and `far`, which is no member. Each
/// panics in a function of its own.
fn workspace(root: &Path) {
    let write = |name: &str, text: &str| {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let package = |name: &str, rest: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{rest}")
    };
    let app = "[dependencies]\nkit = { path = \"kit\" }\n\n[workspace]\nmembers = [\"kit\"]\n";
    write("ws/Cargo.toml", &package("app", app));
    write(
        "ws/src/main.rs",
        "mod part;\nfn main() {\n    part::start(file!())\n}\n",
    );
    write(
        "ws/src/part.rs",
        "pub fn start(from: &str) {\n    kit::pass(from)\n}\n#[test]\nfn t() {\n    start(\"t\")\n}\n",
    );
    let kit = "[dependencies]\nfar = { path = \"../../far\" }\n";
    write("ws/kit/Cargo.toml", &package("kit", kit));
    write(
        "ws/kit/src/lib.rs",
        "#[inline(never)]\npub fn pass(from: &str) {\n    far::fall(from)\n}\n",
    );
    write(
        "ws/kit/tests/it.rs",
        "#[test]\nfn t() {\n    kit::pass(\"kit\")\n}\n",
    );
    write("far/Cargo.toml", &package("far", ""));
    write(
        "far/src/lib.rs",
        "#[inline(never)]\npub fn fall(from: &str) {\n    panic!(\"from {from}\")\n}\n",
    );
}

struct Project {
    _temp: tempfile::TempDir,
    dir: PathBuf,
    ws: PathBuf,
    /// `CARGO_INCREMENTAL`. Without it rustc gives the objects of every compile the same names.
    incremental: &'static str,
}

impl Project {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = fs::canonicalize(temp.path()).unwrap();
        workspace(&dir);
        let ws = dir.join("ws");
        Self {
            _temp: temp,
            dir,
            ws,
            incremental: "1",
        }
    }

    fn mitts(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mitts"));
        for name in [
            "CARGO_TARGET_DIR",
            "MITTS_SHARE_WORKSPACE_CRATES",
            "RUSTFLAGS",
        ] {
            command.env_remove(name);
        }
        command
            .args(args)
            .current_dir(&self.ws)
            .env("MITTS_CACHE_DIR", self.dir.join("cache"))
            .env("RUST_BACKTRACE", "1")
            .env("CARGO_INCREMENTAL", self.incremental)
            .output()
            .unwrap()
    }

    fn build(&self) -> String {
        let output = self.mitts(&["build", "-v"]);
        let text = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{text}");
        text
    }

    /// The places a program's backtrace names, without those in the standard library.
    fn places(output: &Output) -> Vec<String> {
        let text = [&output.stdout, &output.stderr].map(|text| String::from_utf8_lossy(text));
        let text = text.concat();
        text.lines()
            .filter_map(|line| line.trim_start().strip_prefix("at "))
            .filter(|place| !place.contains("/rustc/") && !place.contains("/library/"))
            .map(str::to_string)
            .collect()
    }

    /// The places the program names, run where it finds nothing by a relative path.
    fn run(&self) -> Vec<String> {
        let output = Command::new(self.ws.join("target/debug/app"))
            .current_dir(self.dir.join("cache"))
            .env("RUST_BACKTRACE", "1")
            .output()
            .unwrap();
        // What `file!()` says is what it says under Cargo.
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(text.contains("from src/main.rs"), "{text}");
        let far = format!("panicked at {}/far/src/lib.rs:3:5", self.dir.display());
        assert!(text.contains(&far), "{text}");
        Self::places(&output)
    }

    fn expected(&self) -> Vec<String> {
        let far = self.dir.join("far/src/lib.rs");
        vec![
            format!("{}:3:5", far.display()),
            "./kit/src/lib.rs:3:5".to_string(),
            "./src/part.rs:2:5".to_string(),
            "./src/main.rs:3:5".to_string(),
        ]
    }

    fn edit(&self, file: &str, text: &str) {
        let path = self.ws.join(file);
        let old = fs::read_to_string(&path).unwrap();
        fs::write(path, old + text).unwrap();
    }
}

#[test]
fn a_backtrace_names_the_lines_of_every_crate() {
    let project = Project::new();
    project.build();
    assert_eq!(project.run(), project.expected());

    let output = project.mitts(&["test", "--workspace", "--no-fail-fast"]);
    let places = Project::places(&output);
    for place in ["./src/part.rs:6:5", "./kit/tests/it.rs:3:5"] {
        assert!(places.iter().any(|p| p == place), "{place} in {places:#?}");
    }
    // The program and its objects are not those of its unit tests.
    assert_eq!(project.run(), project.expected());
}

/// The files the map names have to last as long as the program does.
#[test]
fn the_lines_stay_after_other_builds() {
    for incremental in ["1", "0"] {
        let project = Project {
            incremental,
            ..Project::new()
        };
        lines_stay_after_other_builds(&project);
    }
}

fn lines_stay_after_other_builds(project: &Project) {
    project.build();
    let app = fs::metadata(project.ws.join("target/debug/app")).unwrap();

    // Another crate, and a check of this one.
    project.edit("kit/tests/it.rs", "// edit\n");
    let output = project.mitts(&["test", "--workspace", "--no-run"]);
    assert!(output.status.success());
    assert!(project.mitts(&["check", "--workspace"]).status.success());
    assert_eq!(project.run(), project.expected());

    // A compile that fails leaves the program of the last one, with its objects.
    project.edit("src/main.rs", "fn broken( {}\n");
    assert!(!project.mitts(&["build"]).status.success());
    // One that ends in the linker, too.
    let main = "mod part;\nextern \"C\" { fn nowhere(); }\nfn main() { unsafe { nowhere() }; part::start(\"\") }\n";
    fs::write(project.ws.join("src/main.rs"), main).unwrap();
    assert!(!project.mitts(&["build"]).status.success());
    let now = fs::metadata(project.ws.join("target/debug/app")).unwrap();
    assert_eq!(now.modified().unwrap(), app.modified().unwrap());
    assert_eq!(project.run(), project.expected());

    let main = "mod part;\n\nfn main() {\n    part::start(file!())\n}\n";
    fs::write(project.ws.join("src/main.rs"), main).unwrap();
    project.build();
    assert_eq!(project.run().last().unwrap(), "./src/main.rs:4:5");
    // Only the objects of the last program are left, once the last test has it as well: what a
    // test has used is not compiled again for the next one.
    let output = project.mitts(&["test", "--workspace", "--no-run"]);
    assert!(output.status.success());
    let debug = project.ws.join("target/debug");
    let roots = [".mitts-objects", ".mitts-objects-1"].map(|root| debug.join(root));
    let units = roots.iter().flat_map(fs::read_dir).flatten();
    let units = units.map(|unit| unit.unwrap().path());
    let of_app = units.filter(|unit| {
        let name = unit.file_name().unwrap().to_string_lossy().into_owned();
        let mut files = fs::read_dir(unit).into_iter().flatten().flatten();
        name.starts_with("app-")
            && files.any(|file| file.path().extension().is_some_and(|e| e == "o"))
    });
    // The program and its unit tests.
    assert_eq!(of_app.count(), 2);
}

/// Each of these fails after the program was there, in its own way.
#[test]
fn a_failed_compile_of_another_kind_leaves_the_lines() {
    let nowhere = "mod part;\nextern \"C\" { fn nowhere(); }\nfn main() { unsafe { nowhere() }; part::start(\"\") }\n";
    // Its kind, that of the one that fails, the source of that one, and more arguments.
    for (first, second, source, arguments) in [
        // A build script is compiled in the same place just before.
        ("0", "0", nowhere, &[][..]),
        ("0", "1", "fn broken( {}\n", &[]),
        ("1", "0", nowhere, &[]),
        // The program is not stored.
        ("0", "0", nowhere, &["--no-cache"]),
        ("1", "1", nowhere, &["--no-cache"]),
    ] {
        let case = format!("{first} {second} {arguments:?}");
        let build = [&["build"][..], arguments].concat();
        let mut project = Project::new();
        fs::write(project.ws.join("build.rs"), "fn main() {}\n").unwrap();
        project.incremental = first;
        for edit in ["// one\n", "// two\n"] {
            project.edit("src/main.rs", edit);
            assert!(project.mitts(&build).status.success(), "{case}");
        }
        assert_eq!(project.run(), project.expected(), "{case}");

        project.incremental = second;
        project.edit("build.rs", "// Edited.\n");
        fs::write(project.ws.join("src/main.rs"), source).unwrap();
        assert!(!project.mitts(&build).status.success(), "{case}");
        // The files of its libraries are gone when they have been compiled the other way, and those
        // of an uncached build go with it.
        let has_libraries = first == second && arguments.is_empty();
        let own = if has_libraries { 0 } else { 2 };
        assert!(
            project.run().ends_with(&project.expected()[own..]),
            "{case}"
        );
    }
}

/// The directory for the objects of a program is taken while another process compiles it.
#[test]
fn builds_at_the_same_time_each_keep_their_objects() {
    let project = Project::new();
    project.build();
    let debug = project.ws.join("target/debug");
    let units = |root: &str| -> Vec<PathBuf> {
        let entries = fs::read_dir(debug.join(root)).into_iter().flatten();
        let paths = entries.map(|entry| entry.unwrap().path());
        paths.filter(|path| path.is_dir()).collect()
    };
    let [first] = &units(".mitts-objects")[..] else {
        panic!("one program");
    };
    let lock = first.with_extension("lock");
    let other = mitts::core::FileLock::try_acquire_exclusive(&lock).unwrap();
    assert!(other.is_some());
    project.edit("src/main.rs", "// edit\n");
    assert!(project.build().contains("compiled=1"));
    assert_eq!(units(".mitts-objects-1").len(), 1);
    assert_eq!(project.run(), project.expected());

    drop(other);
    project.edit("src/main.rs", "// more\n");
    assert!(project.build().contains("compiled=1"));
    assert_eq!(project.run(), project.expected());
    assert!(units(".mitts-objects-1").is_empty(), "its program is gone");
}

/// A stored program without its objects is compiled again.
#[test]
fn a_program_is_not_restored_without_its_objects() {
    let project = Project::new();
    project.build();
    let target = project.ws.join("target");
    assert!(project.build().contains("fast_lock=1"));
    fs::remove_file(target.join("mitts/build-dev.lock")).unwrap();
    assert!(project.build().contains("compiled=0"));

    fs::remove_file(target.join("mitts/build-dev.lock")).unwrap();
    fs::remove_dir_all(target.join("debug/.mitts-objects")).unwrap();
    assert!(project.build().contains("compiled=1"));
    assert_eq!(project.run(), project.expected());

    // One of them is enough.
    fs::remove_file(target.join("mitts/build-dev.lock")).unwrap();
    let units = fs::read_dir(target.join("debug/.mitts-objects")).unwrap();
    let mut units = units.map(|unit| unit.unwrap().path());
    let unit = units.find(|unit| unit.is_dir()).unwrap();
    let mut objects = fs::read_dir(unit).unwrap().map(|file| file.unwrap().path());
    let object = objects.find(|file| file.extension().is_some_and(|end| end == "o"));
    fs::remove_file(object.unwrap()).unwrap();
    assert!(project.build().contains("compiled=1"));
    assert_eq!(project.run(), project.expected());

    let clean = project.mitts(&["clean", "-p", "app"]);
    assert!(clean.status.success());
    let mut left = fs::read_dir(target.join("debug/.mitts-objects")).unwrap();
    assert!(left.all(|entry| !entry.unwrap().path().is_dir()));
    assert!(project.build().contains("compiled=1"));

    // They are nowhere else.
    for dir in ["deps", ".mitts-deps"] {
        let files = fs::read_dir(target.join("debug").join(dir));
        let files = files.into_iter().flatten().flatten();
        let names = files.map(|file| file.file_name().into_string().unwrap());
        let objects: Vec<_> = names.filter(|name| name.ends_with(".o")).collect();
        assert!(objects.is_empty(), "{dir}: {objects:?}");
    }
}

/// `dsymutil` follows the same map: the bundle had no line of the project.
#[test]
fn a_dsym_bundle_has_the_lines() {
    let project = Project::new();
    let profile = "\n[profile.dev]\nsplit-debuginfo = \"packed\"\n";
    project.edit("Cargo.toml", profile);
    project.build();
    assert!(project.ws.join("target/debug/app.dSYM").is_dir());
    assert_eq!(project.run(), project.expected());
}

/// The dependency directory keeps its files from one build to the next, for the map and so that
/// they need not be made again.
#[test]
fn unchanged_dependency_files_stay() {
    use std::os::unix::fs::MetadataExt;
    let project = Project::new();
    let build = || {
        let output = project.mitts(&["test", "--workspace", "--no-run"]);
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{text}");
    };
    build();
    let files = || {
        let dir = project.ws.join("target/debug/.mitts-deps");
        let mut files: Vec<(String, u64)> = fs::read_dir(dir)
            .unwrap()
            .map(|file| file.unwrap())
            .map(|file| (file.file_name(), file.metadata().unwrap().ino()))
            .map(|(name, inode)| (name.into_string().unwrap(), inode))
            .filter(|(name, _)| !name.starts_with('.'))
            .collect();
        files.sort();
        files
    };
    let before = files();
    assert_eq!(before.len(), 4, "{before:?}");
    project.edit("kit/src/lib.rs", "pub fn more() {}\n");
    build();
    let after = files();
    let same = |name: &str| {
        let of = |files: &[(String, u64)]| -> Vec<(String, u64)> {
            let of_crate = files.iter().filter(|(file, _)| file.starts_with(name));
            of_crate.cloned().collect()
        };
        of(&before) == of(&after)
    };
    assert_eq!(after.len(), 4, "{after:?}");
    assert!(same("libfar-") && !same("libkit-"), "{before:?}\n{after:?}");
}
