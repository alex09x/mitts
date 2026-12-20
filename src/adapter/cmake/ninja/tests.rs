/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{canonicalize, load, parse_str, shell_escape};

#[test]
fn rule_variables_take_edge_bindings_and_file_scope() {
    let manifest = parse_str(
        "cflags = -O2\n\
         rule cc\n  command = gcc $cflags $DEFINES -MD -MF $DEP_FILE -o $out -c $in\n  \
         depfile = $DEP_FILE\n  deps = gcc\n  description = Building C object $out\n\
         build obj/a.o: cc ../src/a.c || gen\n  DEFINES = -DX=1\n  DEP_FILE = obj/a.o.d\n",
    )
    .unwrap();
    let edge = &manifest.edges[0];
    assert_eq!(
        edge.command,
        "gcc -O2 -DX=1 -MD -MF obj/a.o.d -o obj/a.o -c ../src/a.c"
    );
    assert_eq!(edge.depfile, "obj/a.o.d");
    assert_eq!(edge.deps, "gcc");
    assert_eq!(edge.description, "Building C object obj/a.o");
    assert_eq!(edge.data_inputs(), ["../src/a.c"]);
    assert_eq!(edge.order_only_inputs(), ["gen"]);
}

#[test]
fn implicit_outputs_inputs_validations_and_escapes() {
    let manifest = parse_str(
        "rule r\n  command = touch $out\n\
         build a$ b c$:d | imp.out : r in1 in2 | dep1 || oo |@ check\n\
         build all: phony a$ b\ndefault all\n",
    )
    .unwrap();
    let edge = &manifest.edges[0];
    assert_eq!(edge.outputs, ["a b", "c:d", "imp.out"]);
    assert_eq!(edge.explicit_outputs, 2);
    assert_eq!(edge.inputs, ["in1", "in2", "dep1", "oo"]);
    assert_eq!(edge.explicit_inputs, 2);
    assert_eq!(edge.implicit_end, 3);
    assert_eq!(edge.command, "touch 'a b' c:d");
    assert!(manifest.edges[1].is_phony());
    assert_eq!(manifest.defaults, ["all"]);
}

#[test]
fn continuations_comments_and_pools() {
    let manifest = parse_str(
        "# comment\npool link_pool\n  depth = 2\nrule r\n  command = echo $\n    one $\n    two\n  pool = link_pool\nbuild o: r\n",
    )
    .unwrap();
    assert_eq!(manifest.edges[0].command, "echo one two");
    assert_eq!(manifest.edges[0].pool, "link_pool");
    assert_eq!(manifest.pools["link_pool"], 2);
    assert_eq!(manifest.pools["console"], 1);
}

#[test]
fn include_shares_scope_and_subninja_does_not_leak() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("rules.ninja"),
        "rule r\n  command = $tool $out\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("sub.ninja"),
        "tool = sub-tool\nbuild s: r\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("build.ninja"),
        "tool = top-tool\ninclude rules.ninja\nsubninja sub.ninja\nbuild t: r\n",
    )
    .unwrap();
    let manifest = load(dir.path(), "build.ninja").unwrap();
    assert_eq!(manifest.edges[0].command, "sub-tool s");
    assert_eq!(manifest.edges[1].command, "top-tool t");
}

#[test]
fn unknown_rule_and_bad_escape_are_errors() {
    assert!(parse_str("build o: nope\n").is_err());
    assert!(parse_str("x = $!\n").is_err());
}

#[test]
fn canonical_paths_and_shell_quoting() {
    assert_eq!(canonicalize("./a/./b/../c"), "a/c");
    assert_eq!(canonicalize("../x/../y"), "../y");
    assert_eq!(canonicalize("/usr/./lib/../include"), "/usr/include");
    assert_eq!(shell_escape("a/b.o"), "a/b.o");
    assert_eq!(shell_escape("it's"), "'it'\\''s'");
}
