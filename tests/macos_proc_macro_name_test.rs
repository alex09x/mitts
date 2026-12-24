/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A proc macro is the same file in every cache (#423). The linker wrote the path of a temporary
//! directory into it, and the names of all crates behind the macro changed with it.

#![cfg(target_os = "macos")]

#[path = "support/lock_project.rs"]
mod lock_project;
#[path = "support/mock_registry.rs"]
mod mock_registry;

use lock_project::Project;
use mock_registry::{dep, serve, version, Published};
use std::collections::BTreeMap;
use std::fs;

#[test]
fn a_macro_and_the_crates_behind_it_have_the_same_names_in_each_cache() {
    let one = "use proc_macro::TokenStream;\n\
               #[proc_macro]\npub fn one(_: TokenStream) -> TokenStream { \"1\".parse().unwrap() }\n";
    let made = Published {
        manifest_extra: "[lib]\nproc-macro = true\n",
        files: vec![("src/lib.rs", one.to_string())],
        ..version("made", "1.0.0")
    };
    let user = Published {
        deps: vec![dep("made", "1")],
        files: vec![(
            "src/lib.rs",
            "pub const ONE: u8 = made::one!();\n".to_string(),
        )],
        ..version("user", "1.0.0")
    };
    let project = Project::new(serve(vec![made, user]));
    project.package("app", "app", "0.1.0", "[dependencies]\nuser = \"1\"\n");
    let mut builds = Vec::new();
    for n in 0..2 {
        project.succeeds(&["build"]);
        let deps = project.dir().join("app/target/debug/deps");
        let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for entry in fs::read_dir(deps).unwrap().flatten() {
            let name = entry.file_name().into_string().unwrap();
            if name.ends_with(".dylib") || name.ends_with(".rmeta") {
                files.insert(name, fs::read(entry.path()).unwrap());
            }
        }
        builds.push(files);
        // The next one begins with nothing, in the same place.
        fs::remove_dir_all(project.dir().join("app/target")).unwrap();
        fs::rename(
            project.dir().join("cache"),
            project.dir().join(format!("old{n}")),
        )
        .unwrap();
    }
    let names = |n: usize| builds[n].keys().cloned().collect::<Vec<String>>();
    assert_eq!(names(0), names(1));
    let is_same = |(name, bytes): (&String, &Vec<u8>)| builds[1][name] == *bytes;
    assert!(builds[0].iter().all(is_same));
    let (name, bytes) = builds[0]
        .iter()
        .find(|(name, _)| name.starts_with("libmade-") && name.ends_with(".dylib"))
        .unwrap();
    let own = format!("@rpath/{name}");
    assert!(bytes.windows(own.len()).any(|part| part == own.as_bytes()));
}
