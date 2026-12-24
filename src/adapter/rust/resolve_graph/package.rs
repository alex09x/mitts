/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The dependencies and features of one version of a package, and what it needs from others with
//! some of its features on.

use super::super::sparse_index::SparseIndexEntry;
use super::Asked;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

pub(super) struct Dep {
    pub(super) asked: Asked,
    /// Equal dependencies of all packages share a number.
    pub(super) number: usize,
    /// The name it has in the manifest.
    pub(super) name: String,
    pub(super) optional: bool,
    pub(super) features: Vec<String>,
    pub(super) default_features: bool,
}

#[derive(Default)]
pub(super) struct Package {
    /// In the order of the index or the manifest, without those for development.
    pub(super) deps: Vec<Rc<Dep>>,
    pub(super) features: HashMap<String, Vec<String>>,
    /// A git or path package: a feature that it does not have is ignored.
    pub(super) is_local: bool,
}

/// What a package needs with a set of features.
#[derive(Default, Debug, PartialEq)]
pub(super) struct Needs<D> {
    /// The features that this turns on.
    pub(super) features: BTreeSet<String>,
    /// The dependencies, and the features to turn on in them.
    pub(super) deps: Vec<(D, BTreeSet<String>)>,
}

/// The features of an entry, with those that optional dependencies have without a `dep:` reference
/// to them.
pub(super) fn features_of(entry: &SparseIndexEntry) -> HashMap<String, Vec<String>> {
    // crates.io publishes them in two parts: `features2` holds the ones that use `dep:` or `?/`,
    // which older versions of Cargo could not read.
    let mut features = entry.features.clone();
    for (name, values) in &entry.features2 {
        let known = features.entry(name.clone()).or_default();
        known.extend(values.iter().cloned());
    }
    let named = features.values().flatten();
    let named = named.filter_map(|value| value.strip_prefix("dep:"));
    let hidden: HashSet<String> = named.map(str::to_string).collect();
    let deps = entry.deps.iter();
    for dep in deps.filter(|dep| dep.optional && dep.kind.as_deref() != Some("dev")) {
        if !hidden.contains(&dep.name) && !features.contains_key(&dep.name) {
            features.insert(dep.name.clone(), vec![format!("dep:{}", dep.name)]);
        }
    }
    features
}

impl Package {
    /// `Err` names a feature that the package does not have.
    pub(super) fn needs(
        &self,
        wanted: &[String],
        with_default: bool,
    ) -> Result<Needs<Rc<Dep>>, String> {
        let mut on: BTreeSet<String> = BTreeSet::new();
        let mut inside: HashMap<&str, BTreeSet<String>> = HashMap::new();
        let mut left: Vec<&str> = wanted.iter().map(String::as_str).collect();
        if with_default && self.features.contains_key("default") {
            left.push("default");
        }
        while let Some(feature) = left.pop() {
            let Some(values) = self.features.get(feature) else {
                if self.is_local {
                    continue;
                }
                return Err(feature.to_string());
            };
            if !on.insert(feature.to_string()) {
                continue;
            }
            for value in values {
                if let Some(dep) = value.strip_prefix("dep:") {
                    inside.entry(dep).or_default();
                } else if let Some((dep, feature)) = value.split_once('/') {
                    // `dep?/feat` is weak: a build leaves an inactive optional dependency out.
                    // Cargo's resolver, and so Cargo.lock, still has it with that feature, and
                    // `cargo --locked` rejects a lockfile without it. Whether the build uses it
                    // is decided by the feature graph.
                    let name = dep.trim_end_matches('?');
                    // Without `?` the feature that has the name of an optional dependency is on
                    // as well: zip's `bzip2-rs = ["bzip2/bzip2-sys"]` turns on its
                    // `bzip2 = ["bzip2/default"]`.
                    let is_optional = |d: &Rc<Dep>| d.name == name && d.optional;
                    let has_own = name == dep && self.deps.iter().any(is_optional);
                    if has_own && self.features.contains_key(name) {
                        left.push(name);
                    }
                    let features = inside.entry(name).or_default();
                    features.insert(feature.to_string());
                } else {
                    left.push(value);
                }
            }
        }
        let mut deps = Vec::new();
        for dep in &self.deps {
            let inside = inside.get(dep.name.as_str());
            if dep.optional && inside.is_none() {
                continue;
            }
            let mut features = inside.cloned().unwrap_or_default();
            features.extend(dep.features.iter().cloned());
            deps.push((dep.clone(), features));
        }
        Ok(Needs { features: on, deps })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(features: &[(&str, &[&str])], deps: &[(&str, bool)]) -> Package {
        let strings = |values: &[&str]| values.iter().map(|v| v.to_string()).collect();
        let dep = |(name, optional): &(&str, bool)| {
            Rc::new(Dep {
                asked: ((String::new(), name.to_string()), "1".into()),
                number: 0,
                name: name.to_string(),
                optional: *optional,
                features: vec!["own".into()],
                default_features: true,
            })
        };
        let features = features.iter();
        Package {
            deps: deps.iter().map(dep).collect(),
            features: features
                .map(|(name, values)| (name.to_string(), strings(values)))
                .collect(),
            is_local: false,
        }
    }

    fn needs(package: &Package, wanted: &[&str]) -> Result<(String, String), String> {
        let wanted: Vec<String> = wanted.iter().map(|w| w.to_string()).collect();
        let needs = package.needs(&wanted, true)?;
        let join = |set: BTreeSet<String>| set.into_iter().collect::<Vec<_>>().join("+");
        let deps = needs.deps.into_iter();
        let deps = deps.map(|(dep, features)| format!("{}:{}", dep.name, join(features)));
        Ok((join(needs.features), deps.collect::<Vec<_>>().join(" ")))
    }

    #[test]
    fn features_turn_on_dependencies_and_features_in_them() {
        let zip = package(
            &[
                ("default", &["fast"]),
                ("fast", &["always/fast"]),
                ("bzip2", &["dep:bzip2", "bzip2/default"]),
                ("bzip2-rs", &["bzip2/rs"]),
                ("weak", &["bzip2?/weak"]),
                ("named", &["dep:bzip2"]),
            ],
            &[("always", false), ("bzip2", true)],
        );
        let is = |on: &str, deps: &str| Ok((on.to_string(), deps.to_string()));
        assert_eq!(needs(&zip, &[]), is("default+fast", "always:fast+own"));
        assert_eq!(
            needs(&zip, &["bzip2-rs"]),
            is(
                "bzip2+bzip2-rs+default+fast",
                "always:fast+own bzip2:default+own+rs"
            )
        );
        assert_eq!(
            needs(&zip, &["weak"]),
            is("default+fast+weak", "always:fast+own bzip2:own+weak")
        );
        assert_eq!(
            needs(&zip, &["named"]),
            is("default+fast+named", "always:fast+own bzip2:own")
        );
        assert_eq!(needs(&zip, &["none"]), Err("none".into()));
    }

    #[test]
    fn an_optional_dependency_has_a_feature_unless_it_is_named_with_dep() {
        let entry = r#"{"name":"a","vers":"1.0.0","cksum":"","features":{"x":["dep:hidden"]},
            "features2":{"y":["x"]},"deps":[
            {"name":"hidden","req":"1","optional":true},{"name":"open","req":"1","optional":true},
            {"name":"tests","req":"1","optional":true,"kind":"dev"},{"name":"needed","req":"1"}]}"#;
        let features = features_of(&serde_json::from_str(entry).unwrap());
        let mut names: Vec<&str> = features.keys().map(String::as_str).collect();
        names.sort();
        assert_eq!(names, ["open", "x", "y"]);
        assert_eq!(features["open"], ["dep:open"]);
    }
}
