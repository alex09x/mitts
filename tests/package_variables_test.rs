/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The variables that tell a package about itself (`CARGO_PKG_*`, `CARGO_MANIFEST_*`, ...) have
//! the values Cargo gives them, wherever they can be read. `env!("CARGO_MANIFEST_PATH")` and
//! `env!("CARGO_PKG_LICENSE_FILE")` did not compile under Mitts, and `CARGO_PKG_README` was
//! empty for a package that does not name its README. The crate's own name is compared too:
//! the unit tests of a program were in the crate `<program>_bin_test` (#399).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const VARIABLES: [&str; 15] = [
    "CARGO_MANIFEST_PATH",
    "CARGO_MANIFEST_DIR",
    "CARGO_PKG_LICENSE_FILE",
    "CARGO_PKG_LICENSE",
    "CARGO_PKG_README",
    "CARGO_PKG_DESCRIPTION",
    "CARGO_PKG_HOMEPAGE",
    "CARGO_PKG_REPOSITORY",
    "CARGO_PKG_AUTHORS",
    "CARGO_PKG_RUST_VERSION",
    "CARGO_PKG_VERSION_PRE",
    "CARGO_PKG_NAME",
    "CARGO_CRATE_NAME",
    "CARGO_BIN_NAME",
    "CARGO_PRIMARY_PACKAGE",
];

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// The packages and their libraries.
const PACKAGES: [(&str, &str); 2] = [("heir", "heir"), ("own", "engine")];

/// Two packages, one that takes its files from the workspace and one with its own files and
/// target names. Their library, program, the unit tests of both, integration test, doctest
/// and build script append their module path and every variable to the file `$SEEN`, as
/// compiled in and as found when they run.
fn workspace(root: &Path) {
    write(
        &root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"heir\", \"own\"]\nresolver = \"2\"\n\n[workspace.package]\n\
         license-file = \"L.txt\"\nreadme = \"WS.md\"\ndescription = \"shared words\"\n\
         authors = [\"A <a@b>\", \"B\"]\nrust-version = \"1.70\"\n",
    );
    for file in ["L.txt", "WS.md", "own/README.md", "own/docs/LIC"] {
        write(&root.join(file), "");
    }
    write(
        &root.join("heir/Cargo.toml"),
        "[package]\nname = \"heir\"\nversion = \"1.2.3-rc.1\"\nedition = \"2021\"\n\
         license-file.workspace = true\nreadme.workspace = true\ndescription.workspace = true\n\
         authors.workspace = true\nrust-version.workspace = true\n",
    );
    write(
        &root.join("own/Cargo.toml"),
        "[package]\nname = \"own\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense-file = \"docs/LIC\"\n\n\
         [lib]\nname = \"engine\"\n\n[[bin]]\nname = \"own-tool\"\npath = \"src/main.rs\"\n",
    );
    let compiled: String = VARIABLES
        .iter()
        .map(|v| format!("(\"{v}\", option_env!(\"{v}\")),"))
        .collect();
    let compiled = format!("&[{compiled}]");
    for (package, library) in PACKAGES {
        let dir = root.join(package);
        let see = |place: &str| {
            format!("{library}::see(\"{package} {place}\", module_path!(), {compiled});")
        };
        let own = |place: &str| see(place).replace(&format!("{library}::see"), "see");
        let reader = r#"pub fn see(place: &str, module: &str, compiled: &[(&str, Option<&str>)]) {
    use std::io::Write;
    let mut lines = format!("{place} is in {module}\n");
    for (name, value) in compiled {
        let found = std::env::var(name).ok();
        lines += &format!("{place} {name} compiled {value:?} found {found:?}\n");
    }
    let seen = std::env::var("SEEN").unwrap();
    let mut file = std::fs::OpenOptions::new().append(true).create(true).open(seen).unwrap();
    file.write_all(lines.as_bytes()).unwrap();
}
"#;
        write(
            &dir.join("src/lib.rs"),
            &format!(
                "/// ```\n/// {}\n/// ```\n{reader}#[test]\nfn unit() {{ {} }}\n",
                see("doctest"),
                own("unit test"),
            ),
        );
        write(
            &dir.join("src/main.rs"),
            &format!(
                "fn main() {{ {} }}\n#[test]\nfn unit() {{ {} }}\n",
                see("program"),
                see("program's test"),
            ),
        );
        write(
            &dir.join("tests/it.rs"),
            &format!("#[test]\nfn it() {{ {} }}\n", see("integration test")),
        );
        write(
            &dir.join("build.rs"),
            &format!("{reader}fn main() {{ {} }}\n", own("build script")),
        );
    }
}

/// The directory without the `\\?\` that `canonicalize` puts before it on Windows.
fn resolved(dir: &Path) -> PathBuf {
    let dir = fs::canonicalize(dir).unwrap();
    PathBuf::from(dir.to_string_lossy().trim_start_matches(r"\\?\"))
}

/// What the packages saw under `tool`, with the workspace's own path taken out.
fn seen(tool: &str, base: &Path) -> BTreeSet<String> {
    let root = base.join("ws");
    workspace(&root);
    let file = base.join("seen.txt");
    for (package, _) in PACKAGES {
        for args in [&["test", "-p"][..], &["run", "-p"]] {
            let mut command = Command::new(tool);
            // Of the suite's own run, which may be a Mitts or Cargo of any version.
            for name in VARIABLES {
                command.env_remove(name);
            }
            let output = command
                .args(args)
                .arg(package)
                .current_dir(&root)
                .env("SEEN", &file)
                .env("CARGO_HOME", base.join("cargo-home"))
                .env("MITTS_CACHE_DIR", base.join("cache"))
                .env_remove("RUSTC_WRAPPER")
                .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
                .env_remove("CARGO_TARGET_DIR")
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{tool} {args:?} {package}\n{text}");
        }
    }
    // Escaped as in the values, which are written with `{:?}`.
    let root = format!("{:?}", root.to_string_lossy());
    fs::read_to_string(file)
        .unwrap()
        .replace(root.trim_matches('"'), "WS")
        .lines()
        // Cargo compiles a script once whichever package was asked for, and what the script
        // sees here depends on which build came first. Mitts leaves the variable out.
        .filter(|line| !line.contains("build script CARGO_PRIMARY_PACKAGE"))
        .map(str::to_string)
        .collect()
}

#[test]
fn packages_see_what_cargo_shows_them() {
    let cargo = std::env::var("REFERENCE_CARGO")
        .ok()
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| "cargo".to_string());
    if !Command::new(&cargo)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        assert!(
            std::env::var_os("CI").is_none(),
            "CI must provide cargo as the reference"
        );
        eprintln!("skipped: cargo is not on PATH");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = resolved(temp.path());
    let expected = seen(&cargo, &base.join("c"));
    let actual = seen(env!("CARGO_BIN_EXE_mitts"), &base.join("m"));
    // Six places in two packages, without the one line left out for each build script.
    let lines = 6 * 2 * (VARIABLES.len() + 1) - 2;
    assert_eq!(expected.len(), lines, "{expected:#?}");
    let missing: Vec<_> = expected.difference(&actual).collect();
    let extra: Vec<_> = actual.difference(&expected).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "cargo: {missing:#?}\nmitts: {extra:#?}"
    );
}

/// A program that holds the path of its manifest is not taken over from another checkout.
#[test]
fn the_manifest_path_is_this_checkouts() {
    let temp = tempfile::tempdir().unwrap();
    let base = resolved(temp.path());
    for checkout in ["one", "two"] {
        let root = base.join(checkout);
        write(
            &root.join("Cargo.toml"),
            "[package]\nname = \"where-am-i\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
        );
        write(
            &root.join("src/lib.rs"),
            "pub const HERE: &str = env!(\"CARGO_MANIFEST_PATH\");\n",
        );
        write(
            &root.join("src/main.rs"),
            "fn main() { println!(\"{}\", where_am_i::HERE) }\n",
        );
        let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args(["run", "-q"])
            .current_dir(&root)
            .env("MITTS_CACHE_DIR", base.join("cache"))
            .env("MITTS_SHARE_WORKSPACE_CRATES", "1")
            .env_remove("RUSTC_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            root.join("Cargo.toml").to_string_lossy(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
