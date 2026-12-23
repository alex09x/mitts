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

/// The colors by name, so that a test reads: `<red>error[E0308]</><bold>: mismatched</>`.
fn named(text: &str) -> String {
    [
        (RED, "<red>"),
        (YELLOW, "<yellow>"),
        (GREEN, "<green>"),
        (CYAN, "<cyan>"),
        (BLUE, "<blue>"),
        (BOLD, "<bold>"),
        (RESET, "</>"),
    ]
    .iter()
    .fold(highlight(text), |text, (code, name)| {
        text.replace(code, name)
    })
}

fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('\x1b') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        rest = &rest[rest.find('m').unwrap() + 1..];
    }
    out + rest
}

const MISMATCH: &str = "\
error[E0308]: mismatched types
 --> src/lib.rs:1:21
  |
1 | pub fn f() -> u32 { \"a\" }
  |               ---   ^^^ expected `u32`, found `&str`
  |               |
  |               expected `u32` because of return type
";

#[test]
fn an_error_gets_rustcs_colors() {
    assert_eq!(
        named(MISMATCH),
        "\
<red>error[E0308]</><bold>: mismatched types</>
<blue> --></> src/lib.rs:1:21
<blue>  |</>
<blue>1 |</> pub fn f() -> u32 { \"a\" }
<blue>  |</>               <blue>---</>   <red>^^^</> <red>expected `u32`, found `&str`</>
<blue>  |</>               <blue>|</>
<blue>  |</>               <blue>expected `u32` because of return type</>
"
    );
}

#[test]
fn a_label_below_a_span_has_the_spans_color() {
    let text = "\
warning: unused
 --> src/lib.rs:2:5
  |
2 |     a.b(c)
  |     ^   - later here
  |     |
  |     first here
";
    let lines: Vec<String> = named(text).lines().map(str::to_string).collect();
    assert_eq!(
        lines[4],
        "<blue>  |</>     <yellow>^</>   <blue>-</> <blue>later here</>"
    );
    assert_eq!(lines[5], "<blue>  |</>     <yellow>|</>");
    assert_eq!(lines[6], "<blue>  |</>     <yellow>first here</>");
}

#[test]
fn notes_and_suggestions_are_told_apart() {
    let text = "\
note: function defined here
 --> src/lib.rs:1:8
  |
1 | pub fn f(x: u32) {}
  |        ^ ------
help: consider this
  |
2 - f(1, 2)
2 + f(1)
  |
  = note: `#[warn(unused)]` on by default
";
    assert_eq!(
        named(text),
        "\
<green>note</><bold>: function defined here</>
<blue> --></> src/lib.rs:1:8
<blue>  |</>
<blue>1 |</> pub fn f(x: u32) {}
<blue>  |</>        <green>^</> <blue>------</>
<cyan>help</><bold>: consider this</>
<blue>  |</>
<blue>2 </><red>-</> f(1, 2)
<blue>2 </><green>+</> f(1)
<blue>  |</>
<blue>  =</><bold> note</>: `#[warn(unused)]` on by default
"
    );
}

#[test]
fn the_short_format_and_the_closing_line_are_colored_too() {
    assert_eq!(
        named("src/lib.rs:1:21: error[E0308]: mismatched types: expected `u32`\n"),
        "src/lib.rs:1:21: <red>error[E0308]</><bold>: mismatched types: expected `u32`</>\n"
    );
    assert_eq!(
        named("error: could not compile `d` (lib)\n\nCaused by:\n  exit: error\n"),
        "<red>error</><bold>: could not compile `d` (lib)</>\n\nCaused by:\n  exit: error\n"
    );
}

/// Colors are all that is added, whatever the text is.
#[test]
fn the_text_itself_never_changes() {
    for text in [
        MISMATCH,
        "",
        "\n\n",
        "no newline at the end",
        "error",
        "error[E0308",
        "warning[]: empty code\n",
        "  | |_____^ expected `()`, found `u32`\n   |  _____^\n12 | /     match x {\n13 | |     }\n   | |_____- это длинная метка\n",
        "...\n10 |     é ├─ 名前\n   |     ^ ----- метка\n",
        "error: linking with `cc` failed: exit status: 1\n  |\n  = note:  \"cc\" \"-m64\"\n  = note: ld: symbol(s) not found\n          clang: error: linker command failed\n",
        "[mitts::stats] compiled=1 cached=0\n⏳ demo is still compiling\n",
        "a: error: b: warning: c\n1:2: error\n::: error:\n = \n-\n+\n| x\n",
    ] {
        assert_eq!(plain(&highlight(text)), text);
    }
}

#[test]
fn a_file_name_or_message_with_a_level_in_it_is_no_level() {
    for text in [
        "errors: 3\n",
        "error in the script\n",
        "note that\n",
        "thread 'main' panicked at src/x.rs: error: y\n",
    ] {
        assert_eq!(highlight(text), text);
    }
}
