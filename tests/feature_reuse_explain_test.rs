/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The fixture from issue #365: a dependency with an optional feature, built for tests and
//! for a binary with and without that feature. A matching dependency is reused, a changed
//! feature set needs a new artifact, a test target is not the standalone binary, and
//! `mitts explain --snapshot` / `--compare` says which units keep their key and why the
//! others changed.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const DEP: &str = "repro-dep@0.1.0::lib:repro_dep";
const BIN: &str = "feature-reuse-repro@0.1.0::bin:feature-reuse-repro";

struct Fixture {
    dir: TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("reuse");
        let write = |rel: &str, body: &str| {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        };
        write(
            "Cargo.toml",
            "[package]\nname = \"feature-reuse-repro\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
             [features]\nlocal-web = []\npreserve_order = [\"repro-dep/preserve_order\"]\n\n\
             [dependencies]\nrepro-dep = { path = \"dep\" }\n",
        );
        write(
            "dep/Cargo.toml",
            "[package]\nname = \"repro-dep\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
             [features]\npreserve_order = []\n",
        );
        write(
            "dep/src/lib.rs",
            "pub fn ordered() -> bool {\n    cfg!(feature = \"preserve_order\")\n}\n",
        );
        write(
            "src/main.rs",
            "fn main() {\n    println!(\"{}\", repro_dep::ordered());\n}\n\n\
             #[test]\nfn feature_wiring_matches() {\n    \
             assert_eq!(repro_dep::ordered(), cfg!(feature = \"preserve_order\"));\n}\n",
        );
        Self { dir, root }
    }

    fn mitts(&self, args: &[&str]) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .current_dir(&self.root)
            .args(args)
            .arg("--cache-dir")
            .arg(self.dir.path().join("cache"))
            .env("CARGO_HOME", self.dir.path().join("cargo-home"))
            .env_remove("RUSTC_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER")
            .env_remove("MITTS_FAST_LOCK")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "mitts {args:?}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    /// `(compiled, cached)` from the `[mitts::stats]` line of a build.
    fn build(&self, args: &[&str]) -> (u32, u32) {
        let out = self.mitts(args);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let line = text
            .lines()
            .find(|l| l.contains("[mitts::stats]"))
            .unwrap_or_else(|| panic!("no stats line in:\n{text}"));
        let field = |name: &str| -> u32 {
            line.split_whitespace()
                .find_map(|w| w.strip_prefix(&format!("{name}=")))
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(|| panic!("no {name}= in {line}"))
        };
        (field("compiled"), field("cached"))
    }

    fn path(&self, name: &str) -> String {
        self.dir.path().join(name).display().to_string()
    }

    fn compare(&self, features: &str, base: &Path) -> serde_json::Value {
        let out = self.mitts(&[
            "explain",
            "--features",
            features,
            "--json",
            "--compare",
            base.to_str().unwrap(),
        ]);
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

fn status<'a>(report: &'a serde_json::Value, unit: &str) -> &'a serde_json::Value {
    report["units"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["unit"] == unit)
        .unwrap_or_else(|| panic!("{unit} missing from {report}"))
}

#[test]
fn feature_sets_reuse_what_matches_and_explain_says_why_the_rest_changed() {
    let fx = Fixture::new();
    assert_eq!(
        fx.build(&["test", "--offline", "--features", "local-web"]),
        (3, 0)
    );
    // The unit test is not the binary: the binary compiles, the dependency is reused.
    assert_eq!(
        fx.build(&["build", "--offline", "--features", "local-web"]),
        (1, 1)
    );
    let base = fx.path("base.json");
    fx.mitts(&["explain", "--features", "local-web", "--snapshot", &base]);

    // A feature that reaches the dependency gives it a new key, and the binary with it.
    let both = "local-web,preserve_order";
    assert_eq!(
        fx.build(&["build", "--offline", "--features", both]),
        (2, 0)
    );
    // Repeating it compiles nothing.
    assert_eq!(fx.build(&["build", "--offline", "--features", both]).0, 0);

    let report = fx.compare(both, Path::new(&base));
    let dep = status(&report, DEP);
    assert_eq!(dep["status"], "changed");
    assert_eq!(dep["reasons"][0], "features added: preserve_order");
    let bin = status(&report, BIN);
    assert_eq!(bin["status"], "changed");
    let reasons: Vec<&str> = bin["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.as_str().unwrap())
        .collect();
    assert!(
        reasons.contains(&format!("dependencies with a new key: {DEP}").as_str()),
        "{reasons:?}"
    );

    // The same feature set keeps every key.
    let same = fx.compare("local-web", Path::new(&base));
    assert_eq!(status(&same, DEP)["status"], "same");
    assert_eq!(status(&same, BIN)["status"], "same");

    let text = fx.mitts(&["explain", "--features", both, "--compare", &base]);
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("0 same key (reusable), 2 changed"), "{text}");
    assert!(text.contains(&format!("changed  {DEP}")), "{text}");
}
