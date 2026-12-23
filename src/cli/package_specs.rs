/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What `-p` and `--exclude` name, as Cargo takes it: a name with or without a version, a
//! pattern (`-p 'my-*'`) or a package id (`-p path+file:///w/app#0.1.0`), which `mitts metadata`
//! and `mitts pkgid` print and tools such as `cargo asm` pass on (#409).

use super::project_info::{starting_manifest, version_matches, workspace_root};
use crate::adapter::rust::manifest::CargoToml;
use crate::adapter::rust::workspace_members::{members, Member};
use crate::adapter::RustBuildOptions;
use anstream::eprintln;
use std::path::{Path, PathBuf};

/// Puts names in place of the specs of `opt`: `name@version` for a package id, and the plain
/// names of the members it leaves out. A spec that names no member stays: it may be a
/// dependency, and if not, the build says that nothing matches it.
pub(super) fn resolve(opt: &mut RustBuildOptions) {
    let mut specs = opt.package.iter().chain(&opt.packages);
    let is_indirect = |spec: &String| is_pattern(spec) || spec.contains(':');
    if opt.exclude.is_empty() && !specs.any(is_indirect) {
        return;
    }
    let root = starting_manifest(&opt.manifest_path).and_then(|start| workspace_root(&start));
    let Ok((root, members)) = root.and_then(|root| members(&root).map(|found| (root, found)))
    else {
        return;
    };
    let mut selected: Vec<String> = opt.package.take().into_iter().collect();
    selected.append(&mut opt.packages);
    let mut selected = names(&selected, &members).into_iter();
    opt.package = selected.next();
    opt.packages = selected.collect();
    let (excluded, unknown) = excluded(&opt.exclude, &members);
    opt.exclude = excluded;
    if !opt.quiet {
        let root = root.parent().unwrap_or(Path::new(".")).display();
        let (patterns, packages): (Vec<_>, Vec<_>) =
            unknown.into_iter().partition(|spec| is_pattern(spec));
        for (what, specs) in [("package(s)", packages), ("package pattern(s)", patterns)] {
            if !specs.is_empty() {
                let specs = specs.join("`, `");
                eprintln!("warning: excluded {what} `{specs}` not found in workspace `{root}`");
            }
        }
    }
}

/// `*`, `?` or `[...]`. A command that works on one package takes none, as with Cargo.
pub(super) fn is_pattern(spec: &str) -> bool {
    spec.contains(['*', '?', '[']) && !spec.contains("://")
}

/// What the `specs` of `-p` stand for in a workspace of `members`, each once.
pub(super) fn names(specs: &[String], members: &[Member]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in specs.iter().flat_map(|spec| named_by(spec, members)) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// The members the `specs` of `--exclude` leave out, and the specs that name none.
pub(super) fn excluded(specs: &[String], members: &[Member]) -> (Vec<String>, Vec<String>) {
    let (mut names, mut unknown) = (Vec::new(), Vec::new());
    for spec in specs {
        let found = members.iter().filter(|member| is_named(member, spec));
        let found: Vec<String> = found.map(|member| member.name.clone()).collect();
        if found.is_empty() {
            unknown.push(spec.clone());
        }
        names.extend(found);
    }
    (names, unknown)
}

/// Whether `spec` stands for `member`.
pub(super) fn is_named(member: &Member, spec: &str) -> bool {
    if is_pattern(spec) {
        return glob::Pattern::new(spec).is_ok_and(|pattern| pattern.matches(&member.name));
    }
    let spec = Spec::parse(spec);
    let is_there = match &spec.source {
        Source::Any => true,
        Source::Remote => false,
        Source::Local(dir) => same_dir(&member.dir, dir),
    };
    is_there && spec.fits(&member.name, version(&member.manifest))
}

fn version(manifest: &CargoToml) -> &str {
    let package = manifest.package.as_ref();
    let version = package.and_then(|package| package.version.as_deref());
    version.unwrap_or("0.0.0")
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let real = |dir: &Path| dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    a == b || real(a) == real(b)
}

/// The packages `spec` stands for, each a name or `name@version`.
fn named_by(spec: &str, members: &[Member]) -> Vec<String> {
    let as_it_is = || vec![spec.to_string()];
    let mut found = members.iter().filter(|member| is_named(member, spec));
    if is_pattern(spec) {
        let names: Vec<String> = found.map(|member| member.name.clone()).collect();
        return if names.is_empty() { as_it_is() } else { names };
    }
    let parsed = Spec::parse(spec);
    if let Source::Local(dir) = &parsed.source {
        if let Some(member) = found.next() {
            let version = version(&member.manifest);
            return vec![format!("{}@{version}", member.name)];
        }
        // A path dependency outside the workspace, whatever its directory is called. A member
        // of the same name would be taken for it.
        let Ok(manifest) = CargoToml::from_file(&dir.join("Cargo.toml")) else {
            return as_it_is();
        };
        let name = manifest
            .package
            .as_ref()
            .map(|package| package.name.clone());
        let (name, version) = (name.unwrap_or_default(), version(&manifest));
        let is_a_member = members.iter().any(|member| member.name == name);
        return match parsed.fits(&name, version) && !is_a_member {
            true => vec![format!("{name}@{version}")],
            false => as_it_is(),
        };
    }
    // The name alone would stand for the member, which comes from no registry or repository.
    let is_a_member = |member: &Member| parsed.fits(&member.name, version(&member.manifest));
    if matches!(parsed.source, Source::Remote) && members.iter().any(is_a_member) {
        return as_it_is();
    }
    vec![match (parsed.name, parsed.version) {
        (Some(name), Some(version)) => format!("{name}@{version}"),
        (Some(name), None) => name,
        (None, _) => spec.to_string(),
    }]
}

enum Source {
    /// The spec does not say.
    Any,
    /// A registry or repository, where no member comes from.
    Remote,
    Local(PathBuf),
}

/// A spec that is not a pattern, taken apart.
struct Spec {
    source: Source,
    name: Option<String>,
    version: Option<String>,
}

impl Spec {
    fn parse(spec: &str) -> Self {
        let owned = |text: &str| Some(text.to_string());
        // `name:version` is the older spelling of `name@version`.
        let pair = |text: &str| match text.split_once(['@', ':']) {
            Some((name, version)) => (owned(name), owned(version)),
            None => (owned(text), None),
        };
        let Some((scheme, location)) = spec.split_once("://") else {
            let (name, version) = pair(spec);
            let source = Source::Any;
            return Self {
                source,
                name,
                version,
            };
        };
        let (path, fragment) = location.split_once('#').unwrap_or((location, ""));
        let path = path.split('?').next().unwrap_or(path);
        let (name, version) = match fragment {
            "" => (None, None),
            text if text.starts_with(|c: char| c.is_ascii_digit()) => (None, owned(text)),
            text => pair(text),
        };
        if scheme.ends_with("file") {
            let url = url::Url::parse(&format!("file://{path}"));
            let dir = url.ok().and_then(|url| url.to_file_path().ok());
            let source = Source::Local(dir.unwrap_or_else(|| PathBuf::from(path)));
            return Self {
                source,
                name,
                version,
            };
        }
        // Without a name in the fragment it is the last part of the path.
        let last = path.trim_end_matches('/').rsplit('/').next();
        let last = last.map(|last| last.trim_end_matches(".git").to_string());
        Self {
            source: Source::Remote,
            name: name.or(last),
            version,
        }
    }

    fn fits(&self, name: &str, version: &str) -> bool {
        self.name.as_deref().is_none_or(|wanted| wanted == name)
            && self
                .version
                .as_deref()
                .is_none_or(|wanted| version_matches(version, wanted))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn package(dir: &Path, name: &str) -> Member {
        fs::create_dir_all(dir).unwrap();
        let text = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n");
        fs::write(dir.join("Cargo.toml"), text).unwrap();
        Member {
            name: name.to_string(),
            dir: dir.to_path_buf(),
            manifest: CargoToml::from_file(&dir.join("Cargo.toml")).unwrap(),
        }
    }

    #[test]
    fn specs_name_what_they_name_for_cargo() {
        let temp = tempfile::tempdir().unwrap();
        let at = |dir: &str| temp.path().join(dir);
        let members = [
            package(&at("w/app"), "app"),
            package(&at("w/app-core"), "app-core"),
            package(&at("w/in #1"), "tool"),
        ];
        package(&at("out/lib"), "lib");
        // Another `app`, which the name would confuse with the member.
        package(&at("out/app"), "app");
        let url = |dir: &str| url::Url::from_file_path(at(dir)).unwrap().to_string();
        let (app, tool, lib) = (url("w/app"), url("w/in #1"), url("out/lib"));
        let as_it_is = |spec: String| (spec.clone(), vec![spec]);
        for (spec, expected) in [
            ("app*".into(), vec!["app".into(), "app-core".into()]),
            ("app?core".into(), vec!["app-core".into()]),
            as_it_is("lib*".into()),
            as_it_is("app".into()),
            as_it_is("app@0.1".into()),
            ("app:0.1.0".into(), vec!["app@0.1.0".into()]),
            (format!("path+{app}#0.1.0"), vec!["app@0.1.0".into()]),
            (format!("path+{tool}#tool@0.1.0"), vec!["tool@0.1.0".into()]),
            (tool.clone(), vec!["tool@0.1.0".into()]),
            (format!("path+{lib}#0.1.0"), vec!["lib@0.1.0".into()]),
            as_it_is(format!("path+{app}#0.2.0")),
            as_it_is(format!("path+{}#0.1.0", url("out/app"))),
            as_it_is(format!("path+{}#0.1.0", url("nowhere/app"))),
            as_it_is("https://github.com/x/app.git".into()),
            as_it_is("registry+https://github.com/rust-lang/crates.io-index#app@0.1.0".into()),
            (
                "https://github.com/x/other.git".into(),
                vec!["other".to_string()],
            ),
            (
                "git+https://github.com/x/r.git?branch=a#app@0.2.0".into(),
                vec!["app@0.2.0".into()],
            ),
            (
                "registry+https://github.com/rust-lang/crates.io-index#serde@1.0.200".into(),
                vec!["serde@1.0.200".into()],
            ),
        ] {
            assert_eq!(named_by(&spec, &members), expected, "{spec}");
        }

        let exclude = ["app@0.1", "tool@0.2.0", "nope", "app-*"].map(String::from);
        let (names, unknown) = excluded(&exclude, &members);
        assert_eq!(names, ["app", "app-core"]);
        assert_eq!(unknown, ["tool@0.2.0", "nope"]);
        let remote = "registry+https://github.com/rust-lang/crates.io-index#app@0.1.0";
        assert!(excluded(&[remote.to_string()], &members).0.is_empty());
    }
}
