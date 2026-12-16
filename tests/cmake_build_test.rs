/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts cmake build` (experimental, Linux) on a small C/C++ project: a generated header,
//! a static and a shared library and an executable. Cold, no-op, a header change, a clean
//! build directory from the cache, a source change and its revert, and a CMakeLists.txt
//! change that makes CMake configure again. Skipped where CMake or a C++ compiler is missing.
#![cfg(target_os = "linux")]

use std::fs;
use std::path::Path;
use std::process::Command;

fn have(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Runs `mitts cmake build ARGS` in `project` and returns its combined output.
fn build(project: &Path, cache: &Path, args: &[&str]) -> String {
    invoke(Path::new(env!("CARGO_BIN_EXE_mitts")), project, cache, args)
}

fn invoke(exe: &Path, project: &Path, cache: &Path, args: &[&str]) -> String {
    let out = Command::new(exe)
        .args(["cmake", "build"])
        .args(args)
        .current_dir(project)
        .env("MITTS_CACHE_DIR", cache)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .output()
        .expect("run mitts");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "mitts cmake build failed:\n{text}");
    text
}

fn summary(text: &str) -> &str {
    let line = text
        .lines()
        .rfind(|l| l.contains("cmake build in"))
        .expect("summary line");
    &line[line.find('(').expect("counts")..]
}

fn run(binary: &Path) -> String {
    let out = Command::new(binary).output().expect("run built program");
    assert!(out.status.success());
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write_project(dir: &Path) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::create_dir_all(dir.join("include")).unwrap();
    let files = [
        (
            "CMakeLists.txt",
            "cmake_minimum_required(VERSION 3.16)\nproject(demo C CXX)\n\
             add_custom_command(OUTPUT ${CMAKE_BINARY_DIR}/gen.h\n  \
             COMMAND ${CMAKE_COMMAND} -E copy ${CMAKE_SOURCE_DIR}/gen.h.in ${CMAKE_BINARY_DIR}/gen.h\n  \
             DEPENDS ${CMAKE_SOURCE_DIR}/gen.h.in)\n\
             add_library(core STATIC src/core.cpp src/util.c ${CMAKE_BINARY_DIR}/gen.h)\n\
             target_include_directories(core PUBLIC include ${CMAKE_BINARY_DIR})\n\
             add_library(shared SHARED src/shared.cpp)\n\
             set_target_properties(shared PROPERTIES VERSION 1.2.3 SOVERSION 1)\n\
             add_executable(app src/main.cpp)\n\
             target_link_libraries(app core shared pthread)\n",
        ),
        ("gen.h.in", "#define GEN 7\n"),
        ("include/core.h", "int core_value();\nextern \"C\" int util_value();\n"),
        (
            "src/core.cpp",
            "#include \"core.h\"\n#include \"gen.h\"\n#include <string>\n\
             int core_value() { return std::string(\"abc\").size() + GEN; }\n",
        ),
        ("src/util.c", "int util_value(void) { return 5; }\n"),
        ("src/shared.cpp", "int shared_value() { return 100; }\n"),
        (
            "src/main.cpp",
            "#include <cstdio>\n#include \"core.h\"\nint shared_value();\n\
             int main() { std::printf(\"%d\\n\", core_value() + util_value() + shared_value()); }\n",
        ),
    ];
    for (name, text) in files {
        fs::write(dir.join(name), text).unwrap();
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn switching_to_mitts_link_relinks_only_the_requested_targets() {
    use std::os::unix::fs::PermissionsExt;
    if !have("cmake") || !have("g++") || !have("ld.bfd") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("demo with spaces");
    let cache = tmp.path().join("store");
    write_project(&project);
    fs::write(
        project.join("src/util.c"),
        "#include <stdio.h>\nint util_value(void) { return stderr ? 5 : 0; }\n",
    )
    .unwrap();
    let app = project.join("build/app");
    let exe = tmp.path().join("mitts");
    let sidecar = tmp.path().join("mitts-link");
    fs::copy(env!("CARGO_BIN_EXE_mitts"), &exe).unwrap();
    // Use a recording double in CI, or the real binary in the Linux linker lane.
    let script =
        "#!/bin/sh\necho called >> links.log\nexec \"${MITTS_TEST_CMAKE_LINKER:-ld.bfd}\" \"$@\"\n";
    fs::write(&sidecar, script).unwrap();
    fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o755)).unwrap();
    let build = |args: &[&str]| invoke(&exe, &project, &cache, args);
    let calls = || {
        fs::read_to_string(project.join("build/links.log"))
            .unwrap()
            .lines()
            .count()
    };
    build(&[]);
    assert_eq!(run(&app), "115");
    let args = ["--linker=mitts", "--target", "app", "-v"];
    let linked = build(&args);
    assert!(linked.contains("Mitts Link"), "{linked}");
    assert!(linked.lines().any(|l| l.ends_with(" -fPIC")), "{linked}");
    assert_eq!(calls(), 2);
    assert_eq!(run(&app), "115");
    let warm = build(&args);
    assert!(warm.contains("(0 ran,"), "{warm}");
    // A no-op must not need a temporary linker directory.
    let noop = Command::new(&exe)
        .current_dir(&project)
        .env("MITTS_CACHE_DIR", &cache)
        .env("TMPDIR", tmp.path().join("missing"))
        .args(["cmake", "build"])
        .args(args)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&noop.stderr);
    assert!(noop.status.success() && log.contains("(0 ran,"), "{log}");
    fs::remove_file(&app).unwrap();
    let restored = build(&args);
    assert!(restored.contains("1 from cache"), "{restored}");
    assert_eq!(calls(), 2);
    assert_eq!(run(&app), "115");
    fs::write(&sidecar, format!("{script}# different linker\n")).unwrap();
    let changed = build(&args);
    assert!(!changed.contains("Building CXX object"), "{changed}");
    assert_eq!(calls(), 4);
    let system = build(&[]);
    assert!(!system.contains("0 from cache"), "{system}");
    assert_eq!(calls(), 4);
    assert_eq!(run(&app), "115");
    fs::write(&sidecar, "#!/bin/sh\nexit 42\n").unwrap();
    let failed = Command::new(&exe)
        .current_dir(&project)
        .env("MITTS_CACHE_DIR", &cache)
        .args(["cmake", "build", "--linker=mitts", "--no-cache"])
        .output()
        .unwrap();
    assert!(
        !failed.status.success(),
        "a failed linker must fail the build"
    );
}

#[test]
fn newer_discovered_headers_do_not_force_unrelated_compiles() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, SystemTime};
    if !have("cmake") || !have("c++") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let launcher = dir.join("ccache");
    fs::write(&launcher, "#!/bin/sh\necho x >> launched\nexec \"$@\"\n").unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        dir.join("CMakeLists.txt"),
        "cmake_minimum_required(VERSION 3.16)\nproject(test CXX)\nadd_executable(app app.cpp)\n",
    )
    .unwrap();
    let source = dir.join("app.cpp");
    fs::write(
        &source,
        "#include \"config.h\"\n#include <cstdio>\nint main() { puts(VALUE); }\n",
    )
    .unwrap();
    fs::File::open(source)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    let header = dir.join("config.h");
    fs::write(&header, "#define VALUE \"one\"\n").unwrap();
    let flag = format!("-DCMAKE_CXX_COMPILER_LAUNCHER={}", launcher.display());
    let cache = dir.join("cache");
    let binary = dir.join("build/app");
    let calls = || fs::read_to_string(dir.join("build/launched")).unwrap();
    build(dir, &cache, &["--", &flag]);
    assert_eq!(run(&binary), "one");
    build(dir, &cache, &[]);
    assert_eq!(calls(), "x\n");
    fs::write(header, "#define VALUE \"two\"\n").unwrap();
    build(dir, &cache, &[]);
    assert_eq!(run(&binary), "two");
    assert_eq!(calls(), "x\nx\n");
}

#[test]
#[cfg(target_arch = "x86_64")]
fn preprocessing_reuses_only_objects_unaffected_by_the_header_edit() {
    use std::os::unix::fs::MetadataExt;
    if !have("cmake") || !have("g++") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let cache = dir.join("cache");
    fs::write(
        dir.join("CMakeLists.txt"),
        "cmake_minimum_required(VERSION 3.16)\nproject(demo CXX)\nadd_executable(app main.cpp lib.cpp)\n",
    )
    .unwrap();
    fs::write(
        dir.join("main.cpp"),
        "#include \"config.h\"\n#include <cstdio>\nint f();\nint main(){printf(\"%d\\n\", f()+VALUE);}\n",
    )
    .unwrap();
    fs::write(
        dir.join("lib.cpp"),
        "#include \"config.h\"\nint f(){return OFFSET;}\n",
    )
    .unwrap();
    let header = dir.join("config.h");
    let write =
        |v, n| fs::write(&header, format!("#define VALUE {v}\n#define OFFSET {n}\n")).unwrap();
    let app = dir.join("build/app");
    let library = dir.join("build/CMakeFiles/app.dir/lib.cpp.o");
    write(1, 2);
    build(
        dir,
        &cache,
        &[
            "--",
            "-DCMAKE_CXX_COMPILER=g++",
            "-DCMAKE_BUILD_TYPE=Release",
        ],
    );
    assert_eq!(run(&app), "3");
    let held = fs::File::open(&library).unwrap();
    write(4, 2);
    let edit = build(dir, &cache, &["-v"]);
    assert_eq!(run(&app), "6");
    assert_eq!(
        held.metadata().unwrap().ino(),
        library.metadata().unwrap().ino(),
        "{edit}"
    );
    assert!(edit.contains("preprocessed"), "{edit}");
    assert!(summary(&build(dir, &cache, &[])).starts_with("(0 ran,"));
    write(4, 9);
    build(dir, &cache, &[]);
    assert_eq!(run(&app), "13");
    fs::remove_file(&library).unwrap();
    write(7, 9);
    build(dir, &cache, &[]);
    assert_eq!(run(&app), "16");
    fs::write(&header, "#error unexpected_header\n").unwrap();
    let bad = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(dir)
        .env("MITTS_CACHE_DIR", &cache)
        .args(["cmake", "build"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    let errors = [bad.stdout, bad.stderr].concat();
    assert!(String::from_utf8_lossy(&errors).contains("unexpected_header"));
}

#[test]
fn portable_checkouts_reuse_objects_and_keep_local_dependencies() {
    if !have("cmake") || !have("g++") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    let first = tmp.path().join("first tree");
    let next = tmp.path().join("second tree");
    for dir in [&first, &next] {
        fs::create_dir(dir).unwrap();
        fs::write(
            dir.join("CMakeLists.txt"),
            "cmake_minimum_required(VERSION 3.16)\nproject(demo CXX)\nadd_executable(app main.cpp lib.cpp)\n\
             target_include_directories(app PRIVATE \"${CMAKE_CURRENT_SOURCE_DIR}\")\n",
        )
        .unwrap();
        fs::write(
            dir.join("main.cpp"),
            "#include <cstdio>\nint f();\nint main(){printf(\"%s:%d\\n\",__FILE__,f());}\n",
        )
        .unwrap();
        fs::write(
            dir.join("lib.cpp"),
            "#include \"value.h\"\nint f(){return VALUE;}\n",
        )
        .unwrap();
        fs::write(dir.join("value.h"), "#define VALUE 7\n").unwrap();
    }
    let args = [
        "--portable",
        "--",
        "-DCMAKE_CXX_COMPILER=g++",
        "-DCMAKE_BUILD_TYPE=Release",
    ];
    build(&first, &cache, &args);
    let a = first.join("build/app");
    let b = next.join("build/app");
    assert_eq!(run(&a), "/mitts/src/main.cpp:7");
    let log = build(&next, &cache, &args);
    assert_eq!(log.matches("portable)").count(), 2, "{log}");
    assert_eq!(run(&b), run(&a));
    let deps = fs::read_to_string(next.join("build/CMakeFiles/app.dir/lib.cpp.o.d")).unwrap();
    assert!(!deps.contains("first"));
    assert!(deps.contains("second\\ tree/value.h"), "{deps}");
    fs::write(next.join("value.h"), "#define VALUE 42\n").unwrap();
    build(&next, &cache, &["--portable"]);
    assert_eq!(run(&b), "/mitts/src/main.cpp:42");
    assert_eq!(run(&a), "/mitts/src/main.cpp:7");
    build(&next, &cache, &[]);
    assert_eq!(run(&b), format!("{}/main.cpp:42", next.display()));
}

#[test]
fn cmake_project_builds_and_reuses_the_cache() {
    if !have("cmake") || !have("c++") || !have("cc") {
        eprintln!("skipped: cmake or a C/C++ compiler is not installed");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("p");
    let cache = tmp.path().join("cache");
    write_project(&project);
    let app = project.join("build/app");

    build(&project, &cache, &[]);
    assert_eq!(run(&app), "115");
    // `-Wl,-soname,libshared.so.1` names the symlink the next edge writes: no input.
    let out = build(&project, &cache, &[]);
    assert!(summary(&out).starts_with("(0 ran, 0 from cache"), "{out}");

    // Both objects are unchanged. Eligible drivers can skip the two compiles.
    let header = project.join("include/core.h");
    let mut text = fs::read_to_string(&header).unwrap();
    text.push_str("#define EXTRA 1\n");
    fs::write(&header, text).unwrap();
    let edit = build(&project, &cache, &["-v"]);
    let reused = edit.matches("(preprocessed)").count();
    assert!(reused <= 2, "{edit}");
    let expected = format!("({} ran, {reused} from cache", 2 - reused);
    assert!(summary(&edit).starts_with(&expected), "{edit}");
    assert_eq!(run(&app), "115");

    // A new build directory of the same project: only the custom command and the
    // library's version symlinks run.
    fs::remove_dir_all(project.join("build")).unwrap();
    let out = build(&project, &cache, &[]);
    assert!(summary(&out).starts_with("(2 ran, 7 from cache"), "{out}");
    assert_eq!(run(&app), "115");

    let util = project.join("src/util.c");
    fs::write(&util, "int util_value(void) { return 6; }\n").unwrap();
    build(&project, &cache, &[]);
    assert_eq!(run(&app), "116");
    fs::write(&util, "int util_value(void) { return 5; }\n").unwrap();
    assert!(summary(&build(&project, &cache, &[])).starts_with("(0 ran, 3 from cache"));
    assert_eq!(run(&app), "115");

    // CMake's own rule configures again and the new target is built.
    let lists = project.join("CMakeLists.txt");
    let mut text = fs::read_to_string(&lists).unwrap();
    text.push_str("add_executable(app2 src/main.cpp)\ntarget_link_libraries(app2 core shared)\n");
    fs::write(&lists, text).unwrap();
    build(&project, &cache, &[]);
    assert_eq!(run(&project.join("build/app2")), "115");
}
