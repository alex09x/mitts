// Mitts Build — CMake cross-worktree header selection.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{build, fs, project};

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
