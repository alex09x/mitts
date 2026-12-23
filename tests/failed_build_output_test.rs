/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a failed build prints: the compiler's own text once, then one line that names the
//! crate, in Cargo's words. `check` and `build` used to print every error a second time in a
//! frame, `test` only the frame, `run` the text with Mitts' internal header, and `test`, `run`
//! and `llvm-cov` no warnings at all when stderr was not a terminal, as under CI.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use tempfile::TempDir;

struct Project {
    dir: TempDir,
}

impl Project {
    fn new(files: &[(&str, &str)]) -> Self {
        let project = Self {
            dir: TempDir::new().unwrap(),
        };
        project.write(
            "Cargo.toml",
            "[package]\nname = \"demo-kit\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n\n[[bench]]\nname = \"speed\"\nharness = false\n",
        );
        project.write("benches/speed.rs", "fn main() {}\n");
        for (path, text) in files {
            project.write(path, text);
        }
        project
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("demo")
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mitts"));
        command
            .args(args)
            .current_dir(self.root())
            .env("MITTS_CACHE_DIR", self.dir.path().join("cache"))
            .env("CARGO_HOME", self.dir.path().join("cargo-home"))
            .env_remove("RUSTC_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
            .env_remove("CARGO_TERM_COLOR")
            .env_remove("MITTS_VERBOSE");
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

/// stderr of a build that must fail; nothing of the failure may be on stdout.
fn failure(output: &Output, what: &str) -> String {
    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert_eq!(
        output.status.code(),
        Some(101),
        "{what}\n{stdout}\n{stderr}"
    );
    assert!(!stdout.contains("error"), "{what}: stdout\n{stdout}");
    stderr
}

fn last_line(text: &str) -> &str {
    text.lines().rfind(|line| !line.is_empty()).unwrap_or("")
}

#[test]
fn every_command_shows_a_compile_error_once_and_closes_like_cargo() {
    let project = Project::new(&[
        ("src/lib.rs", "pub fn f() -> u32 { \"a\" }\n"),
        ("src/main.rs", "fn main() { demo_kit::f(); }\n"),
    ]);
    for args in [
        &["build"][..],
        &["check"],
        &["check", "-q"],
        &["clippy"],
        &["test"],
        &["test", "--no-run", "--keep-going"],
        &["bench"],
        &["run"],
        &["run", "-q"],
        &["doc"],
        &["rustc", "--lib"],
        &["llvm-cov", "--no-run"],
    ] {
        let what = args.join(" ");
        let stderr = failure(&project.run(args), &what);
        assert_eq!(
            stderr.matches("mismatched types").count(),
            1,
            "{what}: the error once\n{stderr}"
        );
        let before_summary = stderr.split_once("error: could not compile").unwrap().0;
        assert!(
            before_summary.contains("mismatched types"),
            "{what}: the diagnostic must precede the first target summary\n{stderr}"
        );
        assert_eq!(
            stderr
                .matches("For more information about this error")
                .count(),
            1,
            "{what}: rustc's advice once\n{stderr}"
        );
        assert!(
            stderr
                .contains("\nerror: could not compile `demo-kit` (lib) due to 1 previous error\n"),
            "{what}: the crate is named\n{stderr}"
        );
        for noise in [
            "aborting due to",
            "Failed to compile",
            "rustc failed for unit",
            "--crate-name",
        ] {
            assert!(!stderr.contains(noise), "{what}: {noise}\n{stderr}");
        }
    }
}

#[test]
fn each_failed_target_is_named() {
    let broken = "fn main() { let x: u32 = \"a\"; }\n";
    let project = Project::new(&[
        ("src/lib.rs", "pub fn f() {}\n"),
        ("src/bin/my-tool.rs", broken),
        ("examples/ex-a.rs", broken),
        ("tests/it-b.rs", broken),
        ("benches/speed.rs", broken),
    ]);
    let args = ["check", "--all-targets", "--keep-going"];
    let stderr = failure(&project.run(&args), "check --all-targets");
    for target in [
        "bin \"my-tool\"",
        "bin \"my-tool\" test",
        "example \"ex-a\"",
        "test \"it-b\"",
        "bench \"speed\"",
    ] {
        let line = format!("error: could not compile `demo-kit` ({target}) due to ");
        assert_eq!(stderr.matches(&line).count(), 1, "{target}\n{stderr}");
    }
}

#[test]
fn warnings_reach_stderr_when_it_is_not_a_terminal() {
    let project = Project::new(&[
        ("src/lib.rs", "pub fn f() { let left_over = 1; }\n"),
        ("src/main.rs", "fn main() { demo_kit::f() }\n"),
        ("benches/speed.rs", "fn main() { demo_kit::f() }\n"),
    ]);
    for args in [
        &["check"][..],
        &["test"],
        &["test", "-v"],
        &["bench"],
        &["run"],
        // The second run compiles nothing: the warnings come back from the cache.
        &["run"],
        &["llvm-cov", "--no-run"],
    ] {
        let output = project.run(args);
        let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
        assert!(output.status.success(), "{args:?}\n{stdout}\n{stderr}");
        assert_eq!(
            stderr.matches("unused variable: `left_over`").count(),
            1,
            "{args:?}\n{stderr}"
        );
        assert!(!stdout.contains("left_over"), "{args:?}\n{stdout}");
    }
}

#[test]
fn a_build_script_that_fails_is_shown_once_with_what_it_printed() {
    let project = Project::new(&[
        ("src/lib.rs", "pub fn f() {}\n"),
        ("src/main.rs", "fn main() {}\n"),
        (
            "build.rs",
            "fn main() { println!(\"cargo:warning=look here\"); eprintln!(\"no such library\"); std::process::exit(3) }\n",
        ),
    ]);
    for args in [
        &["build"][..],
        &["test"],
        &["check", "--message-format", "short"],
        &["check", "--message-format", "json-render-diagnostics"],
    ] {
        let what = args.join(" ");
        let stderr = failure(&project.run(args), &what);
        let start = "error: failed to run custom build command for `demo-kit v0.1.0 (";
        assert_eq!(stderr.matches(start).count(), 1, "{what}\n{stderr}");
        assert!(
            stderr
                .contains("\n\nCaused by:\n  process didn't exit successfully: `build.rs` (exit "),
            "{what}\n{stderr}"
        );
        assert!(
            stderr.contains(
                "\n  --- stdout\n  cargo:warning=look here\n  --- stderr\n  no such library\n"
            ),
            "{what}\n{stderr}"
        );
    }
}

/// A build script that does not compile is an error of the code like any other: in JSON it is
/// a record on stdout, where plain `--message-format json` used to say nothing about it.
#[test]
fn a_build_script_that_does_not_compile_is_reported_in_every_format() {
    let project = Project::new(&[
        ("src/lib.rs", "pub fn f() {}\n"),
        ("build.rs", "fn main() { let x: u32 = \"a\"; }\n"),
    ]);
    let closing = "error: could not compile `demo-kit` (build script) due to 1 previous error";
    let stderr = failure(&project.run(&["build"]), "build");
    assert_eq!(stderr.matches("mismatched types").count(), 1, "{stderr}");
    assert!(stderr.contains(" --> build.rs:1:"), "{stderr}");
    assert_eq!(last_line(&stderr), closing, "{stderr}");
    assert!(!stderr.contains("multiple output types"), "{stderr}");

    let output = project.run(&["check", "--message-format", "json"]);
    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    let errors: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("stdout is JSON"))
        .filter(|record: &serde_json::Value| record["message"]["level"] == "error")
        .collect();
    assert_eq!(errors.len(), 1, "{stdout}");
    assert_eq!(errors[0]["target"]["kind"][0], "custom-build", "{stdout}");
    assert_eq!(errors[0]["message"]["code"]["code"], "E0308", "{stdout}");
    assert_eq!(last_line(&stderr), closing, "{stderr}");
}

#[test]
fn json_leaves_the_closing_line_to_stderr() {
    let project = Project::new(&[("src/lib.rs", "pub fn f() -> u32 { \"a\" }\n")]);
    for args in [
        &["check", "--message-format", "json"][..],
        &["test", "--no-run", "--message-format", "json"],
    ] {
        let output = project.run(args);
        let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
        assert!(!stdout.contains("aborting due to"), "{stdout}");
        assert!(
            stdout.contains("\"reason\":\"compiler-message\""),
            "{stdout}"
        );
        assert!(
            stderr.contains("error: could not compile `demo-kit` (lib) due to 1 previous error\n"),
            "{args:?}\n{stderr}"
        );
        assert!(!stderr.contains("mismatched types"), "{args:?}\n{stderr}");
    }
    // The format cargo-nextest asks for: the diagnostics on stderr, each once.
    let output = project.run(&[
        "test",
        "--no-run",
        "--keep-going",
        "--message-format",
        "json-render-diagnostics",
    ]);
    let stderr = text(&output.stderr);
    for once in [
        "mismatched types",
        "For more information about this error",
        "error: could not compile `demo-kit` (lib) due to 1 previous error\n",
        "error: could not compile `demo-kit` (lib test) due to 1 previous error\n",
    ] {
        assert_eq!(stderr.matches(once).count(), 1, "{once}\n{stderr}");
    }
}

/// Only rustc's own closing line is left out, not an error whose text starts like it.
#[test]
fn an_error_worded_like_the_closing_line_is_still_shown() {
    let error = "aborting due to missing schema";
    let project = Project::new(&[(
        "src/lib.rs",
        &format!("compile_error!(\"{error}\");\n") as &str,
    )]);
    let closing = "error: could not compile `demo-kit` (lib) due to 1 previous error";
    let stderr = failure(&project.run(&["check"]), "check");
    assert_eq!(
        stderr.matches(error).count(),
        2,
        "text and snippet\n{stderr}"
    );
    assert_eq!(last_line(&stderr), closing, "{stderr}");
    let output = project.run(&["check", "--message-format", "json"]);
    assert_eq!(
        text(&output.stdout)
            .matches(&format!("\"message\":\"{error}\""))
            .count(),
        1
    );
    let args = ["check", "--message-format", "json-render-diagnostics"];
    let stderr = text(&project.run(&args).stderr);
    assert!(stderr.contains(&format!("error: {error}\n")), "{stderr}");
    assert_eq!(last_line(&stderr), closing, "{stderr}");
}

#[test]
fn colors_are_rustcs_and_only_where_they_are_wanted() {
    let project = Project::new(&[("src/lib.rs", "pub fn f() -> u32 { \"a\" }\n")]);
    let plain = failure(&project.run(&["check"]), "check");
    assert!(!plain.contains('\x1b'), "{plain}");
    let colored = failure(
        &project.run(&["check", "--color", "always"]),
        "--color always",
    );
    for part in [
        "\x1b[1;91merror[E0308]\x1b[0m\x1b[1m: mismatched types\x1b[0m\n",
        "\x1b[1;91m^^^\x1b[0m",
        "\x1b[1;91merror\x1b[0m\x1b[1m: could not compile `demo-kit` (lib)",
    ] {
        assert!(colored.contains(part), "{part:?}\n{colored:?}");
    }
}

#[cfg(unix)]
fn script(path: &std::path::Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// rustc killed for want of memory prints nothing, and a wrapper can fail without a word: only
/// the end of the process says what happened.
#[cfg(unix)]
#[test]
fn a_compiler_that_ends_without_a_word_is_reported_with_its_command_and_status() {
    for (end, status) in [
        ("kill -9 $$", "(signal: 9"),
        ("exit 42", "(exit status: 42)"),
    ] {
        let project = Project::new(&[("src/lib.rs", "pub fn f() {}\n")]);
        let wrapper = project.dir.path().join("wrapper.sh");
        script(
            &wrapper,
            &format!(
                "#!/bin/sh\ncase \"$*\" in *'--crate-name demo_kit'*) {end};; esac\nexec \"$@\"\n"
            ),
        );
        let output = project
            .command(&["build"])
            .env("RUSTC_WRAPPER", &wrapper)
            .output()
            .unwrap();
        let stderr = failure(&output, end);
        let expected = "error: could not compile `demo-kit` (lib)\n\nCaused by:\n  process didn't exit successfully: `";
        assert_eq!(stderr.matches(expected).count(), 1, "{end}\n{stderr}");
        let cause = last_line(&stderr);
        assert!(cause.contains("--crate-name demo_kit "), "{cause}");
        assert!(cause.contains(status), "{cause}");
    }
}

/// The linker in rustc's message is the one the user configured, not Mitts, which starts it
/// to measure it.
#[cfg(unix)]
#[test]
fn a_failed_link_names_the_real_linker() {
    let project = Project::new(&[
        ("src/lib.rs", "pub fn f() {}\n"),
        (
            "src/main.rs",
            "extern \"C\" { fn no_such_symbol(); }\nfn main() { unsafe { no_such_symbol() } }\n",
        ),
    ]);
    let stderr = failure(&project.run(&["build"]), "link");
    assert_eq!(
        stderr.matches("linking with `cc` failed").count(),
        1,
        "{stderr}"
    );
    assert!(stderr.contains("no_such_symbol"), "{stderr}");
    assert!(
        !stderr.contains(env!("CARGO_BIN_EXE_mitts")),
        "the wrapper is not named\n{stderr}"
    );
    assert_eq!(
        last_line(&stderr),
        "error: could not compile `demo-kit` (bin \"demo-kit\") due to 1 previous error",
        "{stderr}"
    );
}
