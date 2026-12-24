/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::library::Linker;
use super::listings::Listings;
use super::request::Request;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const LINUX: &str = "x86_64-unknown-linux-gnu";
const MACOS: &str = "aarch64-apple-darwin";
const WINDOWS: &str = "x86_64-pc-windows-msvc";

struct Libraries(tempfile::TempDir);

impl Libraries {
    fn new(files: &[&str]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        for file in files {
            let path = temp.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, file).unwrap();
        }
        Self(temp)
    }

    /// What flags name, `<DIR>` being the directory.
    fn named(&self, triple: &str, flags: &[&str]) -> Vec<String> {
        let dir = self.0.path();
        let root = format!("{}/", dir.display());
        let flags: Vec<String> = flags.iter().map(|f| f.replace("<DIR>", &root)).collect();
        let mut request = Request::default();
        request.flags(flags.iter().map(String::as_str), &[dir]);
        let out = dir.join("out");
        let is_known = |path: &Path| path.starts_with(&out);
        let search = request.search(
            &Linker::of(triple, flags.iter()),
            &[dir],
            &Listings::default(),
            is_known,
        );
        let files = search.found.into_values().flat_map(BTreeMap::into_values);
        let files = files.map(|path| {
            let path = path.strip_prefix(dir).unwrap().to_string_lossy();
            path.replace('\\', "/")
        });
        let mut files: Vec<String> = files.collect();
        files.sort();
        files.dedup();
        files
    }
}

#[test]
fn a_library_is_looked_for_in_every_directory() {
    let dir = Libraries::new(&[
        "a/libfoo.a",
        "b/libfoo.a",
        "b/foo.lib",
        "b/libbar.a",
        "b/odd.o",
    ]);
    for flags in [
        &["-L", "native=a", "-L<DIR>b", "-l", "static=foo"][..],
        &["-La", "-Lb", "-lstatic:-bundle,+whole-archive=foo"],
        &["-La", "-Lb", "-lstatic=other:foo"],
        &["-La", "-Lb", "-lfoo"],
        &["-C", "link-arg=-La", "-Clink-args=-Lb -lfoo"],
        &["-Clink-arg=-Wl,-L,a,-Lb,-l,foo"],
        &["-Clink-args=-L a -Xlinker -Lb -l -Xlinker foo"],
        &["-Clink-args=-Wl,--library-path=a -Wl,--library-path=b -Wl,--library=foo"],
        &["-Clink-args=/LIBPATH:a /libpath:b -lfoo"],
    ] {
        let all = ["a/libfoo.a", "b/foo.lib", "b/libfoo.a"];
        assert_eq!(dir.named(LINUX, flags), all, "{flags:?}");
    }
    assert_eq!(
        dir.named(LINUX, &["-Lb", "-lstatic:+verbatim=odd.o"]),
        ["b/odd.o"]
    );
    // The name of the file itself.
    for flags in [
        &["-La", "-Clink-arg=-Wl,-l:libfoo.a"][..],
        &["-L<DIR>", "-lstatic:+verbatim=a/libfoo.a"],
        &["-La", "-Clink-arg=libfoo.a"],
    ] {
        assert_eq!(dir.named(LINUX, flags), ["a/libfoo.a"], "{flags:?}");
    }
    for flags in [
        &["-Lb", "-lframework=foo"][..],
        &["-Lb", "-lstatic=none"],
        &["-Ldependency=b", "-lfoo"],
        &["-lfoo"],
        &["-Lb"],
    ] {
        assert!(dir.named(LINUX, flags).is_empty(), "{flags:?}");
    }
}

#[test]
fn a_shared_library_of_the_target_is_taken_first() {
    let dir = Libraries::new(&["a/libfoo.a", "a/libfoo.so", "b/libfoo.a", "b/libfoo.dylib"]);
    let flags = ["-La", "-Lb", "-lfoo"];
    let named = |triple: &str, flags: &[&str]| dir.named(triple, flags);
    assert_eq!(named(LINUX, &flags), ["a/libfoo.so", "b/libfoo.a"]);
    // `ld` takes either there.
    let shared = ["a/libfoo.so", "b/libfoo.dylib"];
    assert_eq!(named(MACOS, &flags), shared);
    assert_eq!(named(WINDOWS, &flags), ["a/libfoo.a", "b/libfoo.a"]);
    let all = ["a/libfoo.a", "a/libfoo.so", "b/libfoo.a"];
    assert_eq!(named("x86_64-unknown-linux-musl", &flags), all);
    for more in ["-Ctarget-feature=+crt-static", "-Clink-arg=-Wl,-Bstatic"] {
        assert_eq!(named(LINUX, &[&flags[..], &[more]].concat()), all, "{more}");
    }
    assert_eq!(named(LINUX, &["-La", "-lstatic=foo"]), ["a/libfoo.a"]);
}

#[test]
fn files_that_are_not_there_are_waited_for() {
    let dir = Libraries::new(&["b/libfoo.a"]);
    let mut request = Request::default();
    let bases = [dir.0.path()];
    request.flags(["-La", "-Lb", "-lfoo"].into_iter(), &bases);
    let linker = Linker::of(LINUX, std::iter::empty::<&str>());
    let waits = |request: &Request, file: &str| {
        let search = request.search(&linker, &bases, &Listings::default(), |_| false);
        let path = dir.0.path().join(file);
        search.absent.iter().any(|(absent, _)| *absent == path)
    };
    for file in ["a/libfoo.a", "a/libfoo.so", "b/libfoo.so"] {
        assert!(waits(&request, file), "{file}");
    }
    assert!(!waits(&request, "b/libfoo.a") && !waits(&request, "b"));
    // The first directory that has it is taken for an argument, too.
    request.argument("../libbar.a", &bases);
    assert!(waits(&request, "../libbar.a"));
}

#[test]
fn a_library_without_a_name_may_be_any_archive() {
    let dir = Libraries::new(&["a/libfoo.a", "a/notes.txt", "a/x/libno.a", "out/libmade.a"]);
    let mut request = Request::default();
    let bases = [dir.0.path()];
    request.flags(["-La", "-Lout"].into_iter(), &bases);
    request.has_unknown = true;
    let linker = Linker::of(LINUX, std::iter::empty::<&str>());
    let out = dir.0.path().join("out");
    let search = request.search(&linker, &bases, &Listings::default(), |path| {
        path.starts_with(&out)
    });
    let names: Vec<&String> = search.found["lib"].keys().collect();
    assert_eq!(names, ["0/libfoo.a"]);
    // When another comes, it may be that one.
    let listed = search.listed.into_iter().map(|(_, archives)| archives);
    let listed: Vec<Vec<String>> = listed.collect();
    assert_eq!(listed, [["libfoo.a"], ["libmade.a"]]);
}

#[test]
fn the_files_in_link_arguments_count() {
    let dir = Libraries::new(&[
        "app.manifest",
        "my libs/libfoo.a",
        "lib/link.x",
        "out/version.o",
    ]);
    for (flags, file) in [
        (
            &["-Clink-arg=<DIR>my libs/libfoo.a"][..],
            "my libs/libfoo.a",
        ),
        (&["-Clink-arg=my libs/libfoo.a"], "my libs/libfoo.a"),
        (
            &["-Clink-arg=lib/../my libs/libfoo.a"],
            "lib/../my libs/libfoo.a",
        ),
        (
            &["-C", "link-arg=-Wl,-force_load,<DIR>my libs/libfoo.a"],
            "my libs/libfoo.a",
        ),
        (
            &["-Clink-arg=-Wl,--version-script=<DIR>lib/link.x"],
            "lib/link.x",
        ),
        (&["-Clink-args=-v -T<DIR>lib/link.x"], "lib/link.x"),
        (&["-Clink-arg=-Tlink.x", "-Llib"], "lib/link.x"),
        (
            &["-Clink-arg=/MANIFESTINPUT:<DIR>app.manifest"],
            "app.manifest",
        ),
    ] {
        assert_eq!(dir.named(LINUX, flags), [file], "{flags:?}");
    }
    for argument in [
        "<DIR>out/version.o",
        "<DIR>none.a",
        "-Wl,--gc-sections",
        "-T",
    ] {
        let flag = format!("-Clink-arg={argument}");
        assert!(dir.named(LINUX, &[&flag]).is_empty(), "{argument}");
    }
}
