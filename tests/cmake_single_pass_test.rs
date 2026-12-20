// Mitts Build — CMake dependency-only and location-sensitive compiles.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

#![cfg(target_os = "linux")]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn build(dir: &Path, flags: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(dir)
        .env("MITTS_CACHE_DIR", dir.join("cache"))
        .env("LC_ALL", "C")
        .env("CXX", "g++")
        .args(["cmake", "build", "-v"])
        .args(flags)
        .output()
        .unwrap()
}

fn success(dir: &Path, flags: &[&str]) -> String {
    let out = build(dir, flags);
    let log = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
    assert!(out.status.success(), "{log}");
    log
}

fn available() -> bool {
    ["g++", "cmake"]
        .iter()
        .all(|program| Command::new(program).arg("--version").output().is_ok())
}

fn run(dir: &Path) -> Vec<u8> {
    let result = Command::new(dir.join("build/app")).output().unwrap();
    assert!(result.status.success());
    result.stdout
}

#[test]
fn large_cold_target_defers_only_new_compiles_and_indexes_edits() {
    if !available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut project = String::from(
        "cmake_minimum_required(VERSION 3.16)\nproject(batch CXX)\n\
         add_library(small STATIC small.cpp)\nadd_executable(app main.cpp",
    );
    fs::write(dir.join("small.cpp"), "int small() {return 0;}\n").unwrap();
    for i in 0..32 {
        project.push_str(&format!(" unit{i}.cpp"));
        fs::write(
            dir.join(format!("unit{i}.cpp")),
            format!("int f{i}(){{return {i};}}\n"),
        )
        .unwrap();
    }
    fs::write(dir.join("CMakeLists.txt"), project + ")\n").unwrap();
    fs::write(
        dir.join("main.cpp"),
        "#include <cstdio>\n#include \"value.h\"\nint main(){puts(VALUE);}\n",
    )
    .unwrap();
    let header = dir.join("value.h");
    fs::write(&header, "#define VALUE \"cold\"\n").unwrap();
    let small = success(dir, &["--target", "small"]);
    assert!(!small.contains("defer text index"), "{small}");
    let args = ["--target", "app", "-j4"];
    let cold = success(dir, &args);
    assert!(cold.contains("defer text index"), "{cold}");
    assert_eq!(run(dir), b"cold\n");
    fs::write(&header, "#define VALUE \"warm\"\n").unwrap();
    let change = success(dir, &args);
    assert!(!change.contains("defer text index"), "{change}");
    assert_eq!(run(dir), b"warm\n");
    fs::write(&header, "#define VALUE \"warm\"\n#define UNUSED 2\n").unwrap();
    let neutral = success(dir, &args);
    assert!(neutral.contains("(preprocessed)"), "{neutral}");
    assert_eq!(run(dir), b"warm\n");
    fs::write(&header, "#define VALUE \"cold\"\n").unwrap();
    assert!(success(dir, &args).contains("(cached)"));
    assert_eq!(run(dir), b"cold\n");
    let portable = success(dir, &["--target", "app", "--portable", "-j4"]);
    assert!(!portable.contains("defer text index"));
    assert_eq!(run(dir), b"cold\n");
}

#[test]
fn single_pass_tracks_headers_restores_objects_and_preserves_errors() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("CMakeLists.txt"),
        "cmake_minimum_required(VERSION 3.16)\nproject(probe CXX)\n\
         add_executable(app main.cpp)\ntarget_compile_options(app PRIVATE -Wall -Werror)\n",
    )
    .unwrap();
    let flags = ["--single-pass"];
    let src = dir.join("main.cpp");
    let header = dir.join("value.h");
    fs::write(
        &src,
        "#include \"value.h\"\n#include <cstdio>\nint main(){puts(VALUE);}\n",
    )
    .unwrap();
    fs::write(&header, "#define VALUE \"one\"\n").unwrap();
    success(dir, &flags);
    assert_eq!(run(dir), b"one\n");
    let object = dir.join("build/CMakeFiles/app.dir/main.cpp.o");
    let original = fs::read(&object).unwrap();
    fs::remove_file(&object).unwrap();
    assert!(success(dir, &flags).contains("(cached)"));
    assert!(fs::read(&object).unwrap() == original);
    fs::write(&header, "#define VALUE \"two\"\n").unwrap();
    success(dir, &flags);
    assert_eq!(run(dir), b"two\n");
    fs::write(&header, "#define VALUE \"one\"\n").unwrap();
    assert!(success(dir, &flags).contains("(cached)"));
    assert_eq!(run(dir), b"one\n");
    fs::write(
        &src,
        "int main(int n, char**){\n if(n)\n   return n;\n   return 0;\n}\n",
    )
    .unwrap();
    let out = build(dir, &flags);
    assert!(!out.status.success());
    let log = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
    assert!(log.contains("misleading-indentation"), "{log}");
    for other in ["--portable", "--no-cache"] {
        let result = build(dir, &["--single-pass", other]);
        assert!(String::from_utf8_lossy(&result.stderr).contains("cannot be used with"));
    }
}

#[test]
fn identical_preprocessed_text_must_not_hide_a_changed_source_column() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("CMakeLists.txt"),
        "cmake_minimum_required(VERSION 3.16)\nproject(probe CXX)\n\
         add_executable(app main.cpp)\ntarget_compile_options(app PRIVATE -std=c++20)\n",
    )
    .unwrap();
    let src = dir.join("main.cpp");
    let mut first = None;
    for name in ["M", "LONGER_MACRO_NAME"] {
        let text = format!(
            "#include <source_location>\n#include <cstdio>\n#define {name} 1\n\
             int main(){{printf(\"%d %u\\n\", {name}, std::source_location::current().column());}}\n"
        );
        fs::write(&src, text).unwrap();
        let reference = dir.join("ref");
        let status = Command::new("g++")
            .args(["-std=c++20", "main.cpp", "-o", "ref"])
            .current_dir(dir)
            .output()
            .unwrap();
        if !status.status.success() && first.is_none() {
            return; // The system compiler may lack C++20 source_location.
        }
        assert!(status.status.success());
        let expected = Command::new(&reference).output().unwrap().stdout;
        if let Some(value) = &first {
            assert_ne!(value, &expected);
        }
        first = Some(expected.clone());
        success(dir, &[]);
        assert_eq!(run(dir), expected);
    }
}
