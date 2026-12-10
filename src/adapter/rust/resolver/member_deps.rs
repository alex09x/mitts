/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Dependency entries of the path packages (workspace members) in a lock being written.
//!
//! Cargo writes a dependency as "name" when one package of that name is in the lock and as
//! "name version" when several are. A lock with a bare name for a name several packages share
//! cannot be read back: the entry is ambiguous.

use super::CargoLockPackage;

/// One dependency of a path package, before the lock is complete.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct DepSpec {
    pub name: String,
    /// The version of a path package dependency.
    pub path_version: Option<String>,
    /// The version requirement of a registry dependency.
    pub req: Option<String>,
}

impl DepSpec {
    pub(crate) fn bare(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            path_version: None,
            req: None,
        }
    }

    pub(super) fn path(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            path_version: Some(version.into()),
            req: None,
        }
    }

    pub(crate) fn registry(name: impl Into<String>, req: Option<String>) -> Self {
        Self {
            name: name.into(),
            path_version: None,
            req,
        }
    }

    /// The entry as written in the lock; `packages_of_name` is how many packages of this name
    /// the lock holds.
    pub(super) fn lock_entry(
        &self,
        packages: &[CargoLockPackage],
        packages_of_name: usize,
    ) -> String {
        if packages_of_name <= 1 {
            return self.name.clone();
        }
        if let Some(version) = &self.path_version {
            return format!("{} {version}", self.name);
        }
        // A git dependency (and a registry one without a usable requirement) names the
        // only registry or git package of its name, if there is one.
        let Some(req) = self
            .req
            .as_deref()
            .and_then(|r| semver::VersionReq::parse(r).ok())
        else {
            return qualify_remote_entry(&self.name, packages);
        };
        // The newest registry or git version the requirement accepts, as the resolver picks.
        let chosen = packages
            .iter()
            .filter(|p| p.name == self.name && p.source.is_some())
            .filter_map(|p| {
                semver::Version::parse(&p.version)
                    .ok()
                    .filter(|v| req.matches(v))
            })
            .max();
        match chosen {
            Some(version) => format!("{} {version}", self.name),
            None => self.name.clone(),
        }
    }
}

/// A registry or git package's dependency entry once the path packages are in the lock.
/// The resolver wrote a bare name when only one registry or git package had it; a path
/// package of the same name (a crate whose dev-dependencies pull its own published
/// version, as aHash's do through hashbrown) makes that entry ambiguous. It becomes
/// "name version", and "name version (source)" when the path package has the same
/// version too, as Cargo writes it.
pub(super) fn qualify_remote_entry(entry: &str, packages: &[CargoLockPackage]) -> String {
    if entry.contains(' ') {
        return entry.to_string();
    }
    let mut remote = packages
        .iter()
        .filter(|p| p.name == entry && p.source.is_some());
    let (Some(target), None) = (remote.next(), remote.next()) else {
        return entry.to_string();
    };
    if packages.iter().filter(|p| p.name == entry).count() <= 1 {
        return entry.to_string();
    }
    let same_version = packages
        .iter()
        .filter(|p| p.name == entry && p.version == target.version)
        .count();
    match (&target.source, same_version > 1) {
        (Some(source), true) => format!(
            "{entry} {} ({})",
            target.version,
            super::super::dependency_check::source_without_precise(source)
        ),
        _ => format!("{entry} {}", target.version),
    }
}

/// Whether a dependency without `path` on `name` is taken by a path package of the lock
/// rather than resolved in a registry: only when a path package of that name has a version
/// the requirement accepts (or there is no usable requirement). walkdir-list depends on
/// `walkdir = { path = ".." }` (3.1.0) and on `walkdir2 = { package = "walkdir", version = "2" }`;
/// the second is the published 2.x, which Cargo locks next to the path package.
pub(super) fn path_package_takes(
    path_packages: &[(String, String)],
    name: &str,
    req: Option<&str>,
) -> bool {
    let req = req.and_then(|r| semver::VersionReq::parse(r).ok());
    path_packages.iter().any(|(n, version)| {
        n == name
            && match (&req, semver::Version::parse(version)) {
                (Some(req), Ok(version)) => req.matches(&version),
                _ => true,
            }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_registry_requirement_the_path_package_does_not_meet_goes_to_the_registry() {
        let local = [("walkdir".to_string(), "3.1.0".to_string())];
        assert!(!path_package_takes(&local, "walkdir", Some("2")));
        assert!(path_package_takes(&local, "walkdir", Some("3")));
        assert!(path_package_takes(&local, "walkdir", None));
        assert!(path_package_takes(&local, "walkdir", Some("*")));
        assert!(!path_package_takes(&local, "other", Some("1")));
    }

    #[test]
    fn a_registry_entry_shared_with_a_path_package_gets_its_version() {
        let packages = vec![
            package("ahash", "0.8.10", None),
            package("ahash", "0.8.16", Some(CRATES_IO)),
        ];
        assert_eq!(qualify_remote_entry("ahash", &packages), "ahash 0.8.16");
        assert_eq!(
            qualify_remote_entry("ahash 0.8.16", &packages),
            "ahash 0.8.16"
        );
        let alone = vec![package("ahash", "0.8.16", Some(CRATES_IO))];
        assert_eq!(qualify_remote_entry("ahash", &alone), "ahash");
    }

    #[test]
    fn a_path_package_depending_on_a_git_namesake_names_its_version() {
        let git = "git+https://example.com/petgraph?branch=0.8#be5a86e9";
        let packages = vec![
            package("petgraph", "0.9.0", None),
            package("petgraph", "0.8.3", Some(git)),
        ];
        assert_eq!(
            DepSpec::bare("petgraph").lock_entry(&packages, 2),
            "petgraph 0.8.3"
        );
    }

    #[test]
    fn the_same_version_as_a_path_package_adds_the_source() {
        let packages = vec![
            package("itoa", "1.0.19", None),
            package("itoa", "1.0.19", Some(CRATES_IO)),
        ];
        assert_eq!(
            qualify_remote_entry("itoa", &packages),
            format!("itoa 1.0.19 ({CRATES_IO})")
        );
    }

    const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

    fn package(name: &str, version: &str, source: Option<&str>) -> CargoLockPackage {
        CargoLockPackage {
            name: name.into(),
            version: version.into(),
            source: source.map(str::to_owned),
            checksum: None,
            dependencies: Vec::new(),
        }
    }

    fn syn_two_versions() -> Vec<CargoLockPackage> {
        vec![
            package("syn", "2.0.119", Some(CRATES_IO)),
            package("syn", "3.0.1", Some(CRATES_IO)),
        ]
    }

    #[test]
    fn a_name_held_once_stays_bare() {
        let packages = vec![package("quote", "1.0.40", Some(CRATES_IO))];
        let spec = DepSpec::registry("quote", Some("1.0.35".into()));
        assert_eq!(spec.lock_entry(&packages, 1), "quote");
    }

    #[test]
    fn a_registry_dependency_gets_the_version_its_requirement_picks() {
        let packages = syn_two_versions();
        let major_3 = DepSpec::registry("syn", Some("3".into()));
        assert_eq!(major_3.lock_entry(&packages, 2), "syn 3.0.1");
        let major_2 = DepSpec::registry("syn", Some("2.0.100".into()));
        assert_eq!(major_2.lock_entry(&packages, 2), "syn 2.0.119");
    }

    #[test]
    fn a_requirement_nothing_satisfies_or_none_keeps_the_bare_name() {
        let packages = syn_two_versions();
        assert_eq!(
            DepSpec::registry("syn", Some("9".into())).lock_entry(&packages, 2),
            "syn"
        );
        assert_eq!(
            DepSpec::registry("syn", None).lock_entry(&packages, 2),
            "syn"
        );
        assert_eq!(
            DepSpec::registry("syn", Some("not a requirement".into())).lock_entry(&packages, 2),
            "syn"
        );
    }

    #[test]
    fn a_path_dependency_carries_its_own_version() {
        let packages = vec![
            package("shim", "0.1.0", None),
            package("shim", "0.2.0", None),
        ];
        let spec = DepSpec::path("shim", "0.2.0");
        assert_eq!(spec.lock_entry(&packages, 2), "shim 0.2.0");
        assert_eq!(spec.lock_entry(&packages, 1), "shim");
    }

    #[test]
    fn a_path_package_of_the_same_name_is_not_a_registry_candidate() {
        let packages = vec![
            package("syn", "9.9.9", None),
            package("syn", "2.0.119", Some(CRATES_IO)),
        ];
        let spec = DepSpec::registry("syn", Some("*".into()));
        assert_eq!(spec.lock_entry(&packages, 2), "syn 2.0.119");
    }
}
