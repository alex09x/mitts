/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which versions a new `Cargo.lock` gets: those Cargo 1.100 picks for the same projects.

#[path = "support/lock_project.rs"]
mod lock_project;
#[path = "support/mock_registry.rs"]
mod mock_registry;

use lock_project::Project;
use mock_registry::{dep, serve, version, Published};

/// `windows-sys = ">=0.59"` next to `0.61`: the first is not content with what the second has.
#[test]
fn a_wide_requirement_gets_the_highest_version() {
    let needs = |name, req| Published {
        deps: vec![dep("sys", req)],
        ..version(name, "1.0.0")
    };
    let crates = ["0.61.0", "0.61.2", "0.99.0"].map(|vers| version("sys", vers));
    let mut crates: Vec<Published> = crates.into();
    crates.extend([needs("narrow", "0.61"), needs("wide", ">=0.59, <1")]);
    let project = Project::new(serve(crates));
    let dependencies = "[dependencies]\nnarrow = \"1\"\nwide = \"1\"\n";
    project.package("app", "app", "0.1.0", dependencies);
    project.succeeds(&["check"]);
    assert_eq!(
        project.locked(),
        [
            "app 0.1.0: narrow, wide",
            "narrow 1.0.0: sys 0.61.2",
            "sys 0.61.2: ",
            "sys 0.99.0: ",
            "wide 1.0.0: sys 0.99.0",
        ]
    );
}

/// Codex pins `rama-core = "=0.3.0-alpha.4"`, and the newest version of each crate that comes with
/// it needs the newest `rama-core`. They all go back to the version that was made for this one.
#[test]
fn packages_go_back_to_the_version_that_suits_a_pinned_one() {
    let mut crates = Vec::new();
    for vers in ["0.3.0-alpha.4", "0.3.0-rc1", "0.3.0"] {
        let needs = |name, on: &[&str]| Published {
            deps: on.iter().map(|on| dep(on, vers)).collect(),
            ..version(name, vers)
        };
        crates.extend([
            needs("core", &["error"]),
            needs("error", &[]),
            needs("net", &["core"]),
            needs("dns", &["core", "net"]),
            needs("http", &["core", "dns", "net"]),
        ]);
    }
    let project = Project::new(serve(crates));
    let dependencies = "[dependencies]\nhttp = \"=0.3.0-alpha.4\"\ncore = \"=0.3.0-alpha.4\"\n";
    project.package("app", "app", "0.1.0", dependencies);
    project.succeeds(&["generate-lockfile"]);
    let all = [
        "app 0.1.0: core, http",
        "core 0.3.0-alpha.4: error",
        "dns 0.3.0-alpha.4: core, net",
        "error 0.3.0: ",
        "http 0.3.0-alpha.4: core, dns, net",
        "net 0.3.0-alpha.4: core",
    ];
    assert_eq!(project.locked(), all);
}

/// gtk 0.18 needs a `proc-macro-crate` that pins `toml_edit`, and a `toml` whose newest versions
/// need another one. Either can go back a version. Cargo settles the one with fewer versions
/// first, so the other gives way.
#[test]
fn of_two_packages_the_one_with_more_versions_goes_back() {
    let needs = |name, vers, req| Published {
        deps: vec![dep("edit", req)],
        ..version(name, vers)
    };
    let crates = vec![
        version("edit", "1.0.0"),
        version("edit", "1.1.0"),
        needs("macros", "1.0.0", "^1"),
        needs("macros", "1.0.1", "=1.0.0"),
        needs("text", "1.0.0", "^1"),
        needs("text", "1.1.0", "^1"),
        needs("text", "1.2.0", "^1.1"),
    ];
    let project = Project::new(serve(crates));
    let dependencies = "[dependencies]\nmacros = \"1\"\ntext = \"1\"\n";
    project.package("app", "app", "0.1.0", dependencies);
    project.succeeds(&["generate-lockfile"]);
    let all = [
        "app 0.1.0: macros, text",
        "edit 1.0.0: ",
        "macros 1.0.1: edit",
        "text 1.1.0: edit",
    ];
    assert_eq!(project.locked(), all);
}

/// One graph cannot have two packages that link the same native library, also when their versions
/// are not compatible.
#[test]
fn a_native_library_is_linked_by_one_package() {
    let sys = |vers| Published {
        manifest_extra: "links = \"z\"",
        ..version("sys", vers)
    };
    let needs = |name, vers, req| Published {
        deps: vec![dep("sys", req)],
        ..version(name, vers)
    };
    let dependencies = "[dependencies]\nnew = \"1\"\nold = \"1\"\n";
    let newer = || {
        let new = needs("new", "1.1.0", "2");
        vec![sys("1.0.0"), sys("2.0.0"), needs("old", "1.0.0", "1"), new]
    };
    let mut crates = newer();
    crates.push(needs("new", "1.0.0", "1"));
    let project = Project::new(serve(crates));
    project.package("app", "app", "0.1.0", dependencies);
    project.succeeds(&["generate-lockfile"]);
    let all = [
        "app 0.1.0: new, old",
        "new 1.0.0: sys",
        "old 1.0.0: sys",
        "sys 1.0.0: ",
    ];
    assert_eq!(project.locked(), all);

    let project = Project::new(serve(newer()));
    project.package("app", "app", "0.1.0", dependencies);
    let output = project.mitts(&["generate-lockfile"]);
    let said = lock_project::text(&output);
    assert!(!output.status.success(), "{said}");
    assert!(said.contains("both link the native library `z`"), "{said}");
}

/// The members of the workspace count as well, and no two of them can link one library.
#[test]
fn a_native_library_of_a_member_is_linked_by_no_dependency() {
    let newer = Published {
        manifest_extra: "links = \"z\"",
        ..version("sys", "1.1.0")
    };
    let project = Project::new(serve(vec![version("sys", "1.0.0"), newer]));
    let rest = "links = \"z\"\n[dependencies]\nsys = \"1\"\n";
    project.package("app", "app", "0.1.0", rest);
    project.write("app/build.rs", "fn main() {}\n");
    project.succeeds(&["generate-lockfile"]);
    assert_eq!(project.locked(), ["app 0.1.0: sys", "sys 1.0.0: "]);

    project.package("app/more", "more", "0.1.0", "links = \"z\"\n");
    project.write("app/more/build.rs", "fn main() {}\n");
    let both = format!("{rest}[workspace]\nmembers = [\"more\"]\n");
    project.package("app", "app", "0.1.0", &both);
    let output = project.mitts(&["generate-lockfile"]);
    let said = lock_project::text(&output);
    assert!(!output.status.success(), "{said}");
    assert!(said.contains("both link the native library `z`"), "{said}");
}

/// `[patch]` can name a member. It is the one that links the library, and still the only one.
#[test]
fn a_patch_may_be_the_member_that_links_a_library() {
    let other = Published {
        manifest_extra: "links = \"z\"",
        ..version("other", "1.0.0")
    };
    let project = Project::new(serve(vec![other]));
    let root = "[workspace]\nmembers = [\"one\", \"sys\"]\nresolver = \"2\"\n\
                [patch.crates-io]\nsys = { path = \"sys\" }\n";
    project.write("app/Cargo.toml", root);
    project.package("app/one", "one", "0.1.0", "[dependencies]\nsys = \"1\"\n");
    project.package("app/sys", "sys", "1.0.0", "links = \"z\"\n");
    project.write("app/sys/build.rs", "fn main() {}\n");
    project.succeeds(&["generate-lockfile"]);
    assert_eq!(project.locked(), ["one 0.1.0: sys", "sys 1.0.0: "]);

    let both = "[dependencies]\nother = \"1\"\nsys = \"1\"\n";
    project.package("app/one", "one", "0.1.0", both);
    let output = project.mitts(&["generate-lockfile"]);
    let said = lock_project::text(&output);
    assert!(!output.status.success(), "{said}");
    assert!(said.contains("both link the native library `z`"), "{said}");
}

/// `user` 1.1.0 turns on a feature of `base` that nothing can answer. `base` is there before `user`
/// is, so its age does not tell that another `user` will do.
#[test]
fn a_feature_that_leads_nowhere_is_the_fault_of_who_asks_for_it() {
    let with_x = dep("base", "1").replace("\"features\":[]", "\"features\":[\"x\"]");
    let user = |vers, base: &str| Published {
        deps: vec![base.to_string()],
        ..version("user", vers)
    };
    let users = || [user("1.0.0", &dep("base", "1")), user("1.1.0", &with_x)];

    // The feature needs a version of a crate that does not exist.
    let base = Published {
        deps: vec![dep("more", "2").replace("\"optional\":false", "\"optional\":true")],
        features: r#"{"x":["dep:more"]}"#,
        ..version("base", "1.0.0")
    };
    let mut crates = vec![base, version("more", "1.0.0")];
    crates.extend(users());
    let project = Project::new(serve(crates));
    let dependencies = "[dependencies]\nbase = \"1\"\nuser = \"1\"\n";
    project.package("app", "app", "0.1.0", dependencies);
    project.succeeds(&["generate-lockfile"]);
    let all = ["app 0.1.0: base, user", "base 1.0.0: ", "user 1.0.0: base"];
    assert_eq!(project.locked(), all);

    // It needs a feature that the crate does not have, and without it the crate will do.
    let base = Published {
        deps: vec![dep("more", "1")],
        features: r#"{"x":["more/extra"]}"#,
        ..version("base", "1.0.0")
    };
    let mut crates = vec![base, version("more", "1.0.0")];
    crates.extend(users());
    let project = Project::new(serve(crates));
    project.package("app", "app", "0.1.0", "[dependencies]\nuser = \"1\"\n");
    project.succeeds(&["generate-lockfile"]);
    let all = [
        "app 0.1.0: user",
        "base 1.0.0: more",
        "more 1.0.0: ",
        "user 1.0.0: base",
    ];
    assert_eq!(project.locked(), all);
}

/// A package in a directory answers for its features like a published one.
#[test]
fn a_path_package_without_the_feature_does_not_do() {
    let published = Published {
        features: r#"{"extra":[]}"#,
        ..version("base", "1.1.0")
    };
    let project = Project::new(serve(vec![published]));
    project.package("base", "base", "1.0.0", "");
    let rest = "[dependencies]\nbase = { version = \"1\", features = [\"extra\"] }\n\
                [patch.crates-io]\nbase = { path = \"../base\" }\n";
    project.package("app", "app", "0.1.0", rest);
    project.succeeds(&["generate-lockfile"]);
    let all = ["app 0.1.0: base", "base 1.1.0: ", "unused base 1.0.0"];
    assert_eq!(project.locked(), all);

    let rest = "[dependencies]\nbase = { path = \"../base\", features = [\"typo\"] }\n";
    project.package("app", "app", "0.1.0", rest);
    let output = project.mitts(&["generate-lockfile"]);
    let said = lock_project::text(&output);
    assert!(!output.status.success(), "{said}");
    assert!(said.contains("does not have the feature `typo`"), "{said}");
}

/// The message names what is asked for, who asks, and what is in the way.
#[test]
fn a_graph_that_cannot_be_says_why() {
    let user = Published {
        deps: vec![dep("base", "^1.2")],
        ..version("user", "1.0.0")
    };
    let crates = vec![version("base", "1.0.0"), version("base", "1.2.0"), user];
    let project = Project::new(serve(crates));
    let dependencies = "[dependencies]\nbase = \"=1.0.0\"\nuser = \"1\"\n";
    project.package("app", "app", "0.1.0", dependencies);
    let said = lock_project::text(&project.mitts(&["generate-lockfile"]));
    let why = [
        "resolving base ^1.2 (required by user 1.0.0)",
        "it does not go with base 1.0.0 (the workspace needs =1.0.0)",
    ];
    for part in why {
        assert!(said.contains(part), "{part}: {said}");
    }
}

/// `getrandom` is there for every platform and once more, with `wasm_js`, for one.
#[test]
fn a_dependency_that_is_there_twice_has_the_features_of_both() {
    let random = Published {
        deps: vec![dep("js", "1").replace("\"optional\":false", "\"optional\":true")],
        features: r#"{"wasm_js":["js"]}"#,
        ..version("random", "1.0.0")
    };
    let for_one = dep("random", "1")
        .replace("\"features\":[]", "\"features\":[\"wasm_js\"]")
        .replace(
            "\"target\":null",
            "\"target\":\"cfg(target_os = \\\"none\\\")\"",
        );
    let seed = Published {
        deps: vec![dep("random", "1"), for_one],
        ..version("seed", "1.0.0")
    };
    let project = Project::new(serve(vec![random, seed, version("js", "1.0.0")]));
    project.package("app", "app", "0.1.0", "[dependencies]\nseed = \"1\"\n");
    project.succeeds(&["generate-lockfile"]);
    let all = [
        "app 0.1.0: seed",
        "js 1.0.0: ",
        "random 1.0.0: js",
        "seed 1.0.0: random",
    ];
    assert_eq!(project.locked(), all);
}

/// Only `path` or `[patch]` puts a member in the place of a published crate.
#[test]
fn a_member_with_the_name_of_a_crate_is_not_that_crate() {
    let project = Project::new(serve(vec![version("text", "1.0.0")]));
    project.package("app/text", "text", "1.5.0", "");
    project.package(
        "app/user",
        "user",
        "0.1.0",
        "[dependencies]\ntext = \"1\"\n",
    );
    let source = "pub fn name() -> &'static str { text::hello() }\n";
    project.write("app/user/src/lib.rs", source);
    project.write(
        "app/Cargo.toml",
        "[workspace]\nmembers = [\"text\", \"user\"]\n",
    );
    project.succeeds(&["check", "--workspace"]);
    let all = ["text 1.0.0: ", "text 1.5.0: ", "user 0.1.0: text 1.0.0"];
    assert_eq!(project.locked(), all);
}
