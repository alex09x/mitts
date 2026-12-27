/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A variable of the environment compiles crates again only when rustc gets another command for
//! them (issues 438 and 439), and the configuration is read from every directory above.

#[path = "support/native_project.rs"]
mod native_project;

use native_project::*;
use std::path::{Path, PathBuf};
use std::process::Command;

const CONFIG: &str = "[source.crates-io]\nreplace-with = \"vendored\"\n\
                      [source.vendored]\ndirectory = \"<DIR>/vendor\"\n";

/// A program with a build script, a library and a procedural macro of its own, and `reg` of a
/// registry: five units.
fn project() -> Project {
    let app =
        "[dependencies]\nleaf = { path = \"leaf\" }\nmac = { path = \"mac\" }\nreg = \"0.1\"\n\
               [workspace]\nmembers = [\"leaf\", \"mac\"]\n";
    let main =
        "fn main() { mac::nothing!(); println!(\"{} {}\", leaf::A + reg::B, env!(\"SAID\")) }\n";
    // As Cargo, whatever stands in the environment.
    let script = "fn main() {\n\
                      println!(\"cargo:rerun-if-changed=build.rs\");\n\
                      println!(\"cargo:rustc-env=SAID={}\", std::env::var(\"TARGET\").unwrap());\n\
                  }\n";
    let mac = "extern crate proc_macro;\n\
               #[proc_macro]\n\
               pub fn nothing(_: proc_macro::TokenStream) -> proc_macro::TokenStream {\n\
                   Default::default()\n\
               }\n";
    let project = Project::new(&[
        ("ws/Cargo.toml", &manifest("app", app)),
        ("ws/.cargo/config.toml", CONFIG),
        ("ws/src/main.rs", main),
        ("ws/build.rs", script),
        ("ws/leaf/Cargo.toml", &manifest("leaf", "")),
        ("ws/leaf/src/lib.rs", "pub const A: u32 = 1;\n"),
        (
            "ws/mac/Cargo.toml",
            &manifest("mac", "[lib]\nproc-macro = true\n"),
        ),
        ("ws/mac/src/lib.rs", mac),
        ("vendor/reg/Cargo.toml", &manifest("reg", "")),
        ("vendor/reg/src/lib.rs", "pub const B: u32 = 1;\n"),
    ]);
    vendored(
        &project.dir.join("vendor/reg"),
        &["Cargo.toml", "src/lib.rs"],
    );
    project
}

fn host() -> String {
    let rustc = std::env::var("RUSTC").unwrap_or("rustc".to_string());
    let output = Command::new(rustc).arg("-vV").output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let host = text.lines().find_map(|line| line.strip_prefix("host: "));
    host.unwrap().to_string()
}

fn units(project: &Project, args: &[&str], variables: &[(&str, &str)]) -> usize {
    compiled(&project.mitts_with(args, variables))
}

#[test]
fn a_variable_that_changes_nothing_compiles_nothing() {
    let project = project();
    let host = host();
    let of_host = |end: &str| {
        let host = host.to_uppercase().replace('-', "_");
        format!("CARGO_TARGET_{host}_{end}")
    };
    let build = ["build", "-v", "--target", &host];
    assert_eq!(units(&project, &build, &[]), 4);
    let dir = project.dir.join("elsewhere").display().to_string();
    for (name, value) in [
        // What the target, the flags and the wrappers come to is the same.
        ("CARGO_BUILD_TARGET", host.as_str()),
        ("CARGO_BUILD_RUSTFLAGS", ""),
        ("CARGO_ENCODED_RUSTFLAGS", ""),
        ("RUSTFLAGS", ""),
        ("CARGO_BUILD_RUSTC_WRAPPER", ""),
        ("RUSTC_WORKSPACE_WRAPPER", ""),
        ("RUSTC_WRAPPER", ""),
        // So is the profile, or it is another one.
        ("CARGO_PROFILE_DEV_OPT_LEVEL", "0"),
        ("CARGO_PROFILE_DEV_PANIC", ""),
        ("CARGO_PROFILE_RELEASE_LTO", "fat"),
        ("CARGO_PROFILE_BENCH_OPT_LEVEL", "2"),
        // rustc does not get these.
        ("CARGO_BUILD_BUILD_DIR", &dir),
        ("CARGO_BUILD_RUSTDOCFLAGS", "-D warnings"),
        ("CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS", "allow"),
        ("CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_LINKER", "wasm-ld"),
        (&of_host("RUNNER"), "env"),
        ("CLIPPY_CONF_DIR", &dir),
        ("CLIPPY_DISABLE_DOCS_LINKS", "1"),
        ("RUSTDOCFLAGS", "-D warnings"),
        // Other programs.
        ("CARGO_HUSKY_DONT_INSTALL_HOOKS", "1"),
        ("CARGO_MAKE_TASK", "build"),
        ("HOST", "db.example"),
        ("PROFILE", "staging"),
        ("RUST_VERSION", "1.90"),
        ("TARGET", "production"),
    ] {
        assert_eq!(units(&project, &build, &[(name, value)]), 0, "{name}");
    }
}

#[test]
fn a_variable_that_changes_the_command_is_not_ignored() {
    let project = project();
    let build = ["build", "-v"];
    assert_eq!(units(&project, &build, &[]), 4);
    let of_host = |end: &str| {
        let host = host().to_uppercase().replace('-', "_");
        format!("CARGO_TARGET_{host}_{end}")
    };
    for (name, value) in [
        ("CARGO_BUILD_RUSTFLAGS", "--cfg one"),
        ("CARGO_ENCODED_RUSTFLAGS", "--cfg\u{1f}two"),
        ("RUSTFLAGS", "--cfg three"),
        (&of_host("RUSTFLAGS"), "--cfg four"),
        ("CARGO_PROFILE_DEV_CODEGEN_UNITS", "7"),
        ("CARGO_PROFILE_DEV_DEBUG", "0"),
        ("CARGO_PROFILE_DEV_DEBUG_ASSERTIONS", "false"),
        ("CARGO_PROFILE_DEV_OPT_LEVEL", "1"),
        ("CARGO_PROFILE_DEV_OVERFLOW_CHECKS", "false"),
        ("CARGO_PROFILE_DEV_PANIC", "abort"),
        ("CARGO_PROFILE_DEV_BUILD_OVERRIDE_OPT_LEVEL", "2"),
        ("CARGO_INCREMENTAL", "0"),
        ("RUSTC_BOOTSTRAP", "1"),
    ] {
        assert_ne!(units(&project, &build, &[(name, value)]), 0, "{name}");
        // Back to what it was: the versions of the project's own crates have been replaced.
        project.mitts(&["build"]);
    }
}

/// The files go to `target/<triple>`, but what rustc makes of a dependency is the same.
#[test]
fn a_dependency_is_shared_with_a_build_that_names_the_host() {
    let project = project();
    assert_eq!(units(&project, &["build", "-v"], &[]), 4);
    let host = host();
    for (args, variables) in [
        (&["build", "-v", "--target", &host][..], &[][..]),
        (&["build", "-v"], &[("CARGO_BUILD_TARGET", host.as_str())]),
    ] {
        project.mitts(&["clean"]);
        assert_eq!(units(&project, args, variables), 3, "{args:?}");
    }
}

#[test]
fn what_clippy_is_told_is_for_clippy_only() {
    let project = project();
    let clippy = ["clippy", "-v"];
    let links = [("CLIPPY_DISABLE_DOCS_LINKS", "1")];
    project.mitts(&["build"]);
    assert_ne!(units(&project, &clippy, &[]), 0);
    assert_eq!(units(&project, &clippy, &[]), 0);
    assert_ne!(units(&project, &clippy, &links), 0);
    project.write("ws/clippy.toml", "too-many-lines-threshold = 7\n");
    assert_ne!(units(&project, &clippy, &links), 0);
    assert_eq!(units(&project, &["build", "-v"], &links), 0);
}

#[cfg(unix)]
#[test]
fn a_build_does_not_read_what_clippy_is_told() {
    use std::os::unix::fs::PermissionsExt;
    let project = project();
    project.write("ws/clippy.toml", "");
    let nobody = std::fs::Permissions::from_mode(0o000);
    std::fs::set_permissions(project.dir.join("ws/clippy.toml"), nobody).unwrap();
    assert_eq!(units(&project, &["build", "-v"], &[]), 4);
}

/// As with Cargo: with a named target, `RUSTFLAGS` are for the target, also when it is the host.
#[test]
fn what_is_built_for_the_host_has_no_flags_of_a_named_target() {
    let probe = "pub const PROBE: bool = cfg!(probe);\n";
    let script = "fn main() {\n\
                      println!(\"cargo:rerun-if-changed=build.rs\");\n\
                      println!(\"cargo:rustc-env=SAID={}\", cfg!(probe));\n\
                  }\n";
    let app = "[dependencies]\nhelper = { path = \"helper\" }\nreg = \"0.1\"\n\
               [build-dependencies]\nhelper = { path = \"helper\" }\n\
               [workspace]\nmembers = [\"helper\"]\n";
    let project = Project::new(&[
        ("ws/Cargo.toml", &manifest("app", app)),
        ("ws/.cargo/config.toml", CONFIG),
        (
            "ws/build.rs",
            &script.replace("cfg!(probe)", "helper::PROBE"),
        ),
        (
            "ws/src/main.rs",
            "fn main() { println!(\"{} {} {}\", helper::PROBE, env!(\"SAID\"), reg::SAID) }\n",
        ),
        ("ws/helper/Cargo.toml", &manifest("helper", "")),
        ("ws/helper/src/lib.rs", probe),
        ("vendor/reg/Cargo.toml", &manifest("reg", "")),
        ("vendor/reg/build.rs", script),
        (
            "vendor/reg/src/lib.rs",
            "pub const SAID: &str = env!(\"SAID\");\n",
        ),
    ]);
    let files = ["Cargo.toml", "build.rs", "src/lib.rs"];
    vendored(&project.dir.join("vendor/reg"), &files);
    let host = host();
    let said = |target: Option<&str>| {
        // The dependency and its script stay in the cache.
        project.mitts(&["clean"]);
        let named = target.map(|target| ["--target", target]);
        let args: Vec<&str> = ["build"]
            .into_iter()
            .chain(named.into_iter().flatten())
            .collect();
        project.mitts_with(&args, &[("RUSTFLAGS", "--cfg probe")]);
        let dir = project.dir.join("ws/target").join(target.unwrap_or(""));
        let app = format!("debug/app{}", std::env::consts::EXE_SUFFIX);
        let output = Command::new(dir.join(app)).output().unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    assert_eq!(said(None), "true true true");
    assert_eq!(said(Some(&host)), "true false false");
    assert_eq!(said(None), "true true true");
}

#[test]
fn a_build_script_is_compiled_again_without_unstable_features() {
    let project = Project::new(&[
        (
            "ws/Cargo.toml",
            &manifest("app", "[dependencies]\nreg = \"0.1\"\n"),
        ),
        ("ws/.cargo/config.toml", CONFIG),
        ("ws/src/main.rs", "fn main() {}\n"),
        ("vendor/reg/Cargo.toml", &manifest("reg", "")),
        ("vendor/reg/build.rs", "#![feature(test)]\nfn main() {}\n"),
        ("vendor/reg/src/lib.rs", ""),
    ]);
    let files = ["Cargo.toml", "build.rs", "src/lib.rs"];
    vendored(&project.dir.join("vendor/reg"), &files);
    project.mitts_with(&["build"], &[("RUSTC_BOOTSTRAP", "1")]);
    project.mitts(&["clean"]);
    let (is_success, text) = project.try_mitts(&["build"], &[]);
    assert!(is_success == is_nightly(), "{text}");
}

/// A stable toolchain says that it ignores the setting, so it has been read (issue 440).
#[test]
fn a_setting_in_a_directory_above_the_project_is_read() {
    let project = Project::new(&[
        ("ws/Cargo.toml", &manifest("app", "")),
        ("ws/src/main.rs", "fn main() {}\n"),
        ("ws/sub/file", ""),
        (".cargo/config.toml", "[unstable]\nbuild-std = [\"core\"]\n"),
    ]);
    let text = project.mitts(&["-C", "sub", "build"]);
    if !is_nightly() {
        assert!(text.contains("`unstable.build-std` from"), "{text}");
    }
}

/// The files in `dir` and the directories below.
fn files(dir: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap());
    let below = |entry: std::fs::DirEntry| match entry.file_type().unwrap().is_dir() {
        true => files(&entry.path()),
        false => vec![entry.path()],
    };
    entries.flat_map(below).collect()
}

fn is_nightly() -> bool {
    let version = Command::new("rustc").arg("-V").output().unwrap();
    let version = String::from_utf8(version.stdout).unwrap();
    version.contains("nightly") || version.contains("-dev")
}

/// Each version of a crate has some small files of its own beside what it compiles to.
#[test]
fn an_edit_leaves_no_files_of_the_version_before() {
    let project = project();
    let edit = |n: usize| {
        project.write("ws/leaf/src/lib.rs", &format!("pub const A: u32 = {n};\n"));
        project.mitts(&["test", "--no-run"]);
        files(&project.dir.join("ws/target/debug/.mitts-store")).len()
    };
    let first: Vec<usize> = (1..3).map(edit).collect();
    let later: Vec<usize> = (3..6).map(edit).collect();
    assert!(later.iter().all(|n| *n == first[1]), "{first:?} {later:?}");
}

/// The cleaning of the store stays in the store, and leaves files with other names alone.
#[cfg(unix)]
#[test]
fn a_link_in_the_store_leads_the_cleaning_nowhere() {
    use std::fs;
    use std::time::{Duration, SystemTime};
    let project = project();
    project.mitts(&["build"]);
    let store = project.dir.join("ws/target/debug/.mitts-store");
    let elsewhere = project.dir.join("elsewhere");
    let key = "ab".repeat(32);
    let old = |file: &Path| {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "text").unwrap();
        let month_ago = SystemTime::now() - Duration::from_secs(30 * 24 * 3600);
        let file = fs::File::options().write(true).open(file).unwrap();
        file.set_modified(month_ago).unwrap();
    };
    fs::rename(store.join("cas/metadata"), &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, store.join("cas/metadata")).unwrap();
    let manifests = store.join("ac/manifests");
    let mut moved = Vec::new();
    for shard in fs::read_dir(&manifests).unwrap() {
        let shard = shard.unwrap().path();
        let to = project
            .dir
            .join("manifests")
            .join(shard.file_name().unwrap());
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::rename(&shard, &to).unwrap();
        std::os::unix::fs::symlink(&to, &shard).unwrap();
        moved.push(files(&to));
    }
    let edit = |n: usize| {
        project.write("ws/leaf/src/lib.rs", &format!("pub const A: u32 = {n};\n"));
        project.mitts(&["build"]);
    };
    edit(2);
    for file in moved.iter().flatten() {
        assert!(file.exists(), "{file:?}");
    }

    let theirs = [
        elsewhere.join(format!("{key}.toml")),
        elsewhere.join("ab/ab/ab").join(format!("{key}.toml")),
        elsewhere.join("list"),
        store.join("ac/ws_leak/notes.txt"),
        store.join("cas/artifacts/notes-of-mine.txt"),
    ];
    let ours = store.join("ac/ws_leak").join(&key);
    theirs.iter().chain([&ours]).for_each(|file| old(file));
    // This one has two names, as a file of the store that was given a name.
    fs::hard_link(&theirs[4], store.join("cas/artifacts/notes")).unwrap();
    let _ = fs::remove_file(store.join("records"));
    std::os::unix::fs::symlink(&theirs[2], store.join("records")).unwrap();
    fs::remove_file(store.join(".swept")).unwrap();
    edit(3);
    assert!(!ours.exists(), "the store has not been cleaned");
    for file in theirs {
        assert_eq!(
            fs::read_to_string(&file).ok().as_deref(),
            Some("text"),
            "{file:?}"
        );
    }
    assert!(fs::symlink_metadata(store.join("records"))
        .unwrap()
        .is_file());
}
