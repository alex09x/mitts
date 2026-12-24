/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which file `-l foo` means depends on every place that names a library or a directory, and on
//! what is there.

#[path = "support/native_project.rs"]
mod native_project;

use native_project::*;
use std::fs;
use std::process::Command;

/// A name for messages, what the script of `foo-sys` prints, and files.
type Case<'a> = (&'a str, &'a [&'a str], &'a [(&'a str, &'a str)]);

/// One place names the library and another the directory, or the library lies elsewhere than it
/// seems. `<DIR>/sys/libfoo.a` changes in all of these.
#[test]
fn a_library_is_found_wherever_it_is_asked_for() {
    let attribute = format!("#[link(name = \"foo\", kind = \"static\")]\n{FOO_SYS}");
    let flags = "[build]\nrustflags = [\"-L\", \"native=<DIR>/sys\"]\n";
    let link = "fn main() { let link = std::env::var(\"OUT_DIR\").unwrap() + \"/libfoo.a\";\n\
                let _ = std::fs::remove_file(&link);\n\
                #[cfg(unix)] std::os::unix::fs::symlink(\"<DIR>/sys/libfoo.a\", link).unwrap();\n\
                println!(\"cargo:rustc-link-search={}\", std::env::var(\"OUT_DIR\").unwrap());\n\
                println!(\"cargo:rustc-link-lib=static=foo\"); }\n";
    let uses_foo = "extern \"C\" { fn foo() -> i32; }\n\
                    fn main() { println!(\"{}\", unsafe { foo() } + 0 * mid::none()) }\n";
    let no_foo = "pub fn get() -> i32 { 0 }\n";
    let argument = "fn main() { println!(\"cargo:rustc-link-arg=../sys/libfoo.a\"); }\n";
    let in_flags = "[build]\nrustflags = [\"-Clink-arg=<DIR>/my sys/../sys/libfoo.a\"]\n";
    let none = "pub fn get() -> i32 { foo_sys::get() }\npub fn none() -> i32 { 0 }\n";
    let elsewhere = manifest(
        "foo-sys",
        "links = \"foo\"\n[lib]\npath = \"../shared/foo.rs\"\n",
    );
    let included = "#[path = \"../../shared/mod.rs\"] mod foo;
pub use foo::get;
";
    let exact = "fn main() {
\
                 println!(\"cargo:rustc-link-search=native=<DIR>/sys\");
\
                 println!(\"cargo:rustc-link-arg=-Wl,-lfoo\"); }
";
    let cases: [Case; 10] = [
        (
            "flags and attribute",
            &[],
            &[
                ("ws/.cargo/config.toml", flags),
                ("ws/foo-sys/src/lib.rs", &attribute),
            ],
        ),
        (
            "attribute outside of the package",
            &[],
            &[
                ("ws/.cargo/config.toml", flags),
                ("ws/foo-sys/Cargo.toml", &elsewhere),
                ("ws/shared/foo.rs", &attribute),
            ],
        ),
        (
            "attribute in an included file",
            &[],
            &[
                ("ws/.cargo/config.toml", flags),
                ("ws/foo-sys/src/lib.rs", included),
                ("ws/shared/mod.rs", "include!(\"ffi.inc\");\n"),
                ("ws/shared/ffi.inc", &attribute),
            ],
        ),
        (
            "name in a link argument",
            &[],
            &[
                ("ws/foo-sys/src/lib.rs", no_foo),
                ("ws/mid/src/lib.rs", none),
                ("ws/src/main.rs", uses_foo),
                ("ws/build.rs", exact),
            ],
        ),
        (
            "flags and script",
            &[STATIC],
            &[("ws/.cargo/config.toml", flags)],
        ),
        (
            "another library and attribute",
            &[SEARCH, "cargo:rustc-link-lib=m"],
            &[("ws/foo-sys/src/lib.rs", &attribute)],
        ),
        ("link in OUT_DIR", &[], &[("ws/foo-sys/build.rs", link)]),
        (
            "library of another system",
            &[SEARCH, "cargo:rustc-link-lib=foo"],
            &[(
                if cfg!(target_os = "macos") {
                    "sys/foo.lib"
                } else {
                    "sys/libfoo.dylib"
                },
                "",
            )],
        ),
        (
            "relative argument",
            &[],
            &[
                ("ws/foo-sys/src/lib.rs", no_foo),
                ("ws/mid/src/lib.rs", none),
                ("ws/src/main.rs", uses_foo),
                ("ws/build.rs", argument),
            ],
        ),
        (
            "argument with a space",
            &[],
            &[
                ("ws/foo-sys/src/lib.rs", no_foo),
                ("ws/mid/src/lib.rs", none),
                ("ws/src/main.rs", uses_foo),
                ("ws/.cargo/config.toml", in_flags),
                ("my sys/notes.txt", ""),
            ],
        ),
    ];
    for (name, lines, files) in cases {
        let project = workspace(lines);
        for (file, text) in files {
            project.write(file, text);
        }
        for value in [1, 2, 1] {
            if !static_library(&project.dir.join("sys"), "foo", value) {
                eprintln!("no C compiler; skipping");
                return;
            }
            assert_eq!(project.run().1, value.to_string(), "{name}");
        }
        assert_eq!(project.run().0, 0, "{name}: nothing has changed");
    }
}

/// The linker takes another file when one appears, though the old one has not changed.
#[test]
fn a_library_that_appears_is_seen() {
    let first = "cargo:rustc-link-search=native=<DIR>/first";
    let project = workspace(&[first, SEARCH, STATIC]);
    if !static_library(&project.dir.join("sys"), "foo", 1) {
        eprintln!("no C compiler; skipping");
        return;
    }
    fs::create_dir(project.dir.join("first")).unwrap();
    assert_eq!(project.run().1, "1");
    static_library(&project.dir.join("first"), "foo", 2);
    assert_eq!(project.run().1, "2");

    // A shared library beside a static one is preferred to it.
    let project = workspace(&[SEARCH, "cargo:rustc-link-lib=foo"]);
    let sys = project.dir.join("sys");
    static_library(&sys, "foo", 1);
    assert_eq!(project.run().1, "1");
    let (end, name) = match cfg!(target_os = "macos") {
        true => ("dylib", "-install_name"),
        false => ("so", "-soname"),
    };
    let (source, library) = (project.dir.join("foo.c"), sys.join(format!("libfoo.{end}")));
    fs::write(&source, "int foo(void) { return 2; }\n").unwrap();
    let name = format!("-Wl,{name},{}", library.display());
    let mut cc = Command::new("cc");
    let made = cc
        .args(["-shared", "-fPIC", &name, "-o"])
        .arg(&library)
        .arg(&source);
    assert!(made.status().unwrap().success());
    assert_eq!(project.run().1, "2");
    assert!(sys.join("libfoo.a").is_file());
}

/// A shared library of the same name may ask for another file when the program starts.
#[test]
#[cfg(unix)]
fn a_program_is_linked_again_with_another_shared_library() {
    let project = workspace(&[SEARCH, "cargo:rustc-link-lib=foo"]);
    let sys = project.dir.join("sys");
    fs::create_dir(&sys).unwrap();
    let source = project.dir.join("foo.c");
    let (end, option) = match cfg!(target_os = "macos") {
        true => ("dylib", "-install_name"),
        false => ("so", "-soname"),
    };
    for value in [1, 2] {
        let library = sys.join(format!("libfoo-{value}.{end}"));
        fs::write(&source, format!("int foo(void) {{ return {value}; }}\n")).unwrap();
        let name = format!("-Wl,{option},{}", library.display());
        let mut cc = Command::new("cc");
        let cc = cc
            .args(["-shared", "-fPIC", &name, "-o"])
            .arg(&library)
            .arg(&source);
        if !cc.status().is_ok_and(|status| status.success()) {
            eprintln!("no C compiler; skipping");
            return;
        }
        let link = sys.join(format!("libfoo.{end}"));
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(&library, link).unwrap();
        // Only the program: nothing of the library is in the crates.
        let compiled = if value == 1 { 3 } else { 1 };
        assert_eq!(project.run(), (compiled, value.to_string()));
    }
}

/// `ar crT` makes an archive that only names its members; Meson does so. GNU's linker reads them.
#[test]
#[cfg(target_os = "linux")]
fn the_members_of_a_thin_archive_count() {
    let project = workspace(&[]);
    project.write("ws/foo-sys/src/lib.rs", "pub fn get() -> i32 { 0 }\n");
    project.write(
        "ws/src/main.rs",
        "extern \"C\" { fn foo() -> i32; }\n\
         fn main() { println!(\"{}\", unsafe { foo() } + mid::get()) }\n",
    );
    project.write(
        "ws/build.rs",
        "fn main() { println!(\"cargo:rustc-link-arg=<DIR>/sys/libfoo.a\"); }\n",
    );
    let sys = project.dir.join("sys");
    fs::create_dir(&sys).unwrap();
    for value in [1, 2] {
        let text = format!("int foo(void) {{ return {value}; }}\n");
        fs::write(sys.join("foo.c"), text).unwrap();
        let run = |tool: &str, args: &[&str]| {
            let status = Command::new(tool).args(args).current_dir(&sys).status();
            status.is_ok_and(|status| status.success())
        };
        if !run("cc", &["-c", "foo.c", "-o", "foo.o"]) {
            eprintln!("no C compiler; skipping");
            return;
        }
        assert!(value == 2 || run("ar", &["crsT", "libfoo.a", "foo.o"]));
        assert_eq!(project.run().1, value.to_string());
    }
}

/// Such a script stands for a library, and only it says where the real one is. GNU's linker.
#[test]
#[cfg(target_os = "linux")]
fn a_linker_script_leads_to_a_library() {
    let in_out_dir =
        "fn main() { let script = std::env::var(\"OUT_DIR\").unwrap() + \"/libfoo.so\";\n\
                      std::fs::write(&script, \"INPUT(<DIR>/sys/libfoo.a)\").unwrap();\n\
                      println!(\"cargo:rerun-if-changed=build.rs\");\n\
                      println!(\"cargo:rustc-link-arg={script}\"); }\n";
    let outside = "fn main() { println!(\"cargo:rustc-link-search=native=<DIR>/sys\");\n\
                   println!(\"cargo:rustc-link-arg=<DIR>/scripts/foo.ld\"); }\n";
    for (build, script, dir) in [
        (in_out_dir, "", "sys"),
        (outside, "INPUT(-lfoo)", "sys"),
        (outside, "GROUP ( \"<DIR>/my libs/libfoo.a\" )", "my libs"),
    ] {
        let project = workspace(&[]);
        project.write("ws/foo-sys/src/lib.rs", "pub fn get() -> i32 { 0 }\n");
        project.write(
            "ws/src/main.rs",
            "extern \"C\" { fn foo() -> i32; }\n\
             fn main() { println!(\"{}\", unsafe { foo() } + mid::get()) }\n",
        );
        project.write("ws/build.rs", build);
        project.write("scripts/foo.ld", script);
        for value in [1, 2, 1] {
            if !static_library(&project.dir.join(dir), "foo", value) {
                eprintln!("no C compiler; skipping");
                return;
            }
            assert_eq!(project.run().1, value.to_string(), "{script:?}");
        }
        assert_eq!(project.run().0, 0, "{script:?}: nothing has changed");
    }
}

/// The time and the size of the new library are those of the old one.
#[test]
fn the_contents_of_a_library_count() {
    let project = workspace(&[SEARCH, STATIC, "cargo:rerun-if-changed=build.rs"]);
    let sys = project.dir.join("sys");
    let time = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    for value in [1, 2] {
        if !static_library(&sys, "foo", value) {
            eprintln!("no C compiler; skipping");
            return;
        }
        let library = fs::File::options()
            .write(true)
            .open(sys.join("libfoo.a"))
            .unwrap();
        library
            .set_times(fs::FileTimes::new().set_modified(time))
            .unwrap();
        assert_eq!(project.run().1, value.to_string());
    }
}

/// A build that got another library than the one its key stands for stores nothing: neither when
/// the library is replaced nor when another comes that is found first.
#[test]
fn a_library_that_comes_during_the_build_does_not_get_into_the_cache() {
    for place in ["sys", "first"] {
        let first = "cargo:rustc-link-search=native=<DIR>/first";
        let project = workspace(&[first, SEARCH, STATIC, "cargo:rerun-if-changed=build.rs"]);
        let library = |dir: &str, value| static_library(&project.dir.join(dir), "foo", value);
        if !library("sys", 1) || !library("next", 2) {
            eprintln!("no C compiler; skipping");
            return;
        }
        fs::create_dir(project.dir.join("first")).unwrap();
        let old = fs::read(project.dir.join("sys/libfoo.a")).unwrap();
        // The macro runs while `foo-sys` is compiled, before rustc takes the library.
        let swap = "use proc_macro::TokenStream;\n\
                    #[proc_macro]\n\
                    pub fn swap(_: TokenStream) -> TokenStream {\n\
                    let _ = std::fs::rename(\"<DIR>/next/libfoo.a\", \"<DIR>/PLACE/libfoo.a\");\n\
                    TokenStream::new() }\n";
        let foo_sys = manifest(
            "foo-sys",
            "links = \"foo\"\n[dependencies]\nswap = { path = \"../swap\" }\n",
        );
        let of_macro = manifest("swap", "[lib]\nproc-macro = true\n");
        project.write("ws/swap/Cargo.toml", &of_macro);
        project.write("ws/swap/src/lib.rs", &swap.replace("PLACE", place));
        project.write("ws/foo-sys/Cargo.toml", &foo_sys);
        let source = format!("swap::swap!();\n{FOO_SYS}");
        project.write("ws/foo-sys/src/lib.rs", &source);
        assert_eq!(project.run().1, "2", "{place}");
        if place == "first" {
            fs::remove_file(project.dir.join("first/libfoo.a")).unwrap();
        } else {
            fs::write(project.dir.join("sys/libfoo.a"), old).unwrap();
        }
        assert_eq!(project.run().1, "1", "{place}");
    }
}
