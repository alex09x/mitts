/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Values of `-p` and `--exclude` that name packages indirectly, as Cargo takes them: patterns
//! (`-p 'my-*'`) and package ids (`-p path+file:///w/app#0.1.0`), which `mitts metadata` and
//! `mitts pkgid` print and tools such as `cargo asm` pass on (#409).

use crate::adapter::rust::manifest::CargoToml;
use crate::adapter::RustBuildOptions;
use std::path::PathBuf;

/// Puts the names in place of them. One that stands for no package stays as it is, and the
/// build says that nothing matches it.
pub(super) fn resolve(opt: &mut RustBuildOptions) {
    let indirect = |spec: &&String| is_pattern(spec) || spec.contains(':');
    let specs = opt.package.iter().chain(&opt.packages).chain(&opt.exclude);
    if specs.filter(indirect).count() == 0 {
        return;
    }
    let members = member_names(&opt.manifest_path);
    let mut selected: Vec<String> = opt.package.take().into_iter().collect();
    selected.append(&mut opt.packages);
    let mut selected = names(&selected, &members).into_iter();
    opt.package = selected.next();
    opt.packages = selected.collect();
    opt.exclude = names(&opt.exclude, &members);
}

/// What the `specs` stand for in a workspace of `members`, each once.
pub(super) fn names(specs: &[String], members: &[String]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in specs.iter().flat_map(|spec| named_by(spec, members)) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

fn is_pattern(spec: &str) -> bool {
    spec.contains(['*', '?', '[']) && !spec.contains("://")
}

/// The packages of the workspace the command works on.
fn member_names(manifest: &Option<PathBuf>) -> Vec<String> {
    use super::project_info::{local_package_dirs, starting_manifest, workspace_root};
    let root = starting_manifest(manifest).and_then(|manifest| workspace_root(&manifest));
    let dirs = root.and_then(|root| local_package_dirs(&root));
    dirs.unwrap_or_default()
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

/// The specs `spec` stands for, each a name or `name@version`.
fn named_by(spec: &str, members: &[String]) -> Vec<String> {
    let as_it_is = || vec![spec.to_string()];
    if is_pattern(spec) {
        let Ok(pattern) = glob::Pattern::new(spec) else {
            return as_it_is();
        };
        let mut found = members.to_vec();
        found.retain(|name| pattern.matches(name));
        return if found.is_empty() { as_it_is() } else { found };
    }
    let Some((scheme, location)) = spec.split_once("://") else {
        // The older spelling of `name@version`.
        return vec![spec.replacen(':', "@", 1)];
    };
    let (path, fragment) = location.split_once('#').unwrap_or((location, ""));
    let path = path.split('?').next().unwrap_or(path);
    let last = path.trim_end_matches('/').rsplit('/').next();
    // Without a name in the fragment it is the last part of the path.
    let from_path = last.unwrap_or_default().trim_end_matches(".git");
    vec![match fragment.replacen(':', "@", 1) {
        fragment if fragment.is_empty() => match name_in(scheme, path) {
            Some(name) => name,
            None => from_path.to_string(),
        },
        fragment if fragment.contains('@') => fragment,
        fragment if fragment.starts_with(|c: char| c.is_ascii_digit()) => {
            format!("{from_path}@{fragment}")
        }
        name => name,
    }]
}

/// The name of the package in the local directory of an id, whatever the directory is called.
fn name_in(scheme: &str, path: &str) -> Option<String> {
    if !scheme.ends_with("file") {
        return None;
    }
    let url = url::Url::parse(&format!("file://{path}")).ok()?;
    let manifest = url.to_file_path().ok()?.join("Cargo.toml");
    let manifest = CargoToml::from_file(&manifest).ok()?;
    manifest.package.map(|package| package.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indirect_specs_stand_for_names() {
        let members = ["app", "app-core", "tool"].map(String::from);
        for (spec, expected) in [
            ("app*", &["app", "app-core"][..]),
            ("app?core", &["app-core"]),
            ("[at]*", &["app", "app-core", "tool"]),
            // Nothing matches: the build reports the pattern itself.
            ("lib*", &["lib*"]),
            ("app", &["app"]),
            ("app@0.1", &["app@0.1"]),
            ("app:0.1.0", &["app@0.1.0"]),
            ("path+file:///w/app#0.1.0", &["app@0.1.0"]),
            ("path+file:///w/dir#app@0.1.0", &["app@0.1.0"]),
            ("file:///w/dir#app", &["app"]),
            ("https://github.com/x/app.git", &["app"]),
            (
                "git+https://github.com/x/app.git?branch=a#0.2.0",
                &["app@0.2.0"],
            ),
            (
                "registry+https://github.com/rust-lang/crates.io-index#serde@1.0.200",
                &["serde@1.0.200"],
            ),
        ] {
            assert_eq!(named_by(spec, &members), expected, "{spec}");
        }
    }
}
