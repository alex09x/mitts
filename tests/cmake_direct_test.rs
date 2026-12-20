// Mitts Build — CMake cross-worktree header selection.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

#![cfg(target_os = "linux")]

use std::fs;
use std::path::Path;
use std::process::Command;

fn project(root: &Path) {
    fs::create_dir_all(root.join("first")).unwrap();
    fs::create_dir_all(root.join("fallback")).unwrap();
    fs::write(
        root.join("CMakeLists.txt"),
        r#"cmake_minimum_required(VERSION 3.16)
project(direct CXX)
add_executable(app main.cpp)
target_include_directories(app PRIVATE first fallback)
"#,
    )
    .unwrap();
    fs::write(
        root.join("main.cpp"),
        r#"#include <value.h>
#if __has_include(<optional.h>)
#include <optional.h>
#else
#define EXTRA 0
#endif
int main() { return VALUE + EXTRA; }
"#,
    )
    .unwrap();
    fs::write(root.join("fallback/value.h"), "#define VALUE 5\n").unwrap();
}

// An unchanged build answered without recompiling anything: by the stamp
// snapshot or, when that cannot vouch for the searches, the local plan.
fn fast(log: &str) -> bool {
    log.contains("no input changed") || log.contains("local plan verified")
}

fn build(root: &Path, result: i32) -> String {
    build_with_mode(root, result, None)
}

fn build_with_mode(root: &Path, result: i32, mode: Option<&str>) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts"));
    cmd.env_remove("MITTS_CMAKE_TRACE");
    if let Some(mode) = mode {
        cmd.env("MITTS_CMAKE_TRACE", mode);
    }
    let output = cmd
        .args(["cmake", "build", "--portable", "-v"])
        .current_dir(root)
        .env_remove("LD_LIBRARY_PATH")
        .env("MITTS_CACHE_DIR", root.parent().unwrap().join("cache"))
        .env("CXX", "g++")
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
    assert!(output.status.success(), "{log}");
    assert_eq!(
        Command::new(root.join("build/app"))
            .status()
            .unwrap()
            .code(),
        Some(result),
        "{log}"
    );
    log
}

#[path = "cmake_direct/options.rs"]
mod options;

// Debug builds pass -g. A second checkout reuses the object, and so does a
// third whose header edit leaves the preprocessed code unchanged. A header
// edit that changes the code still compiles and returns the new value.
#[test]
fn debug_objects_are_portable_and_survive_code_neutral_header_edits() {
    if ["cmake", "g++"]
        .iter()
        .any(|t| Command::new(t).arg("--version").output().is_err())
    {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let reused = |log: &str| {
        log.contains("main.cpp.o (portable)") || log.contains("main.cpp.o (direct portable)")
    };
    let checkout = |name: &str, header: &str| {
        let root = tmp.path().join(name);
        project(&root);
        let script = root.join("CMakeLists.txt");
        let text = fs::read_to_string(&script).unwrap();
        fs::write(script, text + "target_compile_options(app PRIVATE -g)\n").unwrap();
        fs::write(root.join("fallback/value.h"), header).unwrap();
        root
    };
    let root = checkout("first", "#define VALUE 5\n");
    let first = build(&root, 5);
    assert!(!reused(&first), "{first}");
    // A no-op must not preprocess again.
    let again = build(&root, 5);
    assert!(again.contains("(0 ran, 0 from cache"), "{again}");
    let second = build(&checkout("second", "#define VALUE 5\n"), 5);
    assert!(reused(&second), "{second}");
    let neutral = "#define VALUE 5\n#define UNRELATED 1\n";
    let third = build(&checkout("third", neutral), 5);
    assert!(reused(&third), "{third}");
    let changed = build(&checkout("changed", "#define VALUE 9\n"), 9);
    assert!(!reused(&changed), "{changed}");
}

// One compile with an option portable mode does not map must not disable
// the verified local plan for the rest of the graph.
#[test]
fn unmapped_compiles_keep_the_local_plan() {
    if std::env::var_os("MITTS_TEST_DIRECT").is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("mixed");
    project(&root);
    fs::write(
        root.join("extra.cpp"),
        "#include <value.h>\nint extra(){return VALUE;}\n",
    )
    .unwrap();
    let script = root.join("CMakeLists.txt");
    let text = fs::read_to_string(&script)
        .unwrap()
        .replace("main.cpp)", "main.cpp extra.cpp)");
    fs::write(
        script,
        text + "set_source_files_properties(extra.cpp PROPERTIES COMPILE_OPTIONS -fstack-protector-strong)\n",
    )
    .unwrap();
    build(&root, 5);
    let again = build(&root, 5);
    assert!(fast(&again), "{again}");
    fs::write(root.join("fallback/value.h"), "#define VALUE 7\n").unwrap();
    let changed = build(&root, 7);
    assert!(!fast(&changed), "{changed}");
    assert!(fast(&build(&root, 7)));
}

// Without --portable a header edit that keeps the preprocessed code restores
// the object stored for that code at an earlier commit.
#[test]
fn default_mode_finds_objects_by_preprocessed_code() {
    if ["cmake", "g++"]
        .iter()
        .any(|t| Command::new(t).arg("--version").output().is_err())
    {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("history");
    project(&root);
    let header = root.join("fallback/value.h");
    let run = |value: i32| {
        let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args(["cmake", "build", "-v"])
            .current_dir(&root)
            .env("MITTS_CACHE_DIR", tmp.path().join("cache"))
            .env_remove("MITTS_CMAKE_TRACE")
            .env("CXX", "g++")
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
        assert!(output.status.success(), "{log}");
        let code = Command::new(root.join("build/app"))
            .status()
            .unwrap()
            .code();
        assert_eq!(code, Some(value), "{log}");
        log
    };
    run(5);
    fs::write(&header, "#define VALUE 9\n").unwrap();
    run(9);
    fs::write(&header, "#define VALUE 5\n#define UNRELATED 1\n").unwrap();
    let restored = run(5);
    assert!(restored.contains("main.cpp.o (cached)"), "{restored}");
    fs::write(&header, "#define VALUE 7\n").unwrap();
    let compiled = run(7);
    assert!(!compiled.contains("main.cpp.o (cached)"), "{compiled}");
    // A comment in the source itself keeps the preprocessed code too.
    fs::write(&header, "#define VALUE 5\n").unwrap();
    let main = root.join("main.cpp");
    let source = fs::read_to_string(&main).unwrap();
    fs::write(&main, source.replacen('\n', " // note\n", 1)).unwrap();
    let commented = run(5);
    assert!(commented.contains("main.cpp.o (cached)"), "{commented}");
}

// An unchanged build is answered from file stamps without reading the graph,
// and an edit right after a build, inside the clock's racy window, is seen.
#[test]
fn unchanged_builds_skip_the_graph_and_edits_are_seen() {
    if ["cmake", "g++"]
        .iter()
        .any(|t| Command::new(t).arg("--version").output().is_err())
    {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("noop");
    project(&root);
    let run = |value: i32| {
        let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args(["cmake", "build", "-v"])
            .current_dir(&root)
            .env("MITTS_CACHE_DIR", tmp.path().join("cache"))
            .env("CXX", "g++")
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
        assert!(output.status.success(), "{log}");
        let code = Command::new(root.join("build/app"))
            .status()
            .unwrap()
            .code();
        assert_eq!(code, Some(value), "{log}");
        log.contains("no input changed")
    };
    assert!(!run(5));
    assert!(run(5));
    let header = root.join("fallback/value.h");
    // Same size, written at once: only the content tells it apart.
    fs::write(&header, "#define VALUE 6\n").unwrap();
    assert!(!run(6));
    assert!(run(6));
    fs::write(root.join("first/value.h"), "#define VALUE 8\n").unwrap();
    // A new header in an include directory is not tracked by Ninja either;
    // the depfile still names the old one. Touching the source picks it up.
    let source = root.join("main.cpp");
    fs::write(&source, fs::read_to_string(&source).unwrap() + "\n").unwrap();
    assert!(!run(8));
}

// An object that holds this checkout's path (a data directory compiled into
// a string) stays local, but an unchanged rebuild must still be a no-op.
#[test]
fn objects_naming_the_checkout_stay_up_to_date() {
    if std::env::var_os("MITTS_TEST_DIRECT").is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("data");
    project(&root);
    let script = root.join("CMakeLists.txt");
    let text = fs::read_to_string(&script).unwrap();
    fs::write(
        script,
        text + "target_compile_definitions(app PRIVATE DATA_DIR=\"${CMAKE_CURRENT_SOURCE_DIR}/fallback\")\n",
    )
    .unwrap();
    let main = root.join("main.cpp");
    let source = fs::read_to_string(&main).unwrap();
    fs::write(&main, format!("const char* data = DATA_DIR;\n{source}")).unwrap();
    build(&root, 5);
    let again = build(&root, 5);
    assert!(!again.contains("(preprocessed)"), "{again}");
    assert!(!again.contains("main.cpp.o"), "{again}");
    // A fresh build directory at the same path restores it by its text.
    fs::remove_dir_all(root.join("build")).unwrap();
    let fresh = build(&root, 5);
    assert!(fresh.contains("main.cpp.o (cached)"), "{fresh}");
    let after = build(&root, 5);
    assert!(!after.contains("main.cpp.o"), "{after}");
}

// A compile Mitts cannot preprocess for a proof (an assembler .incbin reads
// a file the depfile misses) still stays up to date on an unchanged rebuild.
#[test]
fn unprovable_portable_compiles_do_not_rerun_every_build() {
    if ["cmake", "g++"]
        .iter()
        .any(|t| Command::new(t).arg("--version").output().is_err())
    {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("incbin");
    project(&root);
    let main = root.join("main.cpp");
    let source = fs::read_to_string(&main).unwrap();
    let asm = "__asm__(\".pushsection .rodata\\n.incbin \\\"/etc/hostname\\\"\\n.popsection\");\n";
    fs::write(&main, format!("{asm}{source}")).unwrap();
    build(&root, 5);
    let again = build(&root, 5);
    assert!(!again.contains("main.cpp.o"), "{again}");
}

// After an edit only the edges that read the changed file, and everything
// downstream of them, are checked; the result must still be complete.
#[test]
fn edits_check_only_the_edges_they_reach() {
    if ["cmake", "g++"]
        .iter()
        .any(|t| Command::new(t).arg("--version").output().is_err())
    {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("partial");
    project(&root);
    fs::write(root.join("extra.cpp"), "int extra(){return 1;}\n").unwrap();
    fs::write(root.join("other.cpp"), "int other(){return 2;}\n").unwrap();
    let script = root.join("CMakeLists.txt");
    let text = fs::read_to_string(&script).unwrap();
    fs::write(
        script,
        text + "add_library(extra STATIC extra.cpp other.cpp)\ntarget_link_libraries(app PRIVATE extra)\n",
    )
    .unwrap();
    let main = root.join("main.cpp");
    let source = fs::read_to_string(&main).unwrap();
    fs::write(
        &main,
        source
            .replace("return VALUE + EXTRA;", "return VALUE + EXTRA + extra();")
            .replace("#include <value.h>", "#include <value.h>\nint extra();"),
    )
    .unwrap();
    let run = |value: i32| {
        let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args(["cmake", "build", "-v"])
            .current_dir(&root)
            .env("MITTS_CACHE_DIR", tmp.path().join("cache"))
            .env("CXX", "g++")
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
        assert!(output.status.success(), "{log}");
        let code = Command::new(root.join("build/app"))
            .status()
            .unwrap()
            .code();
        assert_eq!(code, Some(value), "{log}");
        log
    };
    run(6);
    assert!(run(6).contains("no input changed"));
    // The library source changes: its object, the archive and the link.
    fs::write(root.join("extra.cpp"), "int extra(){return 3;}\n").unwrap();
    let edited = run(8);
    assert!(edited.contains("edges unaffected"), "{edited}");
    assert!(edited.contains("Building CXX object CMakeFiles/extra.dir/extra.cpp.o"));
    assert!(!edited.contains("Building CXX object CMakeFiles/extra.dir/other.cpp.o"));
    assert!(edited.contains("Linking CXX executable app"), "{edited}");
    // A header only main.cpp reads.
    fs::write(root.join("fallback/value.h"), "#define VALUE 9\n").unwrap();
    let header = run(12);
    assert!(header.contains("Building CXX object CMakeFiles/app.dir/main.cpp.o"));
    assert!(
        !header.contains("Building CXX object CMakeFiles/extra.dir"),
        "{header}"
    );
    assert!(run(12).contains("no input changed"));
}

// With --portable, a file saved through a rename moves its directory's
// stamp; the snapshot checks the names that matter there and still checks
// only the edges the edit reaches. A new shadowing header is still found.
#[test]
fn portable_rename_saves_keep_the_partial_check() {
    if std::env::var_os("MITTS_TEST_DIRECT").is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("renamed");
    project(&root);
    fs::write(root.join("extra.cpp"), "int extra(){return 1;}\n").unwrap();
    fs::write(root.join("other.cpp"), "int other(){return 2;}\n").unwrap();
    let script = root.join("CMakeLists.txt");
    let text = fs::read_to_string(&script).unwrap();
    fs::write(
        script,
        text + "add_library(extra STATIC extra.cpp other.cpp)\ntarget_link_libraries(app PRIVATE extra)\n",
    )
    .unwrap();
    let main = root.join("main.cpp");
    let source = fs::read_to_string(&main).unwrap();
    fs::write(
        &main,
        source
            .replace("return VALUE + EXTRA;", "return VALUE + EXTRA + extra();")
            .replace("#include <value.h>", "#include <value.h>\nint extra();"),
    )
    .unwrap();
    build(&root, 6);
    assert!(build(&root, 6).contains("no input changed"));
    let saved = root.join("extra.cpp.tmp");
    fs::write(&saved, "int extra(){return 3;}\n").unwrap();
    fs::rename(&saved, root.join("extra.cpp")).unwrap();
    let edited = build(&root, 8);
    assert!(edited.contains("edges unaffected"), "{edited}");
    fs::write(root.join("first/value.h"), "#define VALUE 9\n").unwrap();
    build(&root, 12);
}

// A static library built from relative object names has the same bytes in
// any checkout, so a second checkout restores it instead of running ar.
#[test]
fn static_libraries_are_restored_in_another_checkout() {
    if ["cmake", "g++"]
        .iter()
        .any(|t| Command::new(t).arg("--version").output().is_err())
    {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let archive = |log: &str| {
        log.lines()
            .find(|l| l.contains("Linking CXX static library"))
            .map(str::to_owned)
            .unwrap_or_default()
    };
    let mut logs = Vec::new();
    for name in ["one", "two"] {
        let root = tmp.path().join(name);
        project(&root);
        fs::write(root.join("extra.cpp"), "int extra(){return 0;}\n").unwrap();
        let script = root.join("CMakeLists.txt");
        let text = fs::read_to_string(&script).unwrap();
        fs::write(
            script,
            text
                + "add_library(extra STATIC extra.cpp)\ntarget_link_libraries(app PRIVATE extra)\n",
        )
        .unwrap();
        logs.push(build(&root, 5));
    }
    assert!(archive(&logs[0]).ends_with("libextra.a"), "{}", logs[0]);
    assert!(archive(&logs[1]).ends_with("(cached)"), "{}", logs[1]);
}

// With --portable the stamp snapshot also records the directories GCC
// searched. A header created in front of the one in use must still win,
// and so must an optional header that starts to exist.
#[test]
fn portable_stamp_snapshot_sees_new_shadowing_headers() {
    if std::env::var_os("MITTS_TEST_DIRECT").is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("stamped");
    project(&root);
    // Searched directories are recorded only when older than two seconds.
    std::thread::sleep(std::time::Duration::from_millis(2200));
    build(&root, 5);
    build(&root, 5);
    let quiet = build(&root, 5);
    assert!(quiet.contains("no input changed"), "{quiet}");
    fs::write(root.join("first/value.h"), "#define VALUE 8\n").unwrap();
    assert!(!fast(&build(&root, 8)));
    std::thread::sleep(std::time::Duration::from_millis(2200));
    build(&root, 8);
    assert!(build(&root, 8).contains("no input changed"));
    fs::write(root.join("first/optional.h"), "#define EXTRA 3\n").unwrap();
    assert!(!fast(&build(&root, 11)));
}

// The no-op check compares directory stamps instead of each path GCC
// probed. A header created in front of the one in use must still win.
#[test]
fn directory_guard_still_sees_a_new_shadowing_header() {
    if std::env::var_os("MITTS_TEST_DIRECT").is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("guarded");
    project(&root);
    // Directories younger than the guard's margin are never recorded.
    std::thread::sleep(std::time::Duration::from_millis(300));
    build(&root, 5);
    let held = build(&root, 5);
    assert!(fast(&held), "{held}");
    fs::write(root.join("first/value.h"), "#define VALUE 8\n").unwrap();
    let shadowed = build(&root, 8);
    assert!(!fast(&shadowed), "{shadowed}");
    fs::write(root.join("first/optional.h"), "#define EXTRA 3\n").unwrap();
    build(&root, 11);
}

#[test]
fn generated_includes_require_fresh_preprocessing_and_identical_code() {
    check_generated("\"@CMAKE_CURRENT_SOURCE_DIR@/fallback/value.h\"");
}

#[test]
fn unity_angle_includes_reuse_only_identical_code() {
    check_generated("<@CMAKE_CURRENT_SOURCE_DIR@/fallback/value.h>");
}

#[test]
fn suppressed_warnings_cannot_hide_clock_macros_from_the_probe() {
    if std::env::var_os("MITTS_TEST_DIRECT").is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    for name in ["first", "second"] {
        let root = tmp.path().join(name);
        project(&root);
        let script = root.join("CMakeLists.txt");
        let text = fs::read_to_string(&script).unwrap();
        fs::write(script, text + "target_compile_options(app PRIVATE -w)\n").unwrap();
        fs::write(root.join("main.cpp"), "int main(){return __TIME__[0]==0;}").unwrap();
        assert!(!build(&root, 0).contains("portable)"));
    }
}

fn check_generated(include: &str) {
    if std::env::var_os("MITTS_TEST_DIRECT").is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    for (name, value) in [("original", 5), ("copy", 5), ("changed", 7)] {
        let root = tmp.path().join(name);
        project(&root);
        fs::write(
            root.join("CMakeLists.txt"),
            r#"cmake_minimum_required(VERSION 3.16)
project(generated CXX)
configure_file(unit.in unit.cpp @ONLY)
add_executable(app unit.cpp)
"#,
        )
        .unwrap();
        fs::write(
            root.join("unit.in"),
            format!("#include {include}\nint main(){{return VALUE;}}\n"),
        )
        .unwrap();
        fs::write(
            root.join("fallback/value.h"),
            format!("#define VALUE {value}\n"),
        )
        .unwrap();
        let log = build(&root, value);
        assert_eq!(log.contains("(portable)"), name == "copy", "{log}");
        assert!(!log.contains("(direct portable)"));
    }
}

#[test]
fn local_plan_needs_no_shared_history_and_revalidates_missing_inputs() {
    if std::env::var_os("MITTS_TEST_DIRECT").is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("local");
    project(&root);
    build(&root, 5);
    fs::remove_dir_all(tmp.path().join("cache")).unwrap();
    let warm = build(&root, 5);
    assert!(fast(&warm), "{warm}");
    assert!(!tmp.path().join("cache").exists());
    let untraced = build_with_mode(&root, 5, Some("off"));
    assert!(!fast(&untraced));
    build(&root, 5);
    fs::remove_file(root.join("build/app")).unwrap();
    let restored = build(&root, 5);
    assert!(!fast(&restored));
    assert!(fast(&build(&root, 5)));
    fs::write(root.join("first/value.h"), "#define VALUE 10\n").unwrap();
    build(&root, 10);
    fs::write(root.join("first/optional.h"), "#define EXTRA 2\n").unwrap();
    build(&root, 12);
    fs::remove_file(root.join("first/value.h")).unwrap();
    build(&root, 7);
    fs::write(root.join("fallback/value.h"), "#define VALUE 8\n").unwrap();
    build(&root, 10);
    // The local plan is written only when the stamp snapshot cannot stand
    // for the build; whichever exists, a damaged one is never trusted.
    let plan = root.join("build/.mitts/cmake-plan.bin");
    let stamps = root.join("build/.mitts/cmake-noop.bin");
    let state = root.join("build/.mitts/cmake-state.bin");
    assert!(state.is_file());
    assert!(!root.join("build/.mitts/cmake-state.json").exists());
    assert!(plan.is_file() || stamps.is_file());
    for file in [plan, stamps].iter().filter(|f| f.is_file()) {
        fs::write(file, b"damaged").unwrap();
    }
    assert!(!fast(&build(&root, 10)));
    let lists = root.join("CMakeLists.txt");
    let mut text = fs::read_to_string(&lists).unwrap();
    text.push_str("\ntarget_compile_definitions(app PRIVATE NEW_OPTION=1)\n");
    fs::write(lists, text).unwrap();
    assert!(!build(&root, 10).contains("local plan verified"));
}

#[test]
fn strict_mode_reuses_only_matching_compile_options() {
    if std::env::var_os("MITTS_TEST_DIRECT").is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    for (name, options, hit) in [
        ("producer", "-fno-strict-aliasing -fstrict-aliasing", false),
        ("consumer", "-fno-strict-aliasing -fstrict-aliasing", true),
        ("changed", "-fstrict-aliasing -fno-strict-aliasing", false),
    ] {
        let root = tmp.path().join(name);
        project(&root);
        let file = root.join("CMakeLists.txt");
        let mut text = fs::read_to_string(&file).unwrap();
        text.push_str(&format!(
            "target_compile_options(app PRIVATE -pedantic -pedantic-errors {options})\n"
        ));
        fs::write(file, text).unwrap();
        let log = build(&root, 5);
        assert_eq!(log.contains("direct portable"), hit, "{log}");
    }
}

#[test]
fn edited_header_uses_preprocessing_until_a_verified_search_is_available() {
    let build = |root: &Path, value| build_with_mode(root, value, Some("adaptive"));
    if std::env::var_os("MITTS_TEST_DIRECT").is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("a");
    let b = tmp.path().join("b");
    let c = tmp.path().join("c");
    for root in [&a, &b, &c] {
        project(root);
    }
    build(&a, 5);
    for root in [&a, &b, &c] {
        fs::write(root.join("fallback/value.h"), "#define VALUE 6\n").unwrap();
    }
    build(&a, 6);
    let first = build(&b, 6);
    assert!(first.contains("(portable)"), "{first}");
    let second = build(&c, 6);
    assert!(second.contains("(direct portable)"), "{second}");
    fs::write(a.join("fallback/value.h"), "#define VALUE 7\n").unwrap();
    build(&a, 7);
    fs::write(a.join("first/value.h"), "#define VALUE 9\n").unwrap();
    build(&a, 9);
    fs::remove_file(a.join("first/value.h")).unwrap();
    build(&a, 7);
    build(&a, 7);
    fs::write(a.join("first/optional.h"), "#define EXTRA 1\n").unwrap();
    build(&a, 8);
}

#[test]
fn default_records_the_edited_search_immediately() {
    if std::env::var_os("MITTS_TEST_DIRECT").is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("a");
    let b = tmp.path().join("b");
    project(&a);
    project(&b);
    build(&a, 5);
    for root in [&a, &b] {
        fs::write(root.join("fallback/value.h"), "#define VALUE 6\n").unwrap();
    }
    build(&a, 6);
    let log = build(&b, 6);
    assert!(log.contains("(direct portable)"), "{log}");
}

#[test]
fn shadowed_and_optional_headers_invalidate_direct_hits() {
    if ["cmake", "g++"]
        .iter()
        .any(|t| Command::new(t).arg("--version").output().is_err())
    {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (a, b) = (tmp.path().join("one"), tmp.path().join("second checkout"));
    project(&a);
    project(&b);
    build(&a, 5);
    let log = build(&b, 5);
    if std::env::var_os("MITTS_TEST_DIRECT").is_some() {
        assert!(log.contains("direct portable"), "{log}");
    }
    fs::write(b.join("first/value.h"), "#define VALUE 8\n").unwrap();
    build(&b, 8);
    fs::write(b.join("first/optional.h"), "#define EXTRA 3\n").unwrap();
    build(&b, 11);
    fs::remove_file(b.join("first/value.h")).unwrap();
    build(&b, 8);
    build(&a, 5);
}

#[test]
fn header_edit_replays_source_warnings_only_for_the_same_preprocessed_code() {
    if ["cmake", "g++"]
        .iter()
        .any(|t| Command::new(t).arg("--version").output().is_err())
    {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("producer");
    project(&root);
    let header = root.join("fallback/value.h");
    fs::write(
        root.join("main.cpp"),
        "#include <value.h>\n[[deprecated]] int old_api(){return VALUE;}\nint main(){return old_api();}\n",
    )
    .unwrap();
    let first = build(&root, 5);
    assert!(first.contains("warning:"), "{first}");
    fs::write(&header, "#define VALUE 5\n#define UNRELATED 1\n").unwrap();
    let repeated = build(&root, 5);
    assert!(repeated.contains("(preprocessed)"), "{repeated}");
    assert_eq!(
        first.matches("warning:").count(),
        repeated.matches("warning:").count()
    );
    assert!(repeated.contains("producer/main.cpp:3:"));
    fs::remove_dir_all(tmp.path().join("cache/ac")).unwrap();
    fs::write(&header, "#define VALUE 5\n#define UNRELATED 2\n").unwrap();
    let missing = build(&root, 5);
    assert!(!missing.contains("(preprocessed)"));
    assert!(missing.contains("warning:"));
    fs::write(&header, "#define VALUE 9\n").unwrap();
    let changed = build(&root, 9);
    assert!(!changed.contains("(preprocessed)"));
    assert!(changed.contains("warning:"));
}

#[test]
fn portable_warnings_name_the_receiving_checkout() {
    if ["cmake", "g++"]
        .iter()
        .any(|t| Command::new(t).arg("--version").output().is_err())
    {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("original");
    let b = temp.path().join("recipient");
    for root in [&a, &b] {
        project(root);
        fs::write(
            root.join("main.cpp"),
            "[[deprecated]] int old_api(){return 0;}\nint main(){return old_api();}\n",
        )
        .unwrap();
    }
    let first = build(&a, 0);
    assert!(first.contains("warning:"), "{first}");
    let second = build(&b, 0);
    assert!(second.contains("portable)"), "{second}");
    assert!(second.contains("recipient/main.cpp:2:"), "{second}");
    assert_eq!(
        first.matches("warning:").count(),
        second.matches("warning:").count()
    );
    assert!(!second.contains("original/main.cpp"), "{second}");
}

#[test]
fn tracing_disabled_still_checks_the_actual_include_search() {
    if ["cmake", "g++"]
        .iter()
        .any(|t| Command::new(t).arg("--version").output().is_err())
    {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let a = root.join("a");
    let b = root.join("b");
    project(&a);
    project(&b);
    let run = |dir: &Path, value| {
        let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args(["cmake", "build", "--portable"])
            .current_dir(dir)
            .env("CXX", "g++")
            .env("MITTS_CMAKE_TRACE", "off")
            .env("MITTS_CACHE_DIR", root.join("cache"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!String::from_utf8_lossy(&out.stdout).contains("direct portable"));
        assert_eq!(
            Command::new(dir.join("build/app")).status().unwrap().code(),
            Some(value)
        );
    };
    run(&a, 5);
    run(&b, 5);
    fs::write(b.join("first/value.h"), "#define VALUE 42\n").unwrap();
    run(&b, 42);
}
