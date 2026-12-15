// Mitts Build — extern aliases for patched dependencies
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use mitts::adapter::rust::{
    dag_unit_externs::resolve_extern_crates, types::PlannedCompilationUnit,
};
use std::collections::HashMap;

#[test]
fn patched_registry_alias_keeps_its_versioned_name() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("Cargo.toml");
    std::fs::write(
        &manifest,
        r#"[package]
name="terminal"
version="0.1.0"
[dependencies]
term_28={package="term", version="0.28", optional=true}
term_29={package="term", version="0.29", optional=true}
[features]
term_29=["dep:term_29"]
[patch.crates-io]
term={git="https://example.org/term",rev="abc"}
"#,
    )
    .unwrap();
    let id = "term@0.29.0 (git+https://example.org/term?rev=abc#abc)::lib:term";
    let unit = PlannedCompilationUnit {
        manifest_path: manifest,
        workspace_root: Some(dir.path().to_path_buf()),
        features: vec!["term_29".into()],
        dependencies: vec![id.into()],
        ..Default::default()
    };
    let path = dir.path().join("libterm.rmeta");
    let names = resolve_extern_crates(&unit, &HashMap::from([(id.to_string(), path.clone())]));
    assert_eq!(names, vec![("term_29".to_string(), path)]);
}

#[test]
fn git_selector_and_patched_alias_can_name_the_same_package() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("Cargo.toml");
    let deps = r#"[package]
name="terminal"
version="0.1.0"
[dependencies]
registry_term={package="term",version="0.29"}
git_term={package="term",git="https://example.org/term",branch="feature/foo"}
"#;
    let id = "term@0.29.0 (git+https://example.org/term?branch=feature%2Ffoo#abc)::lib:term";
    let unit = PlannedCompilationUnit {
        manifest_path: manifest.clone(),
        workspace_root: Some(dir.path().to_path_buf()),
        dependencies: vec![id.into()],
        ..Default::default()
    };
    let artifacts = HashMap::from([(id.into(), dir.path().join("libterm.rmeta"))]);
    let aliases = || {
        let mut names: Vec<_> = resolve_extern_crates(&unit, &artifacts)
            .into_iter()
            .map(|e| e.0)
            .collect();
        names.sort();
        names
    };
    std::fs::write(&manifest, deps).unwrap();
    assert_eq!(aliases(), ["git_term"]);
    std::fs::write(&manifest,format!("{deps}\n[patch.crates-io]\nterm={{git='https://example.org/term',branch='feature/foo'}}\n")).unwrap();
    assert_eq!(aliases(), ["git_term", "registry_term"]);
}

#[test]
fn plain_git_and_renamed_registry_do_not_shadow_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("Cargo.toml");
    std::fs::write(
        &manifest,
        r#"[package]
name="terminal"
version="0.1.0"
[dependencies]
term_registry={package="term",version="0.29"}
term={git="https://example.org/term"}
"#,
    )
    .unwrap();
    let git = "term@0.29.0 (git+https://example.org/term#abc)::lib:term";
    let registry = "term@0.29.0 (registry+https://github.com/rust-lang/crates.io-index)::lib:term";
    let a = dir.path().join("libterm-git.rmeta");
    let b = dir.path().join("libterm-registry.rmeta");
    for ids in [[git, registry], [registry, git]] {
        let unit = PlannedCompilationUnit {
            manifest_path: manifest.clone(),
            dependencies: ids.into_iter().map(String::from).collect(),
            ..Default::default()
        };
        let names: HashMap<_, _> = resolve_extern_crates(
            &unit,
            &HashMap::from([
                (git.to_string(), a.clone()),
                (registry.to_string(), b.clone()),
            ]),
        )
        .into_iter()
        .collect();
        assert_eq!(
            names,
            HashMap::from([
                ("term".to_string(), a.clone()),
                ("term_registry".to_string(), b.clone())
            ])
        );
    }
}

#[test]
fn git_alias_cannot_shadow_unrenamed_registry_package() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("Cargo.toml");
    std::fs::write(
        &manifest,
        r#"[package]
name="terminal"
version="0.1.0"
[dependencies]
fork={package="term",git="https://example.org/fork"}
term="0.29"
"#,
    )
    .unwrap();
    let git = "term@0.29.0 (git+https://example.org/fork#abc)::lib:term";
    let registry = "term@0.29.0 (registry+https://github.com/rust-lang/crates.io-index)::lib:term";
    let a = dir.path().join("libterm-git.rmeta");
    let b = dir.path().join("libterm-registry.rmeta");
    let unit = PlannedCompilationUnit {
        manifest_path: manifest,
        dependencies: vec![git.into(), registry.into()],
        ..Default::default()
    };
    let names: HashMap<_, _> = resolve_extern_crates(
        &unit,
        &HashMap::from([
            (git.to_string(), a.clone()),
            (registry.to_string(), b.clone()),
        ]),
    )
    .into_iter()
    .collect();
    assert_eq!(
        names,
        HashMap::from([("fork".to_string(), a), ("term".to_string(), b)])
    );
}

#[test]
fn target_path_and_registry_are_not_interchangeable() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("Cargo.toml");
    let local = "term@0.29.0::lib:term";
    let registry = "term@0.29.0 (registry+https://github.com/rust-lang/crates.io-index)::lib:term";
    let a = dir.path().join("libterm-local.rmeta");
    let b = dir.path().join("libterm-registry.rmeta");
    for (direct, other, plain, renamed) in [
        ("path='local'", "version='0.29'", &a, &b),
        ("version='0.29'", "path='local'", &b, &a),
    ] {
        std::fs::write(&manifest,format!("[package]\nname='terminal'\nversion='0.1.0'\n[dependencies]\nterm={{{direct}}}\n[target.'cfg(any(unix,windows))'.dependencies]\nother={{package='term',{other}}}\n[target.'cfg(not(any(unix,windows)))'.dependencies]\nother={{package='term',{direct}}}\n")).unwrap();
        for ids in [[local, registry], [registry, local]] {
            let unit = PlannedCompilationUnit {
                manifest_path: manifest.clone(),
                dependencies: ids.into_iter().map(String::from).collect(),
                ..Default::default()
            };
            let names: HashMap<_, _> = resolve_extern_crates(
                &unit,
                &HashMap::from([
                    (local.to_string(), a.clone()),
                    (registry.to_string(), b.clone()),
                ]),
            )
            .into_iter()
            .collect();
            assert_eq!(
                names,
                HashMap::from([
                    ("term".to_string(), plain.clone()),
                    ("other".to_string(), renamed.clone())
                ])
            );
        }
    }
}

#[test]
fn explicit_git_and_registry_aliases_stay_separate() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("Cargo.toml");
    std::fs::write(
        &manifest,
        r#"[package]
name="terminal"
version="0.1.0"
[dependencies]
upstream={package="term",version="0.29"}
fork={package="term",git="https://example.org/term",version="0.29"}
"#,
    )
    .unwrap();
    let git = "term@0.29.0 (git+https://example.org/term#abc)::lib:term";
    let registry = "term@0.29.0 (registry+https://github.com/rust-lang/crates.io-index)::lib:term";
    let unit = PlannedCompilationUnit {
        manifest_path: manifest,
        dependencies: vec![git.into(), registry.into()],
        ..Default::default()
    };
    let a = dir.path().join("libterm-git.rmeta");
    let b = dir.path().join("libterm-registry.rmeta");
    let names: HashMap<_, _> = resolve_extern_crates(
        &unit,
        &HashMap::from([
            (git.to_string(), a.clone()),
            (registry.to_string(), b.clone()),
        ]),
    )
    .into_iter()
    .collect();
    assert_eq!(
        names,
        HashMap::from([("fork".to_string(), a), ("upstream".to_string(), b)])
    );
}

#[test]
fn target_git_does_not_capture_a_different_patched_version() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("Cargo.toml");
    std::fs::write(
        &manifest,
        r#"[package]
name="terminal"
version="0.1.0"
[dependencies]
term_28={package="term",version="0.28"}
term_29={package="term",version="0.29"}
[target.'cfg(any(unix,windows))'.dependencies]
term={git="https://example.org/term",version="0.28"}
[patch.crates-io]
term={git="https://example.org/patched"}
"#,
    )
    .unwrap();
    for (version, name) in [("0.28.0", "term"), ("0.29.0", "term_29")] {
        let repo = if name == "term" { "term" } else { "patched" };
        let id = format!("term@{version} (git+https://example.org/{repo}#abc)::lib:term");
        let unit = PlannedCompilationUnit {
            manifest_path: manifest.clone(),
            workspace_root: Some(dir.path().to_path_buf()),
            dependencies: vec![id.clone()],
            ..Default::default()
        };
        let path = dir.path().join("libterm.rmeta");
        assert_eq!(
            resolve_extern_crates(&unit, &HashMap::from([(id, path.clone())])),
            vec![(name.into(), path)]
        );
    }
}
