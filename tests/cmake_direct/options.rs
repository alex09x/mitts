// Mitts Build — CMake cross-worktree header selection.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{build, fs, project};

#[test]
fn unportable_diagnostics_do_not_force_an_unchanged_local_compile() {
    if std::env::var_os("MITTS_TEST_DIRECT").is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    for name in ["a", "b"] {
        let root = tmp.path().join(name);
        project(&root);
        let lists = root.join("CMakeLists.txt");
        let text = fs::read_to_string(&lists).unwrap();
        fs::write(
            lists,
            text + "target_compile_options(app PRIVATE -fdiagnostics-color)\n",
        )
        .unwrap();
        fs::write(
            root.join("main.cpp"),
            "#include <value.h>\n[[deprecated]] int f(){return VALUE;}\nint main(){return f();}",
        )
        .unwrap();
        assert!(build(&root, 5).contains("warning:"));
        assert!(build(&root, 5).contains("(0 ran, 0 from cache"));
        fs::write(root.join("fallback/value.h"), "#define VALUE 7\n").unwrap();
        assert!(build(&root, 7).contains("warning:"));
    }
}

#[test]
fn explicit_source_root_includes_sibling_projects_but_not_unrelated_roots() {
    if std::env::var_os("MITTS_TEST_DIRECT").is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    for (name, value, hit) in [("first", 1, false), ("other", 1, true), ("edit", 2, false)] {
        let repo = tmp.path().join(name);
        let src = repo.join("project");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir(repo.join("sibling")).unwrap();
        fs::write(
            src.join("CMakeLists.txt"),
            "cmake_minimum_required(VERSION 3.16)\nproject(test CXX)\n\
             add_subdirectory(../sibling tools)\n",
        )
        .unwrap();
        fs::write(
            repo.join("sibling/CMakeLists.txt"),
            "add_executable(app main.cpp)\n",
        )
        .unwrap();
        fs::write(
            repo.join("sibling/main.cpp"),
            format!("int main(){{return {value};}}\n"),
        )
        .unwrap();
        let run = |dir: &std::path::Path| {
            std::process::Command::new(env!("CARGO_BIN_EXE_mitts"))
                .args(["cmake", "build", "--portable"])
                .env_remove("LD_LIBRARY_PATH")
                .env("CXX", "g++")
                .env("MITTS_CACHE_DIR", tmp.path().join("cache"))
                .env("MITTS_CMAKE_SOURCE_ROOT", dir)
                .current_dir(&src)
                .output()
                .unwrap()
        };
        let out = run(&repo);
        assert!(out.status.success(), "{out:?}");
        let log = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
        assert_eq!(log.contains("(direct portable)"), hit, "{log}");
        let code = std::process::Command::new(src.join("build/tools/app"))
            .status()
            .unwrap()
            .code();
        assert_eq!(code, Some(value));
        assert!(!run(&repo.join("sibling")).status.success());
    }
}

#[test]
fn clock_objects_are_local_and_still_track_optional_headers() {
    if std::env::var_os("MITTS_TEST_DIRECT").is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    for name in ["original", "copy"] {
        let root = tmp.path().join(name);
        project(&root);
        fs::write(
            root.join("main.cpp"),
            "#include <value.h>\n#if __has_include(<optional.h>)\n#include <optional.h>\n\
             #else\n#define EXTRA 0\n#endif\nconst char *stamp = __TIME__;\n\
             int main(){return VALUE+EXTRA+(stamp[0]==0);}\n",
        )
        .unwrap();
        let first = build(&root, 5);
        assert!(first.contains("Building CXX object") && !first.contains("portable)"));
        let warm = build(&root, 5);
        assert!(warm.contains("(0 ran, 0 from cache"), "{warm}");
        fs::write(root.join("first/optional.h"), "#define EXTRA 3\n").unwrap();
        build(&root, 8);
        fs::remove_file(root.join("build/CMakeFiles/app.dir/main.cpp.o")).unwrap();
        let missing = build(&root, 8);
        assert!(missing.contains("Building CXX object") && !missing.contains("portable)"));
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn opencv_options_reuse_only_the_same_instruction_set() {
    if std::env::var_os("MITTS_TEST_DIRECT").is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    for (name, simd, hit) in [
        ("first", "-msse3", false),
        ("second", "-msse3", true),
        ("third", "-mavx2", false),
    ] {
        let root = tmp.path().join(name);
        project(&root);
        let lists = root.join("CMakeLists.txt");
        let mut text = fs::read_to_string(&lists).unwrap();
        text.push_str(&format!(
            "target_compile_options(app PRIVATE -W -Wimplicit-fallthrough=3 \
             -fdiagnostics-show-option -fomit-frame-pointer -ffunction-sections \
             -fdata-sections -msse -msse2 {simd})\n"
        ));
        fs::write(lists, text).unwrap();
        let log = build(&root, 5);
        assert_eq!(log.contains("(direct portable)"), hit, "{log}");
    }
}
