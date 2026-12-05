/*
 * Mitts Build — tests of the rustc diagnostic reports
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;

#[test]
fn a_linker_failure_keeps_the_notes_that_say_why() {
    let long_command = format!("\"link.exe\" {}", "\"/LIBPATH:x\" ".repeat(200));
    let body = format!(
        "error: linking with `link.exe` failed: exit code: 1181\n  |\n  \
         = note: {long_command}\n  \
         = note: LINK : fatal error LNK1181: cannot open input file 'foo.lib'\n          \
         continued linker line\n\nerror: aborting due to 1 previous error\n"
    );
    let errors = parse_rustc_errors(&body);
    let help = errors[0].3.as_deref().unwrap();
    assert!(
        help.contains("LNK1181: cannot open input file 'foo.lib'"),
        "{help}"
    );
    assert!(help.contains("continued linker line"), "{help}");
    assert!(
        help.len() < 1200,
        "the linker command is clipped: {}",
        help.len()
    );
}

#[test]
fn test_parse_rustc_error_with_code_and_location() {
    let stderr = r#"rustc failed for unit 'arrayvec@0.7.6::lib:arrayvec' (exit code 1):
  command: "rustc" "--crate-name" "arrayvec"
  cwd: /tmp/test_dir
error[E0658]: use of unstable library feature rustc_private
 --> src/lib.rs:10:1
  |
10 | extern crate serde;
  | ^^^^^^^^^^^^^^^^^^^
  = help: add `#![feature(rustc_private)]` to the crate attributes to enable
"#;
    let diags = parse_diagnostics(stderr);
    assert_eq!(diags.len(), 1);
    let (diag, cmd, cwd) = &diags[0];
    assert_eq!(
        diag.header,
        "Failed to compile arrayvec v0.7.6 [lib:arrayvec]"
    );
    assert_eq!(diag.code.as_deref(), Some("rustc::E0658"));
    // The source cannot be read (no /tmp/test_dir/src/lib.rs): the location stays, before
    // rustc's help line.
    assert_eq!(
        diag.help.as_deref(),
        Some(
            "src/lib.rs:10:1: use of unstable library feature rustc_private\n\
             add `#![feature(rustc_private)]` to the crate attributes to enable"
        )
    );
    assert!(cmd.is_some());
    assert_eq!(cwd.as_deref(), Some("/tmp/test_dir"));
}

#[test]
fn test_parse_macro_compile_error() {
    let stderr = r#"rustc failed for unit 'glam@0.30.9::lib:glam' (exit code 1):
  command: "rustc" "--crate-name" "glam"
  cwd: /tmp/glam
error: You must specify a math backend. Consider enabling either std, libm, or nostd-libm.
 --> src/lib.rs:94:9
  |
94 | compile_error!("backend missing");
  | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
"#;
    let diags = parse_diagnostics(stderr);
    assert_eq!(diags.len(), 1);
    let (diag, _, _) = &diags[0];
    assert_eq!(diag.header, "Failed to compile glam v0.30.9 [lib:glam]");
    assert_eq!(diag.code.as_deref(), Some("rustc::error"));
}

/// The shape of #236: one E0308 among warnings, with a note of its own that points at
/// another file. rustc's order: a warning before the error, the error, a warning after it.
const ERROR_AMONG_WARNINGS: &str = r#"warning: call to unsafe function `_mm_shuffle_epi8` is unsafe and requires unsafe block
  --> src/simd.rs:3:5
   |
 3 |     _mm_shuffle_epi8(a, b)
   |     ^^^^^^^^^^^^^^^^^^^^^^ call to unsafe function
   |
   = note: consult the function's documentation for information on how to avoid undefined behavior
   = help: in order for the call to be safe, the context requires the following additional target feature: ssse3
   = note: requested on the command line with `-W unsafe-op-in-unsafe-fn`

error[E0308]: mismatched types
  --> src/book/tests.rs:4:19
   |
 4 |     apply(&mut b, action);
   |     -----         ^^^^^^ expected `usize`, found `u64`
   |     |
   |     arguments to this function are incorrect
   |
note: function defined here
  --> src/book/apply.rs:1:8
   |
 1 | pub fn apply(b: &mut Vec<u8>, action: usize) {}
   |        ^^^^^                  -------------
help: you can convert a `u64` to a `usize` and panic if the converted value doesn't fit
   |
 4 |     apply(&mut b, action.try_into().unwrap());
   |                         ++++++++++++++++++++

warning: unnecessary qualification
 --> src/book/level.rs:2:13
  |
2 |     let y = std::mem::take(&mut x);
  |             ^^^^^^^^^^^^^^
  |
  = note: requested on the command line with `-W unused-qualifications`
help: remove the unnecessary path segments
  |
2 -     let y = std::mem::take(&mut x);
2 +     let y = mem::take(&mut x);
  |

error: aborting due to 1 previous error; 2 warnings emitted

For more information about this error, try `rustc --explain E0308`.
"#;

#[test]
fn an_error_among_warnings_keeps_its_own_location_and_notes() {
    let errors = parse_rustc_errors(ERROR_AMONG_WARNINGS);
    assert_eq!(errors.len(), 2, "{errors:?}");
    let (code, msg, loc, help) = &errors[0];
    assert_eq!((code.as_str(), msg.as_str()), ("E0308", "mismatched types"));
    assert_eq!(loc, &Some(("src/book/tests.rs".to_string(), 4, 19)));
    assert_eq!(
        help, &None,
        "the warnings' help and notes are not the error's"
    );
    assert_eq!(
        errors[1].1,
        "aborting due to 1 previous error; 2 warnings emitted"
    );
    assert_eq!(errors[1].3, None);
}

#[test]
fn the_report_shows_the_errors_own_file_and_line() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src/book")).unwrap();
    let tests_rs = "fn t() {\n    let mut b = Vec::new();\n    let action: u64 = 1;\n    apply(&mut b, action);\n}\n";
    std::fs::write(dir.path().join("src/book/tests.rs"), tests_rs).unwrap();
    std::fs::write(
        dir.path().join("src/book/level.rs"),
        "fn l(mut x: Vec<u8>) {\n    let y = std::mem::take(&mut x);\n}\n",
    )
    .unwrap();
    let stderr = format!(
        "rustc failed for unit 'feed@0.1.0::test:feed_unit_test' (exit code 1):\n  \
         command: \"rustc\" \"--crate-name\" \"feed\"\n  cwd: {}\n{ERROR_AMONG_WARNINGS}",
        dir.path().display()
    );
    let diags = parse_diagnostics(&stderr);
    let (diag, _, _) = &diags[0];
    assert_eq!(diag.code.as_deref(), Some("rustc::E0308"));
    let src = diag.src.as_ref().unwrap();
    assert!(src.name().ends_with("tests.rs"), "{}", src.name());
    let offset = diag.span.unwrap().offset();
    assert_eq!(&tests_rs[offset..offset + 6], "action");
    assert_eq!(diag.label.as_deref(), Some("mismatched types"));
    assert_eq!(diag.help, None);
}

#[test]
fn a_note_ends_at_the_next_unindented_line() {
    let body = "error: could not compile\n  |\n  = note: the first note\n          continued\nhelp: a suggestion of another part\n";
    let errors = parse_rustc_errors(body);
    assert_eq!(
        errors[0].3.as_deref(),
        Some("note: the first note\ncontinued")
    );
}
