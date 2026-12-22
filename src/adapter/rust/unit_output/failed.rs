/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The text of a unit that failed, worded as Cargo words it: the compiler's diagnostics and
//! then, in place of rustc's `error: aborting due to ...`, one line that names the crate.

use super::super::manifest_models::TestRole;
use super::super::test_selection::test_role;
use super::super::types::PlannedCompilationUnit;
use std::path::Path;

/// The counts in rustc's closing message, `aborting due to 2 previous errors; 1 warning
/// emitted`. An error of the code can start with the same words: `compile_error!` takes any.
pub(crate) fn counts_of(message: &str) -> Option<&str> {
    let counts = message.strip_prefix("aborting ")?.trim_end();
    counts
        .strip_prefix("due to ")?
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start()
        .starts_with("previous error")
        .then_some(counts)
}

/// A failed compiler's text, split at rustc's closing line.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Parts<'a> {
    pub diagnostics: &'a str,
    /// `due to 2 previous errors; 1 warning emitted`.
    pub counts: Option<&'a str>,
    /// `For more information about this error, try ...`.
    pub notes: &'a str,
}

pub(super) fn split(text: &str) -> Parts<'_> {
    let mut end = text.len();
    for line in text.split_inclusive('\n').rev() {
        let at = end - line.len();
        if let Some(counts) = line.strip_prefix("error: ").and_then(counts_of) {
            let notes = &text[end..];
            return Parts {
                diagnostics: &text[..at],
                counts: Some(counts),
                notes: notes.strip_prefix('\n').unwrap_or(notes),
            };
        }
        end = at;
    }
    Parts {
        diagnostics: text,
        counts: None,
        notes: "",
    }
}

/// The counts of rustc's closing diagnostic in JSON output.
pub(super) fn json_counts(output: &str) -> Option<String> {
    output
        .lines()
        .rev()
        .filter(|line| line.contains("\"aborting due to "))
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find_map(|diagnostic| closing_counts(&diagnostic).map(str::to_string))
}

/// The counts when `diagnostic` is rustc's closing one, which points at no code.
pub(crate) fn closing_counts(diagnostic: &serde_json::Value) -> Option<&str> {
    diagnostic["spans"]
        .as_array()
        .is_none_or(|spans| spans.is_empty())
        .then(|| diagnostic["message"].as_str().and_then(counts_of))?
}

/// `error: could not compile `demo` (lib) due to 2 previous errors`, with the reason below
/// it when the compiler has not said what is wrong.
pub(super) fn closing_line(
    unit: &PlannedCompilationUnit,
    counts: Option<&str>,
    cause: Option<&str>,
) -> String {
    let mut text = format!("error: could not compile {}", named(unit));
    if let Some(counts) = counts {
        text.push(' ');
        text.push_str(counts);
    }
    if let Some(cause) = cause {
        text.push_str(&caused_by(cause));
    }
    text.push('\n');
    text
}

/// Cargo's paragraph for the error behind an error.
pub(super) fn caused_by(cause: &str) -> String {
    let mut text = String::from("\n\nCaused by:");
    for line in cause.trim_end().lines() {
        text.push('\n');
        if !line.is_empty() {
            text.push_str("  ");
            text.push_str(line);
        }
    }
    text
}

/// The unit as Cargo names it: `` `demo` (bin "tool" test) ``.
fn named(unit: &PlannedCompilationUnit) -> String {
    let quoted = |kind: &str| format!("{kind} \"{}\"", unit.target_name);
    let target = match unit.kind.as_str() {
        "custom-build" => "build script".to_string(),
        kind @ ("bin" | "example" | "bench") => quoted(kind),
        "test" | "custom-test" => test_target(unit),
        _ => "lib".to_string(),
    };
    format!("`{}` ({target})", unit.package_name)
}

/// The target of a test executable, of which a plan has one kind: unit tests are told by the
/// name Mitts gives them, benchmarks and examples by the directory Cargo looks for them in.
fn test_target(unit: &PlannedCompilationUnit) -> String {
    let package = unit.manifest_path.parent().unwrap_or(Path::new(""));
    let within = |dir: &str| unit.src_path.starts_with(package.join(dir));
    let name = &unit.target_name;
    if within("tests") {
        return format!("test \"{name}\"");
    }
    match test_role(name) {
        TestRole::LibUnit => "lib test".to_string(),
        TestRole::BinUnit(bin) => {
            let bin = super::super::unit_env::cargo_bin_name(unit).unwrap_or(bin);
            format!("bin \"{bin}\" test")
        }
        _ if within("benches") => format!("bench \"{name}\""),
        _ if within("examples") => format!("example \"{name}\""),
        _ => format!("test \"{name}\""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn unit(kind: &str, target: &str, src: &str) -> PlannedCompilationUnit {
        PlannedCompilationUnit {
            package_name: "demo-kit".to_string(),
            target_name: target.to_string(),
            kind: kind.to_string(),
            src_path: PathBuf::from(src),
            manifest_path: PathBuf::from("/w/Cargo.toml"),
            ..PlannedCompilationUnit::default()
        }
    }

    #[test]
    fn rustcs_closing_line_is_taken_out_and_its_counts_kept() {
        let text = "error[E0308]: mismatched types\n --> src/lib.rs:1:21\n\nerror: aborting due to 1 previous error; 1 warning emitted\n\nFor more information about this error, try `rustc --explain E0308`.\n";
        assert_eq!(
            split(text),
            Parts {
                diagnostics: "error[E0308]: mismatched types\n --> src/lib.rs:1:21\n\n",
                counts: Some("due to 1 previous error; 1 warning emitted"),
                notes: "For more information about this error, try `rustc --explain E0308`.\n",
            }
        );
    }

    #[test]
    fn text_without_a_closing_line_is_all_diagnostics() {
        for text in ["", "error: the compiler unexpectedly panicked\n"] {
            let parts = split(text);
            assert_eq!((parts.diagnostics, parts.counts), (text, None));
        }
        // The words inside a diagnostic are not the closing line, and neither is an error
        // that only starts like it.
        let quoted = "error: x\n  = note: error: aborting due to 1 previous error\n";
        assert_eq!(split(quoted).counts, None);
        let own = "error: aborting due to missing schema\n --> src/lib.rs:1:1\n";
        assert_eq!(split(own).diagnostics, own);
        let both = format!("{own}\nerror: aborting due to previous error\n\n");
        let parts = split(&both);
        assert_eq!(parts.diagnostics, format!("{own}\n"));
        assert_eq!(parts.counts, Some("due to previous error"));
        assert_eq!(
            split("error: aborting due to 3 previous errors").diagnostics,
            ""
        );
    }

    #[test]
    fn json_output_gives_the_counts_too() {
        let output = "{\"$message_type\":\"diagnostic\",\"message\":\"mismatched types\",\"level\":\"error\"}\n{\"$message_type\":\"diagnostic\",\"message\":\"aborting due to 1 previous error\",\"level\":\"error\"}\n{\"message\":\"For more information\"}\n";
        assert_eq!(
            json_counts(output).as_deref(),
            Some("due to 1 previous error")
        );
        assert_eq!(json_counts("not json \"aborting due\"\n"), None);
    }

    #[test]
    fn units_are_named_as_cargo_names_them() {
        for (kind, target, src, expected) in [
            ("lib", "demo_kit", "/w/src/lib.rs", "lib"),
            ("proc-macro", "demo_kit", "/w/src/lib.rs", "lib"),
            ("cdylib,rlib", "demo_kit", "/w/src/lib.rs", "lib"),
            ("bin", "tool-a", "/w/src/main.rs", "bin \"tool-a\""),
            ("example", "ex-a", "/w/examples/ex-a.rs", "example \"ex-a\""),
            (
                "custom-build",
                "build_script_build",
                "/w/build.rs",
                "build script",
            ),
            ("test", "demo_kit_unit_test", "/w/src/lib.rs", "lib test"),
            (
                "test",
                "tool_bin_test",
                "/w/src/main.rs",
                "bin \"tool\" test",
            ),
            ("test", "it-b", "/w/tests/it-b.rs", "test \"it-b\""),
            ("test", "deep", "/w/tests/deep/main.rs", "test \"deep\""),
            (
                "test",
                "my_bin_test",
                "/w/tests/my_bin_test.rs",
                "test \"my_bin_test\"",
            ),
            (
                "custom-test",
                "be-c",
                "/w/benches/be-c.rs",
                "bench \"be-c\"",
            ),
            (
                "test",
                "shown",
                "/w/examples/shown/main.rs",
                "example \"shown\"",
            ),
        ] {
            assert_eq!(
                closing_line(&unit(kind, target, src), None, None),
                format!("error: could not compile `demo-kit` ({expected})\n")
            );
        }
    }

    #[test]
    fn the_reason_follows_when_the_compiler_gave_none() {
        assert_eq!(
            closing_line(
                &unit("lib", "demo_kit", "/w/src/lib.rs"),
                Some("due to 1 previous error"),
                Some("process didn't exit successfully: `rustc x` (signal: 9 (SIGKILL))\n--- stderr\n\nkilled\n"),
            ),
            "error: could not compile `demo-kit` (lib) due to 1 previous error\n\nCaused by:\n  process didn't exit successfully: `rustc x` (signal: 9 (SIGKILL))\n  --- stderr\n\n  killed\n"
        );
    }
}
