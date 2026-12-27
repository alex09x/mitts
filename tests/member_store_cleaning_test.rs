/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a build removes from the store of the project's own crates: everything of the versions it
//! has replaced, and nothing that is not Mitts' own.

#[path = "support/native_project.rs"]
mod native_project;

use native_project::*;
use std::fs;
use std::path::{Path, PathBuf};

const MONTH: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 3600);
const STORE: &str = "ws/target/debug/.mitts-store";
/// The directories of the store with files of one kind each, and how these end.
const KINDS: [(&str, &str); 9] = [
    ("cas/objects", ""),
    ("cas/metadata", ".toml"),
    ("cas/artifacts", ""),
    ("cas/artifacts-meta", ""),
    ("cas/build_scripts", ""),
    ("ac/manifests", ".json"),
    ("ac/ws_leak", ""),
    ("ac", ".json"),
    ("locks", ".lock"),
];

/// A program with a build script and a library.
fn project() -> Project {
    let app = "[dependencies]\nleaf = { path = \"leaf\" }\n[workspace]\nmembers = [\"leaf\"]\n";
    let project = Project::new(&[
        ("ws/Cargo.toml", &manifest("app", app)),
        ("ws/build.rs", "fn main() {}\n"),
        (
            "ws/src/main.rs",
            "fn main() { println!(\"{}\", leaf::A) }\n",
        ),
        ("ws/leaf/Cargo.toml", &manifest("leaf", "")),
    ]);
    edit(&project, 1, &["build"]);
    project
}

fn edit(project: &Project, n: usize, args: &[&str]) {
    project.write("ws/leaf/src/lib.rs", &format!("pub const A: u32 = {n};\n"));
    project.mitts(args);
}

/// The files in `dir`, if it is there, and the directories below.
fn files(dir: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(dir).into_iter().flatten();
    let entries = entries.map(|entry| entry.unwrap());
    let below = |entry: fs::DirEntry| match entry.file_type().unwrap().is_dir() {
        true => files(&entry.path()),
        false => vec![entry.path()],
    };
    entries.flat_map(below).collect()
}

/// A file that nobody has used for a month.
fn old(file: PathBuf) -> PathBuf {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "text").unwrap();
    let month_ago = std::time::SystemTime::now() - MONTH;
    let opened = fs::File::options().write(true).open(&file).unwrap();
    opened.set_modified(month_ago).unwrap();
    file
}

/// Each version of a crate has some small files of its own beside what it compiles to.
#[test]
fn an_edit_leaves_no_files_of_the_version_before() {
    let project = project();
    let count = |n: usize| {
        edit(&project, n, &["test", "--no-run"]);
        files(&project.dir.join(STORE)).len()
    };
    let first: Vec<usize> = (2..4).map(count).collect();
    let later: Vec<usize> = (4..7).map(count).collect();
    assert!(later.iter().all(|n| *n == first[1]), "{first:?} {later:?}");
}

#[test]
fn a_file_with_another_name_stays() {
    let project = project();
    let store = project.dir.join(STORE);
    let mut theirs = Vec::new();
    for (kind, _) in KINDS {
        theirs.push(old(store.join(kind).join("notes.txt")));
        // As a library in the store has two names.
        let second = old(store.join(kind).join("libnotes-of-mine.txt"));
        fs::hard_link(&second, store.join(kind).join("more-notes")).unwrap();
        theirs.push(second);
    }
    theirs.push(old(store.join("cas/build_scripts/mine/notes.txt")));
    theirs.push(old(store.join("cas/artifacts/libnotes-deadbeef.txt")));
    let key = "ab".repeat(32);
    let ours = [
        old(store.join("cas/objects").join(&key)),
        old(store.join("cas/metadata").join(format!("{key}.toml"))),
        old(store.join("cas/artifacts/libleaf-0123456789abcdef.rlib")),
        old(store
            .join("cas/build_scripts")
            .join(&key)
            .join("run/.last_used")),
        old(store.join("ac/manifests").join(format!("{key}.json"))),
        old(store.join("ac/ws_leak").join(&key)),
        old(store.join("locks").join(format!("{key}.lock"))),
    ];
    fs::remove_file(store.join(".swept")).unwrap();
    edit(&project, 2, &["build"]);
    let left: Vec<_> = ours.iter().filter(|file| file.exists()).collect();
    assert!(left.is_empty(), "{left:?}");
    let gone: Vec<_> = theirs.iter().filter(|file| !file.exists()).collect();
    assert!(gone.is_empty(), "{gone:?}");
}

/// The small files are as old as the last compile of their crate, which is of use all the same.
#[test]
fn what_a_stored_result_needs_stays_however_old_it_is() {
    for has_records in [true, false] {
        let project = project();
        project.mitts(&["test", "--no-run"]);
        let store = project.dir.join(STORE);
        for file in files(&store) {
            let month_ago = std::time::SystemTime::now() - MONTH;
            // Some are read-only.
            let _ = fs::File::options()
                .append(true)
                .open(&file)
                .map(|file| file.set_modified(month_ago).unwrap());
        }
        let small = |kind: &str| files(&store.join(kind)).len();
        let count = || ["ac/manifests", "ac/ws_leak"].map(small);
        let before = count();
        if !has_records {
            // As a version before 0.6.12 has left it.
            fs::remove_file(store.join("records")).unwrap();
        }
        for n in 1..3 {
            fs::remove_file(store.join(".swept")).unwrap();
            let main = format!("fn main() {{ println!(\"{{}} {n}\", leaf::A) }}\n");
            project.write("ws/src/main.rs", &main);
            let without_lock = [("MITTS_FAST_LOCK", "0")];
            let text = project.mitts_with(&["build", "-v"], &without_lock);
            assert_eq!(compiled(&text), 1, "records: {has_records}\n{text}");
            assert!(store.join(".swept").is_file());
        }
        // The last tests had another version of the program.
        let after = count();
        let is_there = before
            .iter()
            .zip(&after)
            .all(|(before, after)| before <= after);
        assert!(is_there, "records: {has_records}, {before:?} {after:?}");
        project.write("ws/src/main.rs", "fn main() {}\n");
        let text = project.mitts(&["test", "--no-run", "-v"]);
        let is_kept = !text.contains("package=leaf");
        assert!(is_kept, "records: {has_records}, {text}");
    }
}

/// Whatever a link leads to belongs to somebody else, also when it looks like a store.
#[cfg(unix)]
#[test]
fn nothing_behind_a_link_is_removed() {
    use std::os::unix::fs::symlink;
    let key = "ab".repeat(32);
    let mut gone = Vec::new();
    for (kind, end) in KINDS.into_iter().chain([("cas", ""), ("", "")]) {
        for is_shard in [false, true] {
            let project = project();
            let store = project.dir.join(STORE);
            // Without a separator at the end, where a link would be followed.
            let dir: PathBuf = store.join(kind).components().collect();
            fs::create_dir_all(&dir).unwrap();
            let elsewhere = project.dir.join("elsewhere");
            old(dir.join(format!("{key}{end}")));
            old(dir.join("libleaf-0123456789abcdef.rlib"));
            if kind == "cas/build_scripts" {
                old(dir.join("cd".repeat(32)).join("run/.last_used"));
            }

            if is_shard {
                // The directories by the first letters of a name.
                fs::create_dir(&elsewhere).unwrap();
                for entry in fs::read_dir(&dir).unwrap() {
                    let entry = entry.unwrap();
                    if entry.file_type().unwrap().is_dir() && entry.file_name().len() == 2 {
                        let to = elsewhere.join(entry.file_name());
                        fs::rename(entry.path(), &to).unwrap();
                        symlink(&to, entry.path()).unwrap();
                    }
                }
            } else {
                fs::rename(&dir, &elsewhere).unwrap();
                symlink(&elsewhere, &dir).unwrap();
            }
            let theirs = files(&elsewhere);
            if theirs.is_empty() {
                continue;
            }
            // The lists and marks of the store itself are written again with each build.
            let is_list = |file: &PathBuf| kind.is_empty() && file.parent() == Some(&*elsewhere);
            let _ = fs::remove_file(store.join(".swept"));
            edit(&project, 2, &["build"]);
            let is_gone = |file: &&PathBuf| !is_list(file) && !file.exists();
            if let Some(file) = theirs.iter().find(is_gone) {
                gone.push((kind, is_shard, file.clone()));
            }
        }
    }
    assert!(gone.is_empty(), "{gone:#?}");
}

/// The lists that the store keeps are written as new files.
#[cfg(unix)]
#[test]
fn a_list_is_not_written_through_a_link() {
    let project = project();
    let store = project.dir.join(STORE);
    let mut lists = Vec::new();
    for name in ["records", "used-Build", ".swept"] {
        assert!(store.join(name).is_file(), "{name}");
        fs::remove_file(store.join(name)).unwrap();
        let theirs = old(project.dir.join("theirs").join(name));
        std::os::unix::fs::symlink(&theirs, store.join(name)).unwrap();
        lists.push((store.join(name), theirs));
    }
    edit(&project, 2, &["build"]);
    for (list, theirs) in lists {
        assert_eq!(fs::read_to_string(theirs).unwrap(), "text");
        assert!(fs::symlink_metadata(&list).unwrap().is_file(), "{list:?}");
    }
}
