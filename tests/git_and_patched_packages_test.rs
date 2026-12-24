/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Git packages, patches and what `Cargo.lock` says of them (#427, #428). The locks expected here
//! are those Cargo 1.100 writes for the same projects.

#[path = "support/lock_project.rs"]
mod lock_project;
#[path = "support/mock_registry.rs"]
mod mock_registry;

use lock_project::Project;
use mock_registry::{dep, serve, version, Published, Registry};

const REPO: &str = "file://<DIR>/repo";

fn registry() -> Registry {
    let locker = Published {
        deps: vec![dep("guard", "1")],
        ..version("locker", "0.4.0")
    };
    let crates = [
        version("text", "1.0.0"),
        version("guard", "1.0.0"),
        Published {
            features: r#"{"std":[]}"#,
            ..version("log", "0.4.0")
        },
        version("either", "1.0.0"),
        locker,
    ];
    serve(crates.into())
}

fn app(project: &Project, dependencies: &str) {
    project.package("app", "app", "0.1.0", dependencies);
}

/// Version 4 of the lock has the name of the branch encoded, and version 3 has it as it is.
#[test]
fn a_branch_with_a_slash_is_locked_and_found_again() {
    for (more, written) in [
        ("", "with%2Fslash"),
        ("rust-version = \"1.70\"\n", "with/slash"),
    ] {
        let project = Project::new(registry());
        project.package("repo", "toy", "0.1.0", "");
        let commit = project.commit("repo");
        project.git("repo", &["branch", "with/slash"]);
        let dependency = format!("toy = {{ git = \"{REPO}\", branch = \"with/slash\" }}\n");
        app(&project, &format!("{more}[dependencies]\n{dependency}"));
        project.succeeds(&["generate-lockfile"]);
        let lock = project.lock();
        let source = format!("/repo?branch={written}#{commit}\"\n");
        assert!(lock.contains(&source), "{lock}");
        project.succeeds(&["check", "--locked"]);
        project.succeeds(&["metadata", "--locked", "--format-version", "1"]);
        assert_eq!(project.lock(), lock);
    }
}

/// `text` needs `guard` by path, and both are patched from one repository.
#[test]
fn patches_from_one_repository_may_need_each_other() {
    let project = Project::new(registry());
    let guard = "[dependencies]\nguard = { path = \"../guard\", version = \"1\" }\n";
    project.package("repo/text", "text", "1.0.9", guard);
    project.package("repo/guard", "guard", "1.2.9", "");
    project.write(
        "repo/Cargo.toml",
        "[workspace]\nmembers = [\"text\", \"guard\"]\n",
    );
    project.commit("repo");
    let patch = format!("{{ git = \"{REPO}\" }}");
    app(
        &project,
        &format!(
            "[dependencies]\ntext = \"1\"\nlocker = \"0.4\"\n\
             [patch.crates-io]\ntext = {patch}\nguard = {patch}\n"
        ),
    );
    project.succeeds(&["generate-lockfile"]);
    assert_eq!(
        project.locked(),
        [
            "app 0.1.0: locker, text",
            "guard 1.2.9: ",
            "locker 0.4.0: guard",
            "text 1.0.9: guard",
        ]
    );
    project.succeeds(&["check", "--locked"]);
}

/// Only what a feature turns on is locked, as for a crate of a registry.
#[test]
fn an_optional_dependency_of_a_git_package_is_locked_when_it_is_used() {
    let package =
        "[features]\ndefault = [\"either\"]\nmore = [\"log/std\"]\nlog = [\"dep:guard\"]\n\
                   [dependencies]\neither = { version = \"1\", optional = true }\n\
                   log = { version = \"0.4\", optional = true }\n\
                   guard = { version = \"1\", optional = true }\n\
                   [dev-dependencies]\nlocker = \"0.4\"\n";
    for (features, dependencies) in [
        ("", "either"),
        (", default-features = false", ""),
        // `log/std` turns on the feature `log`, too, because `log` is optional.
        (", features = [\"more\"]", "either, guard, log"),
    ] {
        for is_patch in [false, true] {
            let project = Project::new(registry());
            project.package("repo", "text", "1.0.9", package);
            project.commit("repo");
            let git = format!("git = \"{REPO}\"");
            let (from, patch) = match is_patch {
                false => (git, String::new()),
                true => (
                    "version = \"1\"".to_string(),
                    format!("[patch.crates-io]\ntext = {{ {git} }}\n"),
                ),
            };
            let manifest = format!("[dependencies]\ntext = {{ {from}{features} }}\n{patch}");
            app(&project, &manifest);
            project.succeeds(&["generate-lockfile"]);
            let locked = project.locked();
            let text = format!("text 1.0.9: {dependencies}");
            assert!(locked.contains(&text), "{features}: {locked:?}");
            let packages = 2 + dependencies.split_terminator(", ").count();
            assert_eq!(locked.len(), packages, "{locked:?}");
        }
    }
}

#[test]
fn a_patch_that_nobody_takes_is_noted_and_does_no_harm() {
    let project = Project::new(registry());
    project.package("old", "text", "0.3.0", "");
    let manifest = "[dependencies]\ntext = \"1\"\nlocker = \"0.4\"\n\
                    [patch.crates-io]\ntext = { path = \"../old\" }\n";
    app(&project, manifest);
    let said = project.succeeds(&["check"]);
    assert!(said.contains("patch `text v0.3.0` was not used"), "{said}");
    let all = [
        "app 0.1.0: locker, text",
        "guard 1.0.0: ",
        "locker 0.4.0: guard",
        "text 1.0.0: ",
        "unused text 0.3.0",
    ];
    assert_eq!(project.locked(), all);
    let lock = project.lock();
    project.succeeds(&["check", "--locked"]);
    assert_eq!(project.lock(), lock);
    // The version is one that fits now.
    project.package("old", "text", "1.0.0", "");
    assert!(!project.mitts(&["check", "--locked"]).status.success());
    project.succeeds(&["check"]);
    assert_eq!(project.locked(), all[..4]);
    assert!(!project
        .lock()
        .contains("name = \"text\"\nversion = \"1.0.0\"\nsource"));
}

/// A git package has one version, but a requirement it does not meet can have another crate.
#[test]
fn a_patch_takes_only_the_requirements_it_meets() {
    let project = Project::new(serve(vec![
        version("text", "1.0.0"),
        version("text", "2.0.0"),
    ]));
    project.package("repo", "text", "1.0.9", "");
    project.commit("repo");
    let manifest = format!(
        "[dependencies]\nold = {{ package = \"text\", version = \"1\" }}\ntext = \"2\"\n\
         [patch.crates-io]\ntext = {{ git = \"{REPO}\" }}\n"
    );
    app(&project, &manifest);
    project.succeeds(&["check"]);
    let all = [
        "app 0.1.0: text 1.0.9, text 2.0.0",
        "text 1.0.9: ",
        "text 2.0.0: ",
    ];
    assert_eq!(project.locked(), all);
}

#[test]
fn a_changed_patch_and_an_update_reach_the_lock() {
    let project = Project::new(registry());
    project.package("repo", "text", "1.0.5", "");
    project.commit("repo");
    project.git("repo", &["branch", "one"]);
    project.package("repo", "text", "1.0.6", "[dependencies]\nlog = \"0.4\"\n");
    project.commit("repo");
    let manifest = |branch: &str| {
        format!(
            "[dependencies]\ntext = \"1\"\neither = \"1\"\n\
             [patch.crates-io]\ntext = {{ git = \"{REPO}\", branch = \"{branch}\" }}\n"
        )
    };
    let has = |text: &str| {
        let locked = project.locked();
        assert!(locked.contains(&text.to_string()), "{text}: {locked:?}");
    };
    app(&project, &manifest("one"));
    project.succeeds(&["check"]);
    has("text 1.0.5: ");
    app(&project, &manifest("main"));
    assert!(!project.mitts(&["check", "--locked"]).status.success());
    project.succeeds(&["check"]);
    has("text 1.0.6: log");

    // The branch goes on: the lock keeps its commit until somebody updates this very package.
    project.package("repo", "text", "1.0.7", "");
    project.commit("repo");
    for args in [&["check"][..], &["update", "-p", "either"]] {
        project.succeeds(args);
        has("text 1.0.6: log");
    }
    project.succeeds(&["update", "-p", "text"]);
    has("text 1.0.7: ");
}

/// `[patch."<url>"]` with the URL of a repository, for a dependency of another git package.
#[test]
fn a_git_source_can_be_patched() {
    let project = Project::new(registry());
    project.package("repo", "inner", "0.1.5", "");
    project.commit("repo");
    let inner = "[dependencies]\ninner = { git = \"file://<DIR>/gone\" }\n";
    project.package("outer", "outer", "0.1.0", inner);
    project.commit("outer");
    let manifest = format!(
        "[dependencies]\nouter = {{ git = \"file://<DIR>/outer\" }}\n\
         [patch.\"file://<DIR>/gone\"]\ninner = {{ git = \"{REPO}\" }}\n"
    );
    app(&project, &manifest);
    project.succeeds(&["check"]);
    let all = ["app 0.1.0: outer", "inner 0.1.5: ", "outer 0.1.0: inner"];
    assert_eq!(project.locked(), all);
    project.succeeds(&["check", "--locked"]);
}
