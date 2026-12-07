/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;

fn args(v: &[&str]) -> Vec<OsString> {
    v.iter().map(OsString::from).collect()
}

/// An executable file `name` in `dir`.
fn program(dir: &Path, name: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

#[test]
fn fuse_ld_names_the_linker_and_finds_ld_dot_name_in_path() {
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("bin");
    let wild = program(&bin, "ld.wild");
    let path = std::env::join_paths([&bin]).unwrap();
    let found = chosen(&args(&["-m64", "-fuse-ld=wild", "-o", "app"]), Some(&path));
    assert_eq!(
        found,
        Some(Chosen {
            name: "wild".into(),
            program: Some(wild)
        })
    );
}

/// rustc's own `-fuse-ld=lld` comes before the `-C link-arg` flags, so the user's wins.
#[test]
fn the_last_fuse_ld_wins() {
    let found = chosen(&args(&["-fuse-ld=lld", "-fuse-ld=wild"]), None).unwrap();
    assert_eq!(found.name, "wild");
    assert_eq!(found.program, None);
}

/// rustc's rust-lld: `-B<sysroot>/lib/rustlib/<host>/bin/gcc-ld -fuse-ld=lld`, with
/// another `ld.lld` in PATH.
#[test]
fn b_prefixes_are_searched_before_path() {
    let temp = tempfile::tempdir().unwrap();
    let gcc_ld = temp.path().join("gcc-ld");
    let rust_lld = program(&gcc_ld, "ld.lld");
    let bin = temp.path().join("bin");
    program(&bin, "ld.lld");
    let path = std::env::join_paths([&bin]).unwrap();
    let b = format!("-B{}", gcc_ld.display());
    let found = chosen(&args(&[&b, "-fuse-ld=lld"]), Some(&path)).unwrap();
    assert_eq!(found.program, Some(rust_lld.clone()));
    // `-B <dir>` as two arguments, and a prefix the name is appended to.
    let spaced = args(&["-B", gcc_ld.to_str().unwrap(), "-fuse-ld=lld"]);
    assert_eq!(
        chosen(&spaced, Some(&path)).unwrap().program,
        Some(rust_lld)
    );
    let prefixed = program(&bin, "riscv64-ld.lld");
    let prefix = format!("-B{}", bin.join("riscv64-").display());
    let found = chosen(&args(&[&prefix, "-fuse-ld=lld"]), None).unwrap();
    assert_eq!(found.program, Some(prefixed));
}

#[test]
fn ld_path_wins_over_fuse_ld_and_a_path_is_used_as_given() {
    let found = chosen(
        &args(&["--ld-path=/opt/wild/bin/wild", "-fuse-ld=lld"]),
        None,
    )
    .unwrap();
    assert_eq!(found.name, "wild");
    assert_eq!(found.program, Some(PathBuf::from("/opt/wild/bin/wild")));
    let found = chosen(&args(&["-fuse-ld=/usr/bin/ld.mold"]), None).unwrap();
    assert_eq!(found.name, "ld.mold");
    assert_eq!(found.program, Some(PathBuf::from("/usr/bin/ld.mold")));
}

#[test]
fn ld_path_without_a_separator_is_looked_up_as_is() {
    let temp = tempfile::tempdir().unwrap();
    let wild = program(temp.path(), "wild");
    let path = std::env::join_paths([temp.path()]).unwrap();
    let found = chosen(&args(&["--ld-path=wild"]), Some(&path)).unwrap();
    assert_eq!(found.program, Some(wild));
}

#[test]
fn no_choice_or_the_default_is_none() {
    assert_eq!(chosen(&args(&["-o", "app", "-Wl,--as-needed"]), None), None);
    assert_eq!(chosen(&args(&["-fuse-ld=ld"]), None), None);
    assert_eq!(chosen(&args(&["-fuse-ld="]), None), None);
}

#[cfg(unix)]
#[test]
fn a_file_that_is_not_executable_is_not_the_linker() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("ld.wild"), "").unwrap();
    let path = std::env::join_paths([temp.path()]).unwrap();
    let found = chosen(&args(&["-fuse-ld=wild"]), Some(&path)).unwrap();
    assert_eq!(found.program, None);
}

/// rustc passes `@<file>` when the command line is too long.
#[test]
fn a_response_file_is_read() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("my bin");
    let wild = program(&dir, "ld.wild");
    let escaped = dir
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace(' ', "\\ ");
    let file = temp.path().join("linker-arguments");
    std::fs::write(
        &file,
        format!("-m64\n-B{escaped}\n-fuse-ld=wild\n-o\napp\n"),
    )
    .unwrap();
    let at = format!("@{}", file.display());
    let found = chosen_in_invocation(&args(&["-fuse-ld=lld", &at]), None).unwrap();
    assert_eq!(found.program, Some(wild));
}

#[test]
fn report_lines_round_trip() {
    let with_program = Chosen {
        name: "wild".into(),
        program: Some(PathBuf::from("/usr/local/bin/ld.wild")),
    };
    let line = report_line("clang", &with_program);
    assert_eq!(
        parse_report_line(&line),
        Some(("clang".into(), with_program))
    );
    let without = Chosen {
        name: "mold".into(),
        program: None,
    };
    let line = report_line("cc", &without);
    assert_eq!(parse_report_line(&line), Some(("cc".into(), without)));
    assert_eq!(parse_report_line("1500000"), None);
}
