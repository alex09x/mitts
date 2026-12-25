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

/// `package`, `other`, `staging/out` and `home/lib/libfoo.a` in a new directory.
fn dirs() -> (tempfile::TempDir, [PathBuf; 4]) {
    let temp = tempfile::tempdir().unwrap();
    let dirs = ["foo-0.1.1", "store/foo-0.1.1", "staging/out", "home/lib"];
    let dirs = dirs.map(|dir| temp.path().join(dir));
    for dir in &dirs {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(dirs[3].join("libfoo.a"), "").unwrap();
    (temp, dirs)
}

fn ran(lines: &[String], package: &Path, out_dir: &Path) -> BuildScriptDirectives {
    let mut directives = BuildScriptDirectives::parse_stdout(&lines.join("\n"));
    directives.out_dir = Some(out_dir.to_path_buf());
    let staging = out_dir.parent().unwrap();
    directives.places = Some(Places::after_run(&directives, package, staging));
    directives
}

#[test]
fn a_directory_can_only_be_changed_as_a_whole() {
    let moved = |text| replace_dir(text, "/a/foo-0.1.1", "/b/foo");
    for (text, after) in [
        ("/a/foo-0.1.1", "/b/foo"),
        ("/a/foo-0.1.1/lib", "/b/foo/lib"),
        ("-L/a/foo-0.1.1/lib", "-L/b/foo/lib"),
        ("native=/a/foo-0.1.1", "native=/b/foo"),
        ("/x:/a/foo-0.1.1:/a/foo-0.1.1/y", "/x:/b/foo:/b/foo/y"),
        ("/a/foo-0.1.10:/a/foo-0.1.1", "/a/foo-0.1.10:/b/foo"),
    ] {
        assert_eq!(moved(text).as_deref(), Some(after));
    }
    for text in ["/a/foo-0.1.10", "/a/foo-0.1.1-rc", "/z/a/foo-0.1.1", "a"] {
        assert_eq!(moved(text), None, "{text}");
    }
    assert_eq!(replace_dir("/a", "", "/b"), None);
}

#[test]
fn what_the_script_named_has_to_be_there() {
    let (_temp, [package, _, out, home]) = dirs();
    let library = home.join("libfoo.a");
    let never = home.join("never");
    let search = format!("cargo:rustc-link-search=native={}", home.display());
    let link = "cargo:rustc-link-lib=static=foo".to_string();
    // Each names the library in its own way.
    for lines in [
        vec![search, link],
        vec![format!("cargo:rustc-link-arg={}", library.display())],
        vec![format!("cargo:rustc-env=FOO={}", library.display())],
        vec![format!("cargo:root={}", library.display())],
    ] {
        let lines: Vec<String> = [lines, vec![format!("cargo:never={}", never.display())]].concat();
        let mut directives = ran(&lines, &package, &out);
        assert!(directives.settle_in(&package), "{lines:?}");
        let found = directives.places.clone().unwrap().found;
        assert!(found.contains(&library) && !found.contains(&never));
        fs::remove_file(&library).unwrap();
        assert!(!directives.settle_in(&package), "{lines:?}");
        fs::write(&library, "").unwrap();
    }
}

/// Some scripts look for the target directory above `OUT_DIR`. It is gone after the build.
#[test]
fn the_staging_directory_is_not_expected_to_stay() {
    let (temp, [package, _, out, _]) = dirs();
    let staging = temp.path().join("staging");
    let line = [format!("cargo:rustc-env=TARGET_DIR={}", staging.display())];
    let mut directives = ran(&line, &package, &out);
    fs::remove_dir_all(staging).unwrap();
    assert!(directives.settle_in(&package));
}

#[test]
fn a_record_goes_with_the_package() {
    let (_temp, [package, other, out, _]) = dirs();
    for dir in [&package, &other] {
        fs::create_dir_all(dir.join("include")).unwrap();
        fs::write(dir.join("a.h"), "one").unwrap();
    }
    let watched = package.join("a.h").display().to_string();
    let include = |dir: &Path| dir.join("include").display().to_string();
    let lines = [
        format!("cargo:include={}", include(&package)),
        format!("cargo:rustc-env=INCLUDE={}", include(&package)),
        format!("cargo:rustc-link-search={}", include(&package)),
        format!("cargo:rustc-link-arg=-L{}", include(&package)),
        format!("cargo:rerun-if-changed={watched}"),
    ];
    let mut directives = ran(&lines, &package, &out);
    let digest = crate::core::hash::Sha256::digest(b"one");
    let hashes = &mut directives.rerun_if_changed_hashes;
    hashes.insert(watched, digest);
    let key = directives.compute_compile_hash();

    // Cargo's registry is not there on the next machine.
    fs::remove_dir_all(&package).unwrap();
    assert!(directives.settle_in(&other));
    assert_eq!(directives.metadata["include"], include(&other));
    assert_eq!(directives.envs["INCLUDE"], include(&other));
    assert_eq!(directives.link_searches, [include(&other)]);
    assert_eq!(directives.link_args, [format!("-L{}", include(&other))]);
    assert!(directives.is_fresh(&other, &other));
    // The link argument and the variable are in the key as they are.
    assert_ne!(directives.compute_compile_hash(), key);
    fs::remove_dir_all(other.join("include")).unwrap();
    assert!(!directives.settle_in(&other));
}

#[test]
fn a_search_directory_in_the_package_is_the_same_everywhere() {
    let (_temp, [package, other, out, _]) = dirs();
    let hash = |dir: &Path| {
        let line = format!("cargo:rustc-link-search={}", dir.display());
        ran(&[line], dir, &out).compute_compile_hash()
    };
    assert_eq!(hash(&package), hash(&other));
}

/// `include!("<package>/src/x.rs")` in a generated file.
#[test]
fn a_generated_file_that_names_the_package_holds_the_record_there() {
    let (_temp, [package, other, out, _]) = dirs();
    let text = format!("include!({:?});", package.join("x.rs"));
    let holds = |file: &str| {
        let file = out.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, &text).unwrap();
        let mut directives = ran(&[], &package, &out);
        assert!(directives.settle_in(&package));
        fs::remove_file(file).unwrap();
        !directives.settle_in(&other)
    };
    assert!(holds("gen/x.rs") && holds("config.txt"));
    // Debug info, and what CMake writes for itself.
    assert!(!holds("x.o"));
    fs::create_dir(out.join("build")).unwrap();
    fs::write(out.join("build/CMakeCache.txt"), &text).unwrap();
    assert!(!holds("build/Makefile") && holds("build/config.h"));
}
