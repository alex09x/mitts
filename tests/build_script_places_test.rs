/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The output of a build script is used on another machine: what it named may not be there, its
//! package may be in another directory, and the variables may be others.

#[path = "support/native_project.rs"]
mod native_project;

use native_project::*;
use std::fs;

const CONFIG: &str = "[source.crates-io]\nreplace-with = \"vendored\"\n\
                      [source.vendored]\ndirectory = \"<DIR>/vendor\"\n";

/// `app` with the vendored `foo-sys`, whose script is `script` and writes a line to `runs`.
fn project(script: &str, app: &[(&str, &str)]) -> Project {
    let script = format!(
        "use std::io::Write;\n\
         fn main() {{\n\
             let runs = std::fs::OpenOptions::new().create(true).append(true).open(\"<DIR>/runs\");\n\
             writeln!(runs.unwrap(), \"run\").unwrap();\n\
             let dir = std::env::var(\"CARGO_MANIFEST_DIR\").unwrap().replace('\\\\', \"/\");\n\
             let _ = &dir;\n\
             {script}\n\
         }}\n"
    );
    let manifests = [
        manifest("app", "[dependencies]\nfoo-sys = \"0.1\"\n"),
        manifest("foo-sys", "links = \"foo\"\n"),
    ];
    let mut files = vec![
        ("ws/Cargo.toml", manifests[0].as_str()),
        ("ws/.cargo/config.toml", CONFIG),
        ("vendor/foo-sys/Cargo.toml", &manifests[1]),
        ("vendor/foo-sys/build.rs", &script),
        ("vendor/foo-sys/include/foo.h", "one"),
    ];
    files.extend(app);
    let project = Project::new(&files);
    let sources = ["Cargo.toml", "src/lib.rs", "build.rs", "include/foo.h"];
    vendored(&project.dir.join("vendor/foo-sys"), &sources);
    project
}

fn runs(project: &Project) -> usize {
    let runs = fs::read_to_string(project.dir.join("runs"));
    runs.unwrap_or_default().lines().count()
}

/// `ort-sys` downloads a library to a directory in the user's cache.
#[test]
fn a_script_runs_again_when_what_it_made_elsewhere_is_gone() {
    let script = format!(
        "std::fs::create_dir_all(\"<DIR>/home\").unwrap();\n\
         std::fs::copy(\"<DIR>/net/libfoo.a\", \"<DIR>/home/libfoo.a\").unwrap();\n\
         println!(\"cargo:rustc-link-search=native=<DIR>/home\\n{STATIC}\");\n\
         println!(\"cargo:rustc-link-search=native=<DIR>/never\");\n\
         println!(\"cargo:rerun-if-changed=build.rs\");"
    );
    let main = "fn main() { println!(\"{}\", foo_sys::get()) }\n";
    let app = [
        ("ws/src/main.rs", main),
        ("vendor/foo-sys/src/lib.rs", FOO_SYS),
    ];
    let project = project(&script, &app);
    if !static_library(&project.dir.join("net"), "foo", 1) {
        eprintln!("no C compiler; skipping");
        return;
    }
    assert_eq!(project.run().1, "1");
    let home = project.dir.join("home");
    // The directory is gone, or only the library in it.
    for (at, gone) in [(1, home.clone()), (2, home.join("libfoo.a"))] {
        // A new target directory, as in CI: with everything there the script does not run.
        project.mitts(&["clean"]);
        assert_eq!((project.run().1.as_str(), runs(&project)), ("1", at));
        project.mitts(&["clean"]);
        match gone.is_dir() {
            true => fs::remove_dir_all(gone).unwrap(),
            false => fs::remove_file(gone).unwrap(),
        }
        assert_eq!((project.run().1.as_str(), runs(&project)), ("1", at + 1));
    }
}

/// The sources are in Cargo's registry on one machine and in Mitts' store on another.
#[test]
fn a_script_does_not_run_again_for_a_package_that_has_moved() {
    let script = "println!(\"cargo:include={dir}/include\");\n\
                  println!(\"cargo:rerun-if-changed={dir}/include/foo.h\");";
    // The package that depends on it opens the file.
    let build = "fn main() {\n\
                     let include = std::env::var(\"DEP_FOO_INCLUDE\").unwrap();\n\
                     let text = std::fs::read_to_string(format!(\"{include}/foo.h\")).unwrap();\n\
                     println!(\"cargo:rustc-env=FOO={text}\");\n\
                 }\n";
    let app = [
        ("ws/src/main.rs", "fn main() { println!(env!(\"FOO\")) }\n"),
        ("ws/build.rs", build),
        ("vendor/foo-sys/src/lib.rs", ""),
    ];
    let project = project(script, &app);
    assert_eq!((project.run().1.as_str(), runs(&project)), ("one", 1));

    let vendor = |name: &str| project.dir.join(name);
    fs::rename(vendor("vendor"), vendor("elsewhere")).unwrap();
    project.write(
        "ws/.cargo/config.toml",
        &CONFIG.replace("vendor\"", "elsewhere\""),
    );
    project.mitts(&["clean"]);
    assert_eq!((project.run().1.as_str(), runs(&project)), ("one", 1));
}

/// What CI, a user's shell and `mitts nextest run` set.
#[test]
fn variables_that_change_nothing_do_not_empty_the_cache() {
    let app = [
        ("ws/src/main.rs", "fn main() {}\n"),
        ("vendor/foo-sys/src/lib.rs", ""),
    ];
    let project = project("", &app);
    let build = |variables: &[(&str, &str)]| {
        project.mitts(&["clean"]);
        let text = project.mitts_with(&["build", "-v"], variables);
        (compiled(&text), runs(&project))
    };
    assert_eq!(build(&[]), (2, 1));
    for variable in [
        ("RUST_BACKTRACE", "1"),
        ("CARGO_INCREMENTAL", "0"),
        ("CARGO_NET_RETRY", "5"),
        ("CARGO_TERM_VERBOSE", "false"),
        ("CARGO_REGISTRIES_OTHER_TOKEN", "secret"),
        ("CARGO_BUILD_JOBS", "2"),
        ("CARGO", "/nowhere/cargo"),
        ("CARGO_PKG_NAME", "xtask"),
    ] {
        assert_eq!(build(&[variable]), (1, 1), "{variable:?}");
    }
    // The compiler gets this one.
    let flags = [("CARGO_ENCODED_RUSTFLAGS", "--cfg\u{1f}other")];
    assert_eq!(build(&flags).0, 2);
}
