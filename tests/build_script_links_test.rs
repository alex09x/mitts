/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Symbolic links that a build script makes in `OUT_DIR` (#416).

#![cfg(unix)]

use std::fs;
use std::process::Command;

const SCRIPT: &str = r#"use std::os::unix::fs::symlink;
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    std::fs::create_dir_all(out.join("real")).unwrap();
    std::fs::write(out.join("real/gen.rs"), "pub const N: u8 = 7;").unwrap();
    // Named like the files Mitts makes for a moment when it leads a link elsewhere.
    std::fs::write(out.join(".mitts-0"), "pub const N: u8 = 7;").unwrap();
    for (target, link) in [
        ("real/gen.rs".into(), "file.rs"),
        ("real".into(), "dir"),
        (out.join("real/gen.rs"), "absolute.rs"),
        (out.join(".mitts-0"), ".mitts-1"),
        ("/nowhere".into(), "dangling"),
    ] {
        let link = out.join(link);
        let _ = std::fs::remove_file(&link);
        symlink(target, link).unwrap();
    }
}
"#;

/// The links were left out when Mitts moved the script's output to its store.
#[test]
fn links_in_out_dir_lead_where_the_script_led_them() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linked");
    fs::create_dir_all(dir.join("src")).unwrap();
    let write = |name: &str, text: &str| fs::write(dir.join(name), text).unwrap();
    let manifest = "[package]\nname = \"linked\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    write("Cargo.toml", manifest);
    write("build.rs", SCRIPT);
    let include = |name: &str, path: &str| {
        format!("pub mod {name} {{ include!(concat!(env!(\"OUT_DIR\"), \"/{path}\")); }}\n")
    };
    let library = [
        ("a", "file.rs"),
        ("b", "dir/gen.rs"),
        ("c", "absolute.rs"),
        ("d", ".mitts-0"),
        ("e", ".mitts-1"),
    ];
    let library = library.map(|(name, path)| include(name, path)).concat();
    write("src/lib.rs", &library);
    let run = || {
        let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
            .args(["run", "-q"])
            .current_dir(&dir)
            .env("MITTS_CACHE_DIR", temp.path().join("cache"))
            .env_remove("CARGO_TARGET_DIR")
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{errors}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    // The second time the script does not run: what it made comes from the store, for a crate
    // that is compiled again.
    for text in ["sum", "again"] {
        let sum = ["a", "b", "c", "d", "e"].map(|name| format!("linked::{name}::N"));
        let sum = sum.join(" + ");
        write(
            "src/main.rs",
            &format!("fn main() {{ println!(\"{text} {{}}\", {sum}); }}\n"),
        );
        write("src/lib.rs", &format!("{library}// {text}\n"));
        assert_eq!(run(), format!("{text} 35\n"));
    }
}

/// The script does not say that it depends on what its links lead to, but rustc reads it.
#[test]
fn a_file_outside_that_a_link_leads_to_is_an_input() {
    let (file, dir) = ("<OUTSIDE>/gen.rs", "<OUTSIDE>");
    for (included, links) in [
        ("gen.rs", &[(file, "gen.rs")][..]),
        ("dir/gen.rs", &[(dir, "dir")]),
        ("chain", &[(file, "chain")]),
        ("through", &[(dir, "dir"), ("dir/gen.rs", "through")]),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (dir, outside) = (temp.path().join("linked"), temp.path().join("outside"));
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir(&outside).unwrap();
        let write = |name: &str, text: &str| fs::write(dir.join(name), text).unwrap();
        let manifest = "[package]\nname = \"linked\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
        let links = format!("{links:?}").replace("<OUTSIDE>", outside.to_str().unwrap());
        // The link leads to one that somebody leads elsewhere, while the old file stays.
        let is_chain = included == "chain";
        write("Cargo.toml", manifest);
        write(
            "build.rs",
            &format!(
                "fn main() {{ println!(\"cargo:rerun-if-changed=build.rs\");\n\
                 let out = std::env::var(\"OUT_DIR\").unwrap();\n\
                 for (target, link) in {links} {{ let link = format!(\"{{out}}/{{link}}\");\n\
                 let _ = std::fs::remove_file(&link);\n\
                 std::os::unix::fs::symlink(target, link).unwrap(); }} }}\n"
            ),
        );
        write(
            "src/main.rs",
            &format!(
                "include!(concat!(env!(\"OUT_DIR\"), \"/{included}\"));\n\
                 fn main() {{ println!(\"{{N}}\"); }}\n"
            ),
        );
        for value in ["1", "2", "1"] {
            let text = format!("pub const N: u8 = {value};\n");
            if is_chain {
                fs::write(outside.join(value), text).unwrap();
                let _ = fs::remove_file(outside.join("gen.rs"));
                std::os::unix::fs::symlink(value, outside.join("gen.rs")).unwrap();
            } else {
                fs::write(outside.join("gen.rs"), text).unwrap();
            }
            let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
                .args(["run", "-q"])
                .current_dir(&dir)
                .env("MITTS_CACHE_DIR", temp.path().join("cache"))
                .env("MITTS_FAST_LOCK", "1")
                .env_remove("CARGO_TARGET_DIR")
                .output()
                .unwrap();
            let errors = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{errors}");
            assert_eq!(
                String::from_utf8_lossy(&output.stdout).trim(),
                value,
                "{included}"
            );
        }
    }
}
