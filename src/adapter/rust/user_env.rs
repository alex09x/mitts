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
//! `DEFMT_LOG`. Its text does not say so, and it is noticed when rustc has compiled it.

use super::env_macro::scan_env_macros;
use super::types::{EnvMacroDiscovery, PlannedCompilationUnit};
use crate::core::build_env::{recorded, PACKAGE_VARS};
use anyhow::Result;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// In the key of a crate that may read some.
pub(crate) const KEY_FLAG: &str = "USER_ENV=1";
/// In the key of a crate that depends on one whose macros may read some. Before 0.6.11 nobody
/// noted what it had read, so nothing that was stored then is taken for it.
pub(crate) const MACROS_FLAG: &str = "USER_ENV_OF_MACROS=1";
/// `<number of Reads> <package>` for each package that was looked at.
const FILE: &str = "registry-crates";
const HEADER: &str = "mitts-user-env 2";

/// What the text of a package shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Reads {
    Nothing,
    /// It reads variables of the user.
    Itself,
    /// So may the crates that use its macros.
    InMacros,
}

#[derive(Default)]
struct Known {
    /// What is known of a package, and whether the file says it already.
    packages: BTreeMap<String, (Reads, bool)>,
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
        for (package, reads) in file().map(|file| saved(&file)).unwrap_or_default() {
            known.packages.insert(package, (reads, true));
        }
    }
    known
}

fn file() -> Option<PathBuf> {
    let root = super::toolchain_probes::cache_root()?;
    Some(root.join(super::env_macro_cache::ENV_MACROS_DIR).join(FILE))
}

fn saved(file: &Path) -> BTreeMap<String, Reads> {
    let text = fs::read_to_string(file).unwrap_or_default();
    let lines = text.strip_prefix(HEADER).unwrap_or_default().lines();
    let package = |line: &str| match line.split_once(' ')? {
        ("0", package) => Some((package.to_string(), Reads::Nothing)),
        ("1", package) => Some((package.to_string(), Reads::Itself)),
        ("2", package) => Some((package.to_string(), Reads::InMacros)),
        _ => None,
    };
    lines.filter_map(package).collect()
}

/// Whether `unit` is of a registry and may read variables that Mitts does not set.
pub(crate) fn reads(unit: &PlannedCompilationUnit) -> bool {
    look(unit) != Reads::Nothing
}

fn look(unit: &PlannedCompilationUnit) -> Reads {
    if super::unit_inputs::is_mutable_unit(unit) {
        return Reads::Nothing;
    }
    if let Some((reads, _)) = known().packages.get(&unit.package_id) {
        return *reads;
    }
    let reads = in_package(&super::key_flags::resolve_unit_pkg_dir(unit));
    let package = unit.package_id.clone();
    known().packages.insert(package, (reads, false));
    reads
}

/// The registry crates among `units` that depend on one whose macros may read a variable, by way
/// of others too: these may pass the macros on.
pub(crate) fn with_such_macros(units: &[PlannedCompilationUnit]) -> HashSet<String> {
    let found = super::key::parallel_map_chunks(units, look);
    let mut dependents: HashMap<&str, Vec<&PlannedCompilationUnit>> = HashMap::new();
    for unit in units {
        for dep in &unit.dependencies {
            dependents.entry(dep).or_default().push(unit);
        }
    }
    let of_macros = units.iter().zip(found);
    let of_macros = of_macros.filter(|(_, reads)| *reads == Reads::InMacros);
    let mut next: Vec<String> = of_macros.map(|(unit, _)| unit.unit_id()).collect();
    let mut with = HashSet::new();
    while let Some(id) = next.pop() {
        for unit in dependents.get(id.as_str()).into_iter().flatten() {
            if !super::unit_inputs::is_mutable_unit(unit) && with.insert(unit.unit_id()) {
                next.push(unit.unit_id());
            }
        }
    }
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
            .map(|(p, (reads, _))| (p.clone(), *reads)),
    );
    let mut text = HEADER.to_string();
    for (package, reads) in all.iter().filter(|(package, _)| !package.contains('\n')) {
        text += &format!("\n{} {package}", *reads as u8);
    }
    let new = file.with_extension(std::process::id().to_string());
    let _ = file.parent().map(fs::create_dir_all);
    if fs::write(&new, text).is_err() || fs::rename(&new, &file).is_err() {
        let _ = fs::remove_file(&new);
        return;
    }
    known.packages.values_mut().for_each(|known| known.1 = true);
}

fn in_package(dir: &Path) -> Reads {
    let manifest = fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
    let is_proc_macro = ["proc-macro", "proc_macro"].iter().any(|key| {
        let mut lines = manifest.lines().filter_map(|line| line.split_once('='));
        lines.any(|(name, value)| name.trim() == *key && value.trim() == "true")
    });
    in_dir(dir, true, is_proc_macro)
}

/// Looks for such macros, or some whose variable cannot be told, in the source files in `dir`.
fn in_dir(dir: &Path, is_root: bool, is_proc_macro: bool) -> Reads {
    let Ok(entries) = fs::read_dir(dir) else {
        return Reads::Nothing;
    };
    let found = entries.flatten().map(|entry| {
        let (path, name) = (entry.path(), entry.file_name());
        if path.is_dir() {
            // Not compiled in a dependency.
            let is_own = ["tests", "benches", "examples"]
                .iter()
                .any(|dir| name == *dir);
            return match is_root && is_own {
                true => Reads::Nothing,
                false => in_dir(&path, false, is_proc_macro),
            };
        }
        if path.extension().is_none_or(|extension| extension != "rs") {
            return Reads::Nothing;
        }
        let bytes = fs::read(&path).unwrap_or_default();
        let has = |word: &str| memchr::memmem::find(&bytes, word.as_bytes()).is_some();
        if !has("env") {
            return Reads::Nothing;
        }
        let text = String::from_utf8_lossy(&bytes);
        let reads = match std::panic::catch_unwind(|| scan_env_macros(&text)) {
            Ok(EnvMacroDiscovery::Tracked(names)) => names.iter().any(|name| !is_always_set(name)),
            Ok(EnvMacroDiscovery::UntrackedDynamic) | Err(_) => true,
        };
        match reads {
            false => Reads::Nothing,
            // The build script gives nothing to other crates.
            true if is_root && name == "build.rs" => Reads::Itself,
            true if is_proc_macro || has("macro_rules") => Reads::InMacros,
            true => Reads::Itself,
        }
    });
    found.max().unwrap_or(Reads::Nothing)
}

/// Whether every crate that reads the variable gets it from Mitts. The key has what it is taken
/// from. (`OUT_DIR` is for crates with a build script, others do not ask for it.)
fn is_always_set(name: &str) -> bool {
    let names = [
        "CARGO_CRATE_NAME",
        "CARGO_MANIFEST_DIR",
        "CARGO_MANIFEST_PATH",
        "OUT_DIR",
    ];
    names.contains(&name) || PACKAGE_VARS.contains(&name)
}

/// The variables that rustc read for a registry crate, compiled in `staging`, as inputs of its
/// result. Those that its build script has set are among them: whoever looks for the result knows
/// them too. A value from elsewhere, as a wrapper of rustc may set it, is not found again, and the
/// crate is compiled.
pub(crate) fn inputs(staging: &Path, has_script: bool) -> Result<Vec<(String, String)>> {
    let is_set = |name: &str| match name {
        "OUT_DIR" => has_script,
        name => is_always_set(name),
    };
    let mut inputs = Vec::new();
    for entry in fs::read_dir(staging)? {
        let path = entry?.path();
        let is_dep_info = path.extension().is_some_and(|extension| extension == "d");
        if !is_dep_info || super::unit_inputs::is_build_script_dep_info(&path) {
            continue;
        }
        let read = super::dep_info::parse_dep_info_full(&path, None)?.env_deps;
        for (name, value) in read.into_iter().filter(|(name, _)| !is_set(name)) {
            inputs.push((format!("env:{name}"), recorded(value.as_deref())));
        }
    }
    inputs.sort();
    inputs.dedup();
    Ok(inputs)
}

/// [`inputs`] were found although [`reads`] said no: a macro of another crate reads them.
pub(crate) fn learn(unit: &PlannedCompilationUnit) {
    let package = unit.package_id.clone();
    known().packages.insert(package, (Reads::Itself, false));
    save();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crate_is_looked_at_for_variables_of_the_user() {
        let temp = tempfile::tempdir().unwrap();
        let found = |file: &str, text: &str| {
            let path = temp.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            let found = in_package(temp.path());
            fs::remove_file(path).unwrap();
            found != Reads::Nothing
        };
        assert!(found("src/a.rs", "const A: &str = env!(\"DEFMT_LOG\");"));
        assert!(found("src/x/a.rs", "f(option_env!(\"CI\"))"));
        assert!(found("src/a.rs", "env!(concat!(\"A\", \"B\"))"));
        assert!(found("src/a.rs", "option_env!(\"CARGO_PKG_CUSTOM\")"));
        assert!(!found("src/a.rs", "env!(\"CARGO_PKG_VERSION\")"));
        assert!(!found(
            "src/a.rs",
            "include!(concat!(env!(\"OUT_DIR\"), \"/a.rs\"))"
        ));
        assert!(!found(
            "src/a.rs",
            "// env!(\"HOME\")\nstd::env::var(\"HOME\")"
        ));
        assert!(!found("tests/a.rs", "env!(\"HOME\")"));
        assert!(!found("src/a.txt", "env!(\"HOME\")"));
    }

    #[test]
    fn macros_may_be_used_in_other_crates() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("src")).unwrap();
        let write = |file: &str, text: &str| fs::write(temp.path().join(file), text).unwrap();
        let read = "option_env!(\"DEFMT_LOG\")";
        write("src/lib.rs", &format!("const A: Option<&str> = {read};"));
        write("Cargo.toml", "[lib]\nproc-macro = false\n");
        assert_eq!(in_package(temp.path()), Reads::Itself);
        write("Cargo.toml", "[lib]\nproc-macro = true\n");
        assert_eq!(in_package(temp.path()), Reads::InMacros);
        write("Cargo.toml", "[lib]\n");
        let macros = format!("macro_rules! a {{ () => {{ {read} }} }}");
        write("src/lib.rs", &macros);
        assert_eq!(in_package(temp.path()), Reads::InMacros);
        fs::rename(temp.path().join("src/lib.rs"), temp.path().join("build.rs")).unwrap();
        assert_eq!(in_package(temp.path()), Reads::Itself);
    }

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
            assert!(is_always_set(name) && env.contains_key(name), "{name}");
        }
        let is_known = |name: &&String| !name.starts_with("CARGO_PKG_") || is_always_set(name);
        assert!(env.keys().all(|name| is_known(&name)));
    }

    #[test]
    fn what_was_found_is_read_back() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join(FILE);
        let text = format!("{HEADER}\n1 registry+x#a b@1.0.0\n0 c@2.0.0\n2 d\n3 e\nbroken");
        fs::write(&file, text).unwrap();
        let packages = [
            ("c@2.0.0", Reads::Nothing),
            ("d", Reads::InMacros),
            ("registry+x#a b@1.0.0", Reads::Itself),
        ];
        let packages = packages.map(|(package, reads)| (package.to_string(), reads));
        assert_eq!(saved(&file), BTreeMap::from(packages));
        fs::write(&file, "mitts-user-env 1\n1 a").unwrap();
        assert!(saved(&file).is_empty());
    }
}
