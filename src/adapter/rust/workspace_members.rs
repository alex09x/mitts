/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The members of a workspace as Cargo counts and orders them (`Workspace::find_members`).

use super::manifest::{CargoToml, TomlDependency};
use super::planner_paths::normalize_lexically;
use super::workspace_glob::{expand, path_dependency_is_member};
use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub struct Member {
    pub name: String,
    pub dir: PathBuf,
    pub manifest: CargoToml,
}

/// The members of the workspace with the root manifest `root`: every listed one and after it the
/// packages inside the workspace it reaches by `path`, then the root package in the same way. A
/// package without a workspace is its only member.
pub fn members(root: &Path) -> Result<Vec<Member>> {
    members_of(&CargoToml::from_file(root)?, &directory(root)?)
}

/// [`members`] of the workspace that `manifest`, in `root_dir`, is the root of.
pub(super) fn members_of(manifest: &CargoToml, root_dir: &Path) -> Result<Vec<Member>> {
    let listed = manifest.discover_workspace_members(root_dir)?;
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for (_, dir) in listed {
        add(&dir, root_dir, manifest, &mut seen, &mut found)?;
    }
    Ok(found)
}

/// The directories each `default-members` entry of `manifest`, in `root_dir`, stands for; none
/// when it lists no default members. An entry may name a directory outside, as `members` may.
pub(super) fn default_dirs(
    manifest: &CargoToml,
    root_dir: &Path,
) -> Result<Option<Vec<HashSet<PathBuf>>>> {
    let workspace = manifest.workspace.as_ref();
    let listed = workspace.map_or(&[][..], |workspace| &workspace.default_members);
    let expanded = listed.iter().map(|entry| {
        let dirs = expand(root_dir, entry)?;
        Ok(dirs.iter().map(|dir| normalize_lexically(dir)).collect())
    });
    Ok(match listed {
        [] => None,
        _ => Some(expanded.collect::<Result<_>>()?),
    })
}

/// The directory of a manifest, from the root of the file system.
fn directory(manifest: &Path) -> Result<PathBuf> {
    let manifest = std::path::absolute(manifest)?;
    Ok(normalize_lexically(manifest.parent().unwrap_or(&manifest)))
}

fn add(
    dir: &Path,
    root_dir: &Path,
    root: &CargoToml,
    seen: &mut HashSet<PathBuf>,
    found: &mut Vec<Member>,
) -> Result<()> {
    let dir = normalize_lexically(dir);
    if !seen.insert(dir.clone()) {
        return Ok(());
    }
    let path = dir.join("Cargo.toml");
    let manifest = CargoToml::from_file(&path)
        .with_context(|| format!("failed to parse manifest at `{}`", path.display()))?;
    let Some(package) = &manifest.package else {
        return Ok(());
    };
    let reached: Vec<PathBuf> = match &root.workspace {
        Some(workspace) => path_dependencies(&manifest)
            .map(|path| normalize_lexically(&dir.join(path)))
            .filter(|dir| {
                let (exclude, members) = (&workspace.exclude, &workspace.members);
                path_dependency_is_member(root_dir, exclude, members, dir)
            })
            .collect(),
        None => Vec::new(),
    };
    found.push(Member {
        name: package.name.clone(),
        dir,
        manifest,
    });
    for dir in reached {
        add(&dir, root_dir, root, seen, found)?;
    }
    Ok(())
}

/// The `path` of every dependency, in the order Cargo reads the tables in.
fn path_dependencies(manifest: &CargoToml) -> impl Iterator<Item = &str> {
    let mut tables = vec![
        &manifest.dependencies,
        &manifest.dev_dependencies,
        &manifest.build_dependencies,
    ];
    for (_, target) in sorted(&manifest.target) {
        tables.extend([
            &target.dependencies,
            &target.build_dependencies,
            &target.dev_dependencies,
        ]);
    }
    tables
        .into_iter()
        .flat_map(sorted)
        .filter_map(|(_, dependency)| match dependency {
            TomlDependency::Detailed(detail) => detail.path.as_deref(),
            _ => None,
        })
}

fn sorted<V>(table: &HashMap<String, V>) -> Vec<(&String, &V)> {
    let mut entries: Vec<_> = table.iter().collect();
    entries.sort_by_key(|(name, _)| *name);
    entries
}

/// Those of `members` a command is for when it names no package: `default-members` when the
/// manifest `root` lists them, else its own package, else every one.
pub fn default_members<'a>(root: &Path, members: &'a [Member]) -> Result<Vec<&'a Member>> {
    let manifest = CargoToml::from_file(root)?;
    let root_dir = directory(root)?;
    let workspace = manifest.workspace.as_ref();
    let listed = workspace.map_or(&[][..], |workspace| &workspace.default_members);
    let in_dir = |dir: &Path| members.iter().find(|member| member.dir == dir);
    if listed.is_empty() {
        return Ok(match manifest.package {
            Some(_) => in_dir(&root_dir).into_iter().collect(),
            None => members.iter().collect(),
        });
    }
    let mut found: Vec<&Member> = Vec::new();
    for entry in listed {
        for dir in expand(&root_dir, entry)? {
            let member = in_dir(&normalize_lexically(&dir));
            found.extend(member.filter(|new| !found.iter().any(|old| old.dir == new.dir)));
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn package(dir: &Path, rest: &str) {
        let name = dir.file_name().unwrap().to_str().unwrap();
        fs::create_dir_all(dir).unwrap();
        let text = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n{rest}");
        fs::write(dir.join("Cargo.toml"), text).unwrap();
    }

    fn names<'a>(members: impl IntoIterator<Item = &'a Member>) -> Vec<&'a str> {
        members.into_iter().map(|m| m.name.as_str()).collect()
    }

    /// The order and the defaults are what `cargo metadata` 1.99 prints for the same files.
    #[test]
    fn members_come_in_cargos_order() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        let manifest = root.join("Cargo.toml");
        let defaults_with = |lines: &str| {
            package(
                &root,
                &format!(
                    "[dependencies]\nz = {{ path = \"z\" }}\nout = {{ path = \"../out\" }}\n\
                     left = {{ path = \"left\" }}\n\
                     [workspace]\nmembers = [\"b\", \"a*\"]\nexclude = [\"left\"]\n{lines}"
                ),
            );
            let members = members(&manifest).unwrap();
            assert_eq!(names(&members), ["b", "c", "a", "aa", "root", "z"]);
            names(default_members(&manifest, &members).unwrap())
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        package(&root.join("a"), "");
        package(&root.join("aa"), "");
        package(
            &root.join("b"),
            "[dev-dependencies]\nc = { path = \"../c\" }\n",
        );
        package(&root.join("c"), "[dependencies]\nb = { path = \"../b\" }\n");
        package(&root.join("z"), "");
        package(&root.join("left"), "");
        package(&temp.path().join("out"), "");
        assert_eq!(defaults_with(""), ["root"]);
        assert_eq!(defaults_with("default-members = [\"a*\"]"), ["a", "aa"]);
        assert_eq!(
            defaults_with("default-members = [\".\", \"b\"]"),
            ["root", "b"]
        );

        // Alone, a package is no workspace, whatever lies beside it.
        package(&root, "[dependencies]\nz = { path = \"z\" }\n");
        assert_eq!(names(&members(&manifest).unwrap()), ["root"]);
        // Without a package at the root every member is a default one.
        fs::write(&manifest, "[workspace]\nmembers = [\"b\"]\n").unwrap();
        let members = members(&manifest).unwrap();
        assert_eq!(names(&members), ["b", "c"]);
        assert_eq!(
            names(default_members(&manifest, &members).unwrap()),
            ["b", "c"]
        );
    }
}
