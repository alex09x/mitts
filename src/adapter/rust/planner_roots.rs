/*
 * Mitts Build — selected workspace root packages
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::manifest::CargoToml;
use super::planner_units::is_library_kind;
use super::types::PlannedCompilationUnit;
use super::types::RustBuildOptions;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub(super) fn selected_roots(
    root: &CargoToml,
    members: &HashMap<String, (PathBuf, CargoToml)>,
    project_dir: &Path,
    opt: &RustBuildOptions,
) -> anyhow::Result<(HashSet<String>, bool)> {
    let has_all = opt
        .extra_args
        .iter()
        .any(|arg| arg == "--workspace" || arg == "--all");
    let virtual_workspace = root.workspace.is_some() && root.package.is_none();
    let defaults = super::workspace_members::default_dirs(root, project_dir)?;
    let is_default_member = |name: &str| match (&defaults, members.get(name)) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(entries), Some((dir, _))) => {
            let dir = super::planner_paths::normalize_lexically(dir);
            entries.iter().any(|dirs| dirs.contains(&dir))
        }
    };
    if defaults.is_some() && !members.keys().any(|name| is_default_member(name)) {
        let listed = root.workspace.as_ref().map(|w| &w.default_members);
        anyhow::bail!("No workspace members matched default-members: {listed:?}");
    }
    let requested: HashSet<&str> = opt.selected_package_names().collect();
    let mut names: HashSet<String> = members.keys().cloned().collect();
    if let Some(package) = &root.package {
        names.insert(package.name.clone());
    }
    names.extend(requested.iter().map(|name| (*name).to_string()));
    names.retain(|name| {
        if opt.exclude.iter().any(|excluded| excluded == name) {
            return false;
        }
        if !requested.is_empty() {
            return requested.contains(name.as_str());
        }
        // `default-members` may leave the root package out.
        (has_all && members.contains_key(name))
            || ((virtual_workspace || defaults.is_some()) && is_default_member(name))
            || (defaults.is_none()
                && root
                    .package
                    .as_ref()
                    .is_some_and(|package| package.name == *name))
    });
    Ok((names, has_all))
}

pub(super) fn root_ids(
    selected: &[(&super::lockfile::CargoLockPackage, bool)],
    names: &HashSet<String>,
    opt: &RustBuildOptions,
) -> anyhow::Result<HashSet<String>> {
    let explicit: HashSet<_> = opt.selected_package_names().collect();
    let mut roots = HashMap::new();
    // Prefer the workspace member over any transitive package with the same name.
    for member in [true, false] {
        for &(pkg, ws) in selected {
            let name = pkg.name.as_str();
            if member != ws || !names.contains(name) || (!ws && !explicit.contains(name)) {
                continue;
            }
            if let Some(v) = opt.requested_version(name) {
                if pkg.version != v && !pkg.version.starts_with(&format!("{v}.")) {
                    continue;
                }
            }
            match roots.get(name) {
                Some((true, _)) if !ws => continue,
                Some(_) => anyhow::bail!("package ID specification `{name}` is ambiguous"),
                None => {}
            }
            let id = super::features::format_package_id(name, &pkg.version, pkg.source.as_deref());
            roots.insert(name, (ws, id));
        }
    }
    Ok(roots.into_values().map(|(_, id)| id).collect())
}

pub fn prune_plan_root_units(
    units: &mut Vec<PlannedCompilationUnit>,
    opt: &RustBuildOptions,
    has_all_ws: bool,
) {
    let mut root_unit_ids = Vec::new();
    let selecting_examples = opt.all_examples || !opt.example_targets.is_empty();
    let has_test_sel = opt.all_tests || opt.selects_benches() || !opt.test_targets.is_empty();
    let is_test_mode = opt.mode == crate::adapter::rust::types::BuildMode::Test;
    let only_tests_sel = !is_test_mode
        && has_test_sel
        && !opt.lib_only
        && !opt.all_bins
        && opt.bin_targets.is_empty();
    // `test --lib` alone builds the library's unit tests and nothing else, as in Cargo. The
    // plain library and the binaries are no roots then: a selected target that links them
    // reaches them through its dependencies. Only while such a unit-test unit was planned;
    // a `test = false` library keeps the old roots instead of falling back to the workspace.
    let lib_tests_only = is_test_mode
        && opt.lib_only
        && !opt.doc_only
        && !opt.doctest_plan
        && !has_test_sel
        && !opt.all_bins
        && opt.bin_targets.is_empty()
        && !selecting_examples
        && units.iter().any(|t| {
            t.kind == "test"
                && units.iter().any(|l| {
                    l.package_id == t.package_id
                        && is_library_kind(&l.kind)
                        && l.src_path == t.src_path
                })
        });
    for u in units.iter() {
        let is_root_pkg = u.is_primary;
        if is_test_mode || has_test_sel {
            if opt.doc_only {
                if is_root_pkg && matches!(u.kind.as_str(), "test" | "custom-test" | "test-deps") {
                    root_unit_ids.extend(u.dependencies.clone());
                }
            } else if u.kind == "test-deps" {
                if !opt.lib_only {
                    root_unit_ids.extend(u.dependencies.clone());
                }
            } else if u.kind == "test" || u.kind == "custom-test" {
                root_unit_ids.push(u.unit_id());
            }
        }
        let bin_matches = !opt.doc_only
            && !only_tests_sel
            && !lib_tests_only
            && if opt.bin_targets.is_empty() {
                (!selecting_examples || opt.all_bins)
                    && (is_test_mode || (opt.all_bins || !opt.lib_only))
            } else {
                opt.bin_targets.iter().any(|b| {
                    b == &u.target_name || b.replace('-', "_") == u.target_name.replace('-', "_")
                })
            };
        let lib_matches = if opt.for_one_target && selecting_examples {
            opt.lib_only
        } else {
            selecting_examples
                || (!only_tests_sel
                    && !lib_tests_only
                    && (is_test_mode
                        || opt.lib_only
                        || (opt.bin_targets.is_empty() && !opt.all_bins)))
        };
        let example_matches = u.kind == "example"
            && ((selecting_examples
                && (opt.all_examples
                    || opt
                        .example_targets
                        .iter()
                        .any(|name| name == &u.target_name)))
                || super::test_selection::builds_examples_by_default(opt));
        let kind_matches = ((is_library_kind(&u.kind) || u.kind == "proc-macro") && lib_matches)
            || (u.kind == "bin" && bin_matches)
            || example_matches;
        let is_primary_or_ws = (is_root_pkg && kind_matches)
            || (has_all_ws
                && u.is_workspace
                && kind_matches
                && !opt.exclude.iter().any(|ex| ex == &u.package_name));
        if is_primary_or_ws {
            root_unit_ids.push(u.unit_id());
        }
    }
    // `--examples` / `--benches` (and their named forms) that select nothing are a no-op,
    // as in Cargo; only a selection without such a filter falls back to the workspace.
    let group_filter = (opt.all_examples || opt.all_benches)
        && !opt.lib_only
        && !opt.all_bins
        && !opt.all_tests
        && opt.bin_targets.is_empty()
        && opt.test_targets.is_empty()
        && opt.example_targets.is_empty()
        && opt.bench_targets.is_empty();
    // The library is a root of `--examples` too (examples link it), so "nothing matched"
    // means no example or bench unit was planned, not an empty root list.
    let group_matched = units.iter().any(|u| {
        (opt.all_examples && u.kind == "example")
            || (opt.all_benches && matches!(u.kind.as_str(), "test" | "custom-test"))
    });
    if group_filter && !group_matched {
        let filter = if opt.all_examples {
            "examples"
        } else {
            "benches"
        };
        eprintln!(
            "warning: target filter `{filter}` specified, but no targets matched; this is a no-op"
        );
        units.clear();
        return;
    } else if root_unit_ids.is_empty() {
        root_unit_ids.extend(
            units
                .iter()
                .filter(|u| u.is_workspace && !opt.exclude.iter().any(|ex| ex == &u.package_name))
                .map(|u| u.unit_id()),
        );
    }
    if opt.doc_only {
        units.retain(|u| u.kind != "test" && u.kind != "custom-test" && u.kind != "test-deps");
    } else {
        units.retain(|u| u.kind != "test-deps");
    }
    if opt.for_one_target {
        for unit in units.iter_mut() {
            unit.only_linked = !root_unit_ids.contains(&unit.unit_id());
        }
    }
    super::planner_deps::prune_unreachable_units(units, &root_unit_ids);
}

/// `mitts rustc` passes its extra arguments to one target, which has to be told from the
/// others.
pub(crate) fn check_one_target(
    units: &[PlannedCompilationUnit],
    opt: &RustBuildOptions,
) -> anyhow::Result<()> {
    if !opt.for_one_target || (opt.extra_args.is_empty() && opt.crate_types.is_empty()) {
        return Ok(());
    }
    let selected: Vec<_> = units
        .iter()
        .filter(|u| u.is_primary && !u.only_linked)
        .collect();
    let (what, example) = if opt.crate_types.is_empty() {
        ("extra arguments to `rustc`", "--bin NAME")
    } else {
        ("crate types to rustc", "--example")
    };
    if selected.len() != 1 {
        anyhow::bail!(
            "{what} can only be passed to one target, consider filtering\n\
             the package by passing, e.g., `--lib` or `{example}` to specify a single target"
        );
    }
    let is_library = |kind: &str| is_library_kind(kind) || kind == "proc-macro";
    if !opt.crate_types.is_empty() && !is_library(&selected[0].kind) {
        anyhow::bail!("crate types can only be specified for libraries");
    }
    Ok(())
}
