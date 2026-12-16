/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{classify, kind, split, Kind};
use crate::adapter::cmake::ninja::Edge;
use std::path::Path;

// These tests parse command strings without launching the driver. Use an
// absolute path according to the host's Path implementation, even on Windows.
fn driver() -> &'static str {
    if cfg!(windows) {
        "C:/tools/c++"
    } else {
        "/usr/bin/c++"
    }
}

fn edge(rule: &str, command: &str) -> Edge {
    Edge {
        rule: rule.into(),
        command: command.into(),
        outputs: vec!["out".into()],
        explicit_outputs: 1,
        inputs: vec!["in.o".into()],
        explicit_inputs: 1,
        implicit_end: 1,
        ..Edge::default()
    }
}

#[test]
fn wefti_names_need_the_matching_command_and_language() {
    use super::edge_kind;
    for (name, description, expected) in [
        ("COMPILE_DEPFILE", "Building C object a.o", Kind::Compile),
        (
            "STATIC_ARCHIVE",
            "Linking CXX static library a.a",
            Kind::Archive,
        ),
        ("LINK_EXECUTABLE", "Linking CXX executable demo", Kind::Link),
        ("LINK_DEPFILE", "Linking C shared library a.so", Kind::Link),
        ("COMPILE_DEPFILE", "Building ASM object a.o", Kind::Other),
        ("CUSTOM_COMMAND", "Linking C executable demo", Kind::Other),
    ] {
        let mut e = edge(name, "example");
        e.description = description.into();
        assert_eq!(edge_kind(&e), Kind::Other);
        e.bindings.insert("COMMAND".into(), e.command.clone());
        assert_eq!(edge_kind(&e), expected);
    }
}

#[test]
fn rule_names_map_to_kinds() {
    assert_eq!(kind("CXX_COMPILER__fmt_unscanned_Debug"), Kind::Compile);
    assert_eq!(kind("C_COMPILER__zstd_"), Kind::Compile);
    assert_eq!(kind("CXX_STATIC_LIBRARY_LINKER__fmt_Debug"), Kind::Archive);
    assert_eq!(kind("CXX_EXECUTABLE_LINKER__app_"), Kind::Link);
    assert_eq!(kind("C_SHARED_LIBRARY_LINKER__z_"), Kind::Link);
    assert_eq!(kind("CUSTOM_COMMAND"), Kind::Other);
    assert_eq!(kind("RERUN_CMAKE"), Kind::Other);
}

#[test]
fn shell_words_quotes_and_rejections() {
    assert_eq!(
        split(r#"/usr/bin/c++ -DX=\"a\ b\" 'q w' "-I/x y" && :"#).unwrap(),
        ["/usr/bin/c++", "-DX=\"a b\"", "q w", "-I/x y", "&&", ":"]
    );
    assert!(split("cc $(pwd)").is_none());
    assert!(split("cc > log").is_none());
    assert!(split("cc a; rm b").is_none());
    assert!(split("cc a || b").is_none());
    assert!(split("cc \"$HOME\"").is_none());
}

#[test]
fn compile_needs_one_driver_call_with_md() {
    let mut e = edge(
        "CXX_COMPILER__t_",
        &format!("{} -O2 -MD -MT out -MF out.d -o out -c in.cpp", driver()),
    );
    e.deps = "gcc".into();
    e.depfile = "out.d".into();
    let plan = classify(&e, Path::new("/nonexistent")).unwrap();
    assert_eq!(plan.kind, Kind::Compile);
    assert_eq!(plan.driver.as_deref(), Some(Path::new(driver())));

    let mut mmd = e.clone();
    mmd.command = mmd.command.replace("-MD", "-MMD");
    assert!(classify(&mmd, Path::new("/x")).is_err());

    let mut launcher = e.clone();
    launcher.command = format!("/usr/bin/ccache {}", e.command);
    assert!(classify(&launcher, Path::new("/x")).is_err());

    let mut relative = e.clone();
    relative.command = "c++ -MD -c in.cpp -o out".into();
    assert!(classify(&relative, Path::new("/x")).is_err());
}

#[test]
fn links_collect_libraries_and_reject_post_build() {
    let e = edge(
        "CXX_EXECUTABLE_LINKER__app_",
        &format!(
            ": && {} -O2 in.o -o out -L/opt/lib -Wl,-rpath,/opt/lib -lz -lpthread -l:libfoo.a && :",
            driver()
        ),
    );
    let plan = classify(&e, Path::new("/nonexistent")).unwrap();
    assert_eq!(plan.kind, Kind::Link);
    assert_eq!(plan.libraries, ["z", "pthread"]);
    assert_eq!(plan.named_files, ["libfoo.a"]);
    assert_eq!(plan.search_dirs.len(), 1);

    let mut post = e.clone();
    post.bindings
        .insert("POST_BUILD".into(), "cd /x && /usr/bin/strip out".into());
    assert!(classify(&post, Path::new("/x")).is_err());
}

#[test]
fn custom_commands_are_not_cached() {
    let e = edge("CUSTOM_COMMAND", "/usr/bin/python3 gen.py");
    assert!(classify(&e, Path::new("/x")).is_err());
}
