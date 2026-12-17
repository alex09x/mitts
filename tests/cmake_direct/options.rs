// Mitts Build — CMake cross-worktree header selection.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{build, fs, project};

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
