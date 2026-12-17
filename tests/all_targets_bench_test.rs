/*
 * Mitts Build — all-targets bench and example regressions
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::process::Command;

#[test]
fn all_targets_runs_example_tests_once_and_propagates_failure() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("example-probe");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("examples")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='example-probe'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    std::fs::write(root.join("src/lib.rs"), "#[test] fn library_test() {}").unwrap();
    std::fs::write(
        root.join("examples/demo.rs"),
        r#"fn main() {}
        #[test]
        fn example_test() {
            assert!(std::env::var_os("PROBE_FAIL").is_none(), "example failure");
        }"#,
    )
    .unwrap();
    let run = |args: &[&str], fail: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mitts"));
        cmd.current_dir(&root)
            .args(["test", "--offline", "--cache-dir"])
            .arg(temp.path().join("cache"))
            .args(args)
            .env_remove("PROBE_FAIL");
        if fail {
            cmd.env("PROBE_FAIL", "1");
        }
        let output = cmd.output().unwrap();
        let log = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.status.success(), !fail, "{log}");
        log
    };
    let list = run(&["--all-targets", "-q", "--", "--list"], false);
    assert_eq!(list.matches("library_test: test").count(), 1, "{list}");
    assert_eq!(list.matches("example_test: test").count(), 1, "{list}");
    let both = run(&["--all-targets", "--examples"], false);
    assert_eq!(
        both.matches("test example_test ... ok").count(),
        1,
        "{both}"
    );
    assert_eq!(
        both.matches("test library_test ... ok").count(),
        1,
        "{both}"
    );
    let examples = run(&["--examples", "-q", "--", "--list"], false);
    assert_eq!(examples.matches("example_test: test").count(), 1);
    assert!(!examples.contains("library_test: test"));
    let plain = run(&["-q", "--", "--list"], false);
    assert!(!plain.contains("example_test: test"));
    let failed = run(&["--all-targets", "-q"], true);
    assert!(failed.contains("example failure"), "{failed}");
}

#[test]
fn all_targets_checks_examples_and_benches_and_builds_benches_for_test() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let dev_dep = temp.path().join("dev-dep");
    std::fs::create_dir_all(dev_dep.join("src")).unwrap();
    std::fs::write(
        dev_dep.join("Cargo.toml"),
        "[package]\nname='dev-dep'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    std::fs::write(dev_dep.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
    for dir in ["src", "benches", "examples"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::write(root.join("Cargo.toml"), format!("[package]\nname='all-targets'\nversion='0.1.0'\nedition='2021'\n[dev-dependencies]\ndev-dep={{path={:?}}}\n[[bench]]\nname='b'\nharness=false\n", dev_dep)).unwrap();
    std::fs::write(root.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
    std::fs::write(
        root.join("benches/b.rs"),
        "const BAD: u8 = \"wrong\"; fn main() {}\n",
    )
    .unwrap();
    std::fs::write(root.join("examples/e.rs"), "fn main() { dev_dep::f(); }\n").unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_mitts"))
            .current_dir(&root)
            .args(args)
            .arg("--offline")
            .arg("--cache-dir")
            .arg(temp.path().join("cache"))
            .arg("--target-dir")
            .arg(temp.path().join("target"))
            .output()
            .unwrap()
    };
    let output = run(&["check", "--all-targets"]);
    assert!(
        !output.status.success(),
        "check must detect the broken benchmark"
    );
    for flags in [
        &["test", "--all-targets", "--no-run"][..],
        &["test", "--benches", "--no-run"][..],
    ] {
        let output = run(flags);
        assert!(
            !output.status.success(),
            "test must compile the broken benchmark"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("mismatched types"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::write(root.join("benches/b.rs"), "fn main() { dev_dep::f(); }\n").unwrap();
    std::fs::write(
        root.join("examples/e.rs"),
        "const BAD: u8 = \"wrong\"; fn main() {}\n",
    )
    .unwrap();
    let output = run(&["check", "--all-targets"]);
    assert!(
        !output.status.success(),
        "check must detect the broken example"
    );
    std::fs::write(root.join("examples/e.rs"), "fn main() { dev_dep::f(); }\n").unwrap();
    std::fs::write(
        root.join("src/main.rs"),
        "const BAD: u8 = \"wrong\"; fn main() {}\n",
    )
    .unwrap();
    let output = run(&["check", "--all-targets"]);
    assert!(
        !output.status.success(),
        "check must detect the broken binary"
    );
    std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
    let output = run(&["check", "--all-targets"]);
    assert!(
        output.status.success(),
        "{}\nlock: {}",
        String::from_utf8_lossy(&output.stderr),
        std::fs::read_to_string(root.join("Cargo.lock")).unwrap_or_default()
    );
    for flags in [
        &["test", "--all-targets", "--no-run"][..],
        &["test", "--benches", "--no-run"][..],
    ] {
        let output = run(flags);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
