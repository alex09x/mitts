// Mitts Build — portable CMake key tests.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::*;

#[test]
fn marker_batching_preserves_literals_and_non_marker_lines() {
    let roots = Roots {
        roots: [("/ws/b/".into(), "build/"), ("/ws/".into(), "src/")],
        suffix: String::new(),
        absent: Default::default(),
    };
    let mut hash = Sha256::new();
    roots.hash_markers(
        b"# 1 \"/ws/a\"\n# other\n\"/ws/literal\"\nx# 2 \"/ws/b/x\"\n# 3 \"/ws/b/x\"",
        &mut hash,
    );
    let expected = b"# 1 \"src/a\"\n# other\n\"/ws/literal\"\nx# 2 \"/ws/b/x\"\n# 3 \"build/x\"";
    let mut reference = Sha256::new();
    reference.update(expected);
    assert_eq!(hash.finalize(), reference.finalize());
}

#[test]
fn only_exact_roots_and_children_are_portable() {
    let roots = Roots {
        roots: [
            ("/checkout/build/".into(), "/mitts/build/"),
            ("/checkout/".into(), "/mitts/src/"),
        ],
        suffix: String::new(),
        absent: Default::default(),
    };
    assert_eq!(roots.name("/checkout"), "/mitts/src");
    assert_eq!(roots.name("/checkout/build"), "/mitts/build");
    assert_eq!(roots.name("/checkout/build/a.h"), "/mitts/build/a.h");
    assert_eq!(roots.name("/checkout2/a.h"), "external:/checkout2/a.h");
    assert!(!relative("../other.o"));
    assert!(!relative("/absolute.o"));
    assert!(!relative("name:more"));
}

#[test]
fn archives_naming_a_checkout_path_keep_their_directory_key() {
    let roots = Roots {
        roots: [
            ("/checkout/build/".into(), "/mitts/build/"),
            ("/checkout/".into(), "/mitts/src/"),
        ],
        suffix: String::new(),
        absent: Default::default(),
    };
    let mut edge = Edge {
        command: "/usr/bin/ar qc liba.a a.o && /usr/bin/ranlib liba.a".into(),
        inputs: vec!["CMakeFiles/a.dir/a.o".into()],
        outputs: vec!["liba.a".into()],
        ..Default::default()
    };
    assert!(roots.archive_is_portable(&edge));
    edge.command = "/usr/bin/ar qc liba.a /checkout/build/a.o".into();
    assert!(!roots.archive_is_portable(&edge));
    edge.command = "/usr/bin/ar qc liba.a @rsp".into();
    edge.rspfile_content = "/checkout/other.o".into();
    assert!(!roots.archive_is_portable(&edge));
    edge.rspfile_content.clear();
    edge.inputs.push("/abs/b.o".into());
    assert!(!roots.archive_is_portable(&edge));
}
