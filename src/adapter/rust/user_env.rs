/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Variables of the user that a registry crate reads with `env!` or `option_env!` (issue 436),
//! as `const-random-macro` does with `CONST_RANDOM_SEED`.
//!
//! The sources of such a crate are not looked at in a build: its checksum stands for them, and
//! rustc says only afterwards which variables it has read. About one crate in thirty reads one.
//! Which crates may do so is found once and kept in the cache. The key of those has a mark, and
//! what they read is checked like the files that a crate of the project includes
//! (`ActionManifest`). For all others nothing changes and nothing more is read.
//!
//! A crate can also get such a macro from another one, as each that logs with `defmt` reads
//! `DEFMT_LOG`, or from a file that it includes. Its sources do not say so, and it is noticed when
//! rustc has compiled it.

use super::types::PlannedCompilationUnit;
use crate::core::build_env::{recorded, PACKAGE_VARS};
use anyhow::Result;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

mod package;
use package::Found;

/// In the key of a crate that may read some.
pub(crate) const KEY_FLAG: &str = "USER_ENV=1";
/// In the key of a crate that may read some although its sources do not say so. Before 0.6.11
/// nobody noted what it had read, so nothing that was stored then is taken for it.
pub(crate) const UNSEEN_FLAG: &str = "USER_ENV_UNSEEN=1";
/// `<number of Found> <package>` for each package that was looked at.
const FILE: &str = "registry-crates";
const HEADER: &str = "mitts-user-env 3";

#[derive(Default)]
struct Known {
    /// What is known of a package, and whether the file says it already.
    packages: BTreeMap<String, (Found, bool)>,
    is_loaded: bool,
}

static KNOWN: Mutex<Known> = Mutex::new(Known {
    packages: BTreeMap::new(),
    is_loaded: false,
});

fn known() -> MutexGuard<'static, Known> {
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if !known.is_loaded {
        known.is_loaded = true;
        for (package, found) in file().map(|file| saved(&file)).unwrap_or_default() {
            known.packages.insert(package, (found, true));
        }
    }
    known
}

fn file() -> Option<PathBuf> {
    let root = super::toolchain_probes::cache_root()?;
    Some(root.join(super::env_macro_cache::ENV_MACROS_DIR).join(FILE))
}

fn saved(file: &Path) -> BTreeMap<String, Found> {
    let text = fs::read_to_string(file).unwrap_or_default();
    let lines = text.strip_prefix(HEADER).unwrap_or_default().lines();
    let package = |line: &str| {
        let (number, package) = line.split_once(' ')?;
        Some((package.to_string(), Found::from_number(number)?))
    };
    lines.filter_map(package).collect()
}

/// Whether `unit` is of a registry and may read variables that Mitts does not set.
pub(crate) fn reads(unit: &PlannedCompilationUnit) -> bool {
    look(unit).reads
}

fn look(unit: &PlannedCompilationUnit) -> Found {
    if super::unit_inputs::is_mutable_unit(unit) {
        return Found::default();
    }
    if let Some((found, _)) = known().packages.get(&unit.package_id) {
        return *found;
    }
    let has_script = super::unit_env::unit_has_build_script(unit);
    let found = package::look(&super::key_flags::resolve_unit_pkg_dir(unit), has_script);
    let package = unit.package_id.clone();
    known().packages.insert(package, (found, false));
    found
}

/// The registry crates among `units` that may read a variable although their sources do not say
/// so: something in the package looks like it, or they depend on a crate whose macros may do it,
/// by way of others too, which may pass the macros on.
pub(crate) fn unseen(units: &[PlannedCompilationUnit]) -> HashSet<String> {
    let found = super::key::parallel_map_chunks(units, look);
    // Whether for the host or not: it is the same text.
    let crate_of = |id: &str| id.strip_suffix(":host").unwrap_or(id).to_string();
    let mut dependents: HashMap<String, Vec<&PlannedCompilationUnit>> = HashMap::new();
    for unit in units {
        for dep in &unit.dependencies {
            dependents.entry(crate_of(dep)).or_default().push(unit);
        }
    }
    let of = |is: fn(&Found) -> bool| {
        let units = units.iter().zip(&found).filter(move |(_, found)| is(found));
        units.map(|(unit, _)| unit.unit_id())
    };
    let mut next: Vec<String> = of(|found| found.in_macros).collect();
    let mut with = HashSet::new();
    while let Some(id) = next.pop() {
        for unit in dependents.get(&crate_of(&id)).into_iter().flatten() {
            if !super::unit_inputs::is_mutable_unit(unit) && with.insert(unit.unit_id()) {
                next.push(unit.unit_id());
            }
        }
    }
    with.extend(of(|found| found.may_read && !found.reads));
    with
}

/// Writes down what [`reads`] has found in this process.
pub(crate) fn save() {
    let mut known = known();
    let Some(file) = file().filter(|_| known.packages.values().any(|(_, is_saved)| !is_saved))
    else {
        return;
    };
    // Another process may have added some.
    let mut all = saved(&file);
    all.extend(
        known
            .packages
            .iter()
            .map(|(package, (found, _))| (package.clone(), *found)),
    );
    let mut text = HEADER.to_string();
    for (package, found) in all.iter().filter(|(package, _)| !package.contains('\n')) {
        text += &format!("\n{} {package}", found.number());
    }
    let new = file.with_extension(std::process::id().to_string());
    let _ = file.parent().map(fs::create_dir_all);
    if fs::write(&new, text).is_err() || fs::rename(&new, &file).is_err() {
        let _ = fs::remove_file(&new);
        return;
    }
    known.packages.values_mut().for_each(|known| known.1 = true);
}

/// Whether every crate that reads the variable gets it from Mitts. The key has what it is taken
/// from. A crate without a build script gets `OUT_DIR` as it is, as with Cargo.
fn is_set(name: &str, has_script: bool) -> bool {
    let names = [
        "CARGO_CRATE_NAME",
        "CARGO_MANIFEST_DIR",
        "CARGO_MANIFEST_PATH",
    ];
    match name {
        "OUT_DIR" => has_script,
        name => names.contains(&name) || PACKAGE_VARS.contains(&name),
    }
}

/// The variables that rustc read for a registry crate, compiled in `staging`, as inputs of its
/// result. Those that its build script has set are among them: whoever looks for the result knows
/// them too. A value from elsewhere, as a wrapper of rustc may set it, is not found again, and the
/// crate is compiled.
pub(crate) fn inputs(staging: &Path, has_script: bool) -> Result<Vec<(String, String)>> {
    let mut inputs = Vec::new();
    let mut is_told = false;
    for entry in fs::read_dir(staging)? {
        let path = entry?.path();
        let is_dep_info = path.extension().is_some_and(|extension| extension == "d");
        if !is_dep_info || super::unit_inputs::is_build_script_dep_info(&path, has_script) {
            continue;
        }
        is_told = true;
        let read = super::dep_info::parse_dep_info_full(&path, None)?.env_deps;
        for (name, value) in read
            .into_iter()
            .filter(|(name, _)| !is_set(name, has_script))
        {
            inputs.push((format!("env:{name}"), recorded(value.as_deref())));
        }
    }
    if !is_told {
        anyhow::bail!("No .d dep-info found in {staging:?}");
    }
    inputs.sort();
    inputs.dedup();
    Ok(inputs)
}

/// [`inputs`] were found although [`reads`] said no.
pub(crate) fn learn(unit: &PlannedCompilationUnit) {
    let found = Found {
        reads: true,
        ..look(unit)
    };
    let package = unit.package_id.clone();
    known().packages.insert(package, (found, false));
    save();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_always_set_is_set() {
        let temp = tempfile::tempdir().unwrap();
        let manifest_path = temp.path().join("Cargo.toml");
        fs::write(&manifest_path, "[package]\nname = \"a\"\n").unwrap();
        let unit = PlannedCompilationUnit {
            manifest_path,
            ..Default::default()
        };
        let env = crate::adapter::rust::unit_env::compute_unit_rustc_env(&unit, None, None);
        for name in PACKAGE_VARS {
            assert!(is_set(name, false) && env.contains_key(name), "{name}");
        }
        let is_known = |name: &&String| !name.starts_with("CARGO_PKG_") || is_set(name, false);
        assert!(env.keys().all(|name| is_known(&name)));
    }

    #[test]
    fn what_was_found_is_read_back() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join(FILE);
        let text = format!("{HEADER}\n1 registry+x#a b@1.0.0\n0 c@2.0.0\n6 d\n8 e\nbroken");
        fs::write(&file, text).unwrap();
        let packages = [("c@2.0.0", 0), ("d", 6), ("registry+x#a b@1.0.0", 1)];
        let packages = packages.map(|(package, number)| {
            let found = Found::from_number(&number.to_string());
            (package.to_string(), found.unwrap())
        });
        assert_eq!(saved(&file), BTreeMap::from(packages));
        fs::write(&file, "mitts-user-env 2\n1 a").unwrap();
        assert!(saved(&file).is_empty());
    }
}
