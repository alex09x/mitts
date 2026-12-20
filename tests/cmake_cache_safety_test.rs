// Mitts Build — CMake header precedence and concurrent initial configure.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

fn project() -> Option<tempfile::TempDir> {
    for program in ["cmake", "g++"] {
        Command::new(program).arg("--version").output().ok()?;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for dir in ["first/api", "fallback/api"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    fs::write(
        root.join("CMakeLists.txt"),
        "cmake_minimum_required(VERSION 3.16)\nproject(order CXX)\n\
         add_executable(app main.cpp)\ntarget_include_directories(app PRIVATE first fallback)\n",
    )
    .unwrap();
    fs::write(
        root.join("main.cpp"),
        "#include <api/value.h>\nint main(){return VALUE;}\n",
    )
    .unwrap();
    fs::write(root.join("fallback/api/value.h"), "#define VALUE 42\n").unwrap();
    Some(temp)
}

fn command(root: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_mitts"));
    c.current_dir(root)
        .env("MITTS_CACHE_DIR", root.join("cache"))
        .env("CXX", "g++")
        .args(["cmake", "build", "-v"]);
    c
}

fn check(root: &Path, flags: &[&str], expected: i32) {
    let result = command(root).args(flags).output().unwrap();
    assert!(result.status.success(), "{result:?}");
    let status = Command::new(root.join("build/app")).status().unwrap();
    assert_eq!(status.code(), Some(expected), "{result:?}");
}

fn shadow(flags: &[&str], remove_build: bool) {
    let Some(temp) = project() else { return };
    let root = temp.path();
    check(root, flags, 42);
    if remove_build {
        fs::remove_dir_all(root.join("build")).unwrap();
    }
    let new = root.join("first/api/value.h");
    fs::write(&new, "#define VALUE 81\n").unwrap();
    check(root, flags, 81);
    fs::remove_file(new).unwrap();
    check(root, flags, 42);
}

#[test]
fn a_new_earlier_header_invalidates_the_local_snapshot() {
    shadow(&[], false);
    shadow(&["--single-pass"], false);
}

#[test]
fn a_new_earlier_header_invalidates_a_clean_restore() {
    shadow(&["--single-pass"], true);
    shadow(&[], true);
}

#[test]
fn optional_header_appearance_and_removal_change_the_cached_result() {
    for flags in [&[][..], &["--single-pass"][..]] {
        let Some(temp) = project() else { return };
        let root = temp.path();
        fs::write(
            root.join("main.cpp"),
            "#if __has_include(<api/opt.h>)\n#include <api/opt.h>\n#else\n#define VALUE 42\n#endif\n\
             int main(){return VALUE;}\n",
        )
        .unwrap();
        check(root, flags, 42);
        let optional = root.join("first/api/opt.h");
        fs::write(&optional, "#define VALUE 81\n").unwrap();
        check(root, flags, 81);
        fs::remove_file(&optional).unwrap();
        fs::remove_dir_all(root.join("build")).unwrap();
        check(root, flags, 42);
    }
}

#[test]
fn simultaneous_first_builds_configure_only_once() {
    let Some(temp) = project() else { return };
    let root = temp.path();
    let wrapper = root.join("configure");
    fs::write(
        &wrapper,
        "#!/bin/sh\necho started >> entered\nsleep 0.15\nexec cmake \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    let start = || command(root).env("MITTS_CMAKE", &wrapper).spawn().unwrap();
    let (mut a, mut b) = (start(), start());
    let results = [a.wait().unwrap(), b.wait().unwrap()];
    assert_eq!(
        fs::read_to_string(root.join("entered")).unwrap(),
        "started\n"
    );
    assert!(results.iter().all(|status| status.success()));
    assert_eq!(
        Command::new(root.join("build/app"))
            .status()
            .unwrap()
            .code(),
        Some(42)
    );
}
