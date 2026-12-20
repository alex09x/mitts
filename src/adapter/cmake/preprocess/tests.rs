// Mitts Build — CMake preprocessor eligibility tests.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::*;

#[test]
fn flatbuffers_and_crc32c_options_are_preserved_exactly() {
    let mut edge = Edge {
        command:
            "/usr/bin/g++ -fsigned-char -faligned-new -msse4.2 -MD -MT a.o -MF a.d -o a.o -c a.cpp"
                .into(),
        inputs: vec!["a.cpp".into()],
        outputs: vec!["a.o".into()],
        depfile: "a.d".into(),
        ..Default::default()
    };
    assert_eq!(
        arguments(&edge).unwrap()[1..4],
        ["-fsigned-char", "-faligned-new", "-msse4.2"]
    );
    edge.command.push_str(" -faligned-new=unknown");
    assert!(arguments(&edge).is_none());
}

#[test]
fn strict_flags_reach_the_preprocessor_in_command_order() {
    let edge = Edge {
        command: "/usr/bin/g++ -pedantic-errors -pedantic -fstrict-aliasing -fno-strict-aliasing -Weffc++ -MD -MT a.o -MF a.d -o a.o -c a.cpp".into(),
        inputs: vec!["a.cpp".into()],
        outputs: vec!["a.o".into()],
        depfile: "a.d".into(),
        ..Default::default()
    };
    assert_eq!(
        arguments(&edge).unwrap()[1..6],
        [
            "-pedantic-errors",
            "-pedantic",
            "-fstrict-aliasing",
            "-fno-strict-aliasing",
            "-Weffc++",
        ]
    );
}

#[test]
fn warning_and_path_mapping_flags_remain_ordered() {
    let mut edge = Edge {
        command: "/usr/bin/g++ -Wshadow -Wno-shadow -Werror=strict-aliasing -ffile-prefix-map=/third/= -MD -MT a.o -MF a.d -o a.o -c a.cpp".into(),
        inputs: vec!["a.cpp".into()],
        outputs: vec!["a.o".into()],
        depfile: "a.d".into(),
        ..Default::default()
    };
    assert_eq!(
        arguments(&edge).unwrap()[1..5],
        [
            "-Wshadow",
            "-Wno-shadow",
            "-Werror=strict-aliasing",
            "-ffile-prefix-map=/third/="
        ]
    );
    edge.command.push_str(" -Wp,-MF,b.d");
    assert!(arguments(&edge).is_none());
}

#[test]
fn only_an_incbin_directive_with_an_operand_reads_a_file() {
    assert!(includes_binary(b"asm(\".incbin \\\"data.bin\\\"\");"));
    assert!(includes_binary(b"\t.incbin\t\"x\"\n"));
    assert!(!includes_binary(b"{ \".incbin\", DK_INCBIN },"));
    assert!(!includes_binary(b"x.incbin"));
}

#[test]
fn debug_builds_are_eligible_without_macro_or_split_debug_info() {
    let edge = Edge {
        command: "/usr/bin/g++ -g -O0 -MD -MT a.o -MF a.d -o a.o -c a.cpp".into(),
        inputs: vec!["a.cpp".into()],
        outputs: vec!["a.o".into()],
        depfile: "a.d".into(),
        ..Default::default()
    };
    assert_eq!(
        arguments(&edge).unwrap(),
        ["/usr/bin/g++", "-g", "-O0", "a.cpp"]
    );
    for flag in ["-g1", "-g2", "-ggdb", "-gdwarf-4", "-gdwarf-5"] {
        let other = Edge {
            command: edge.command.replace(" -g ", &format!(" {flag} ")),
            ..edge.clone()
        };
        assert!(arguments(&other).is_some(), "{flag}");
    }
}

#[test]
fn probes_never_write_the_real_object_or_depfile() {
    let edge = Edge {
        command: "/usr/bin/g++ -I'path with spaces' -O3 -MD -MT a.o -MF a.d -o a.o -c a.cpp".into(),
        inputs: vec!["a.cpp".into()],
        outputs: vec!["a.o".into()],
        depfile: "a.d".into(),
        ..Default::default()
    };
    assert_eq!(
        arguments(&edge).unwrap(),
        ["/usr/bin/g++", "-Ipath with spaces", "-O3", "a.cpp"]
    );
    for flag in [
        "-g3",
        "-ggdb3",
        "-gsplit-dwarf",
        "-gz",
        "-flto",
        "-include-pch",
        "-fplugin=x",
        "@args",
        "-save-temps",
        "-fprofile-generate",
        "-Wa,-a",
        "-o extra.o",
    ] {
        let mut other = edge.clone();
        other.command.push(' ');
        other.command.push_str(flag);
        assert!(arguments(&other).is_none(), "{flag}");
    }
}
