/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::features::PackageFeatureContext;
use crate::adapter::rust::manifest::{CargoToml, TomlDependency};
use crate::adapter::rust::manifest_models::DependencyAliases;
pub use crate::adapter::rust::package_selection::{
    format_package_id, has_build_dep, is_any_optional_dep, is_implicit_feature, is_optional_dep,
    normalize_unit_id_without_source, optional_dep_sides, parse_dep_spec, parse_package_id_source,
};
use crate::adapter::rust::types::{RustAdapterError, RustBuildOptions};
use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::adapter::rust::dependency_check::semver_or_prefix_matches;

fn is_registry_source(s: &str) -> bool {
    s.starts_with("registry+") || s.starts_with("sparse+")
}

/// `patched`: the root manifest's `[patch]` replaces this package, so a registry
/// requirement is satisfied by a git or path package.
fn matches_toml_dep_hint(
    cand: &PackageFeatureContext,
    dep: &TomlDependency,
    patched: bool,
) -> bool {
    match dep {
        TomlDependency::Simple(req_str) => {
            semver_or_prefix_matches(req_str, cand.version)
                && (patched || cand.source.is_none_or(is_registry_source))
        }
        TomlDependency::Detailed(dt) => {
            let ver_ok = dt
                .version
                .as_deref()
                .is_none_or(|req_str| semver_or_prefix_matches(req_str, cand.version));
            let src_ok = if dt.path.is_some() {
                cand.source.is_none()
            } else if dt.git.is_some() {
                cand.source.is_some_and(|s| s.starts_with("git+"))
            } else {
                patched || cand.source.is_some_and(is_registry_source)
            };
            ver_ok && src_ok
        }
    }
}

type DepSpecEntry<'a> = (Option<&'a str>, Option<&'a str>);
/// A dependency's declarations: the package's own, then its build script's.
pub type ManifestDecls<'t> = (Vec<&'t TomlDependency>, Vec<&'t TomlDependency>);

pub struct FeatureGraphIndex<'a> {
    pub packages: &'a [PackageFeatureContext<'a>],
    pub explicit_target: Option<String>,
    pub start_dir: &'a Path,
    pub pkg_ids: Vec<String>,
    pub aliases_by_idx: Vec<DependencyAliases>,
    proc_macro_by_id: HashMap<String, bool>,
    candidates_by_norm: HashMap<String, Vec<usize>>,
    ctx_dep_specs: Vec<HashMap<String, Vec<DepSpecEntry<'a>>>>,
    cfg_incompat_cache: HashMap<(String, bool), bool>,
    /// Treat every `[target.'cfg(..)']` table as active: resolver 1 computes features
    /// through other platforms' dependencies too.
    pub every_platform: bool,
    /// Package names the root manifest's `[patch]` tables replace.
    patched: std::collections::HashSet<String>,
}

impl<'a> FeatureGraphIndex<'a> {
    pub fn build(packages: &'a [PackageFeatureContext<'a>], opt: &'a RustBuildOptions) -> Self {
        let explicit_target = crate::adapter::rust::key_flags::resolve_explicit_target(opt);
        let start_dir = opt.start_dir.as_deref().unwrap_or(Path::new("."));
        let mut pkg_ids = Vec::with_capacity(packages.len());
        let mut aliases_by_idx = Vec::with_capacity(packages.len());
        let mut proc_macro_by_id = HashMap::with_capacity(packages.len());
        let mut candidates_by_norm: HashMap<String, Vec<usize>> =
            HashMap::with_capacity(packages.len());
        let mut ctx_dep_specs = Vec::with_capacity(packages.len());

        for (idx, ctx) in packages.iter().enumerate() {
            let id = ctx.id();
            let norm_name = ctx.name.replace('-', "_");
            proc_macro_by_id
                .entry(id.clone())
                .or_insert_with(|| ctx.is_proc_macro());
            candidates_by_norm.entry(norm_name).or_default().push(idx);
            aliases_by_idx.push(ctx.toml.dependency_aliases());

            let mut dep_map: HashMap<String, Vec<DepSpecEntry<'a>>> =
                HashMap::with_capacity(ctx.dependencies.len());
            for s in ctx.dependencies {
                let (name, ver, src) = parse_dep_spec(s);
                let entry = dep_map.entry(name.replace('-', "_")).or_default();
                if !entry.contains(&(ver, src)) {
                    entry.push((ver, src));
                }
            }
            ctx_dep_specs.push(dep_map);
            pkg_ids.push(id);
        }

        Self {
            packages,
            explicit_target,
            start_dir,
            pkg_ids,
            aliases_by_idx,
            proc_macro_by_id,
            candidates_by_norm,
            ctx_dep_specs,
            cfg_incompat_cache: HashMap::new(),
            every_platform: false,
            // `[patch]` lives in the project's root manifest (the workspace root for a
            // member), never in the current directory: `--manifest-path` from elsewhere
            // used to read `<cwd>/Cargo.toml` and poison the manifest snapshot.
            patched: crate::adapter::rust::manifest::CargoToml::from_file(
                &crate::adapter::rust::compiler_resolve::find_workspace_root(
                    &opt.manifest_path
                        .clone()
                        .unwrap_or_else(|| start_dir.join("Cargo.toml")),
                )
                .join("Cargo.toml"),
            )
            .map(|t| {
                t.patch
                    .values()
                    .flat_map(|tbl| tbl.iter())
                    .map(|(n, d)| match d {
                        TomlDependency::Detailed(dd) => {
                            dd.package_name.clone().unwrap_or_else(|| n.clone())
                        }
                        _ => n.clone(),
                    })
                    .map(|n| n.replace('-', "_"))
                    .collect()
            })
            .unwrap_or_default(),
        }
    }

    fn resolve_single_spec(
        &self,
        pkg_idx: usize,
        dep_name: &str,
        req_ver: Option<&str>,
        req_src: Option<&str>,
        cand_indices: &[usize],
    ) -> Result<Option<usize>, RustAdapterError> {
        let idx = crate::adapter::rust::dependency_check::resolve_candidate_by_spec(
            cand_indices,
            |&i| {
                let p = &self.packages[i];
                (p.version, p.source)
            },
            req_ver,
            req_src,
            self.packages[pkg_idx].source,
            false,
            dep_name,
        )
        .map_err(RustAdapterError::MetadataFailed)?;
        Ok(idx.map(|i| cand_indices[i]))
    }

    pub fn resolve_dep_id_with_hint(
        &self,
        pkg_idx: usize,
        dep_name: &str,
        dep_hint: Option<&TomlDependency>,
    ) -> Result<Option<String>, RustAdapterError> {
        let aliases = &self.aliases_by_idx[pkg_idx];
        let real_name = match dep_hint {
            Some(TomlDependency::Detailed(d)) => d.package_name.as_deref().unwrap_or_else(|| {
                aliases
                    .alias_to_real
                    .get(dep_name)
                    .map(|s| s.as_str())
                    .unwrap_or(dep_name)
            }),
            _ => aliases
                .alias_to_real
                .get(dep_name)
                .map(|s| s.as_str())
                .unwrap_or(dep_name),
        };
        let clean = real_name.replace('-', "_");
        let Some(all_cands) = self.candidates_by_norm.get(&clean) else {
            return Ok(None);
        };
        if all_cands.is_empty() {
            return Ok(None);
        }
        // `-` and `_` are folded to match a manifest's spelling against the lockfile's, but
        // they are different packages when both exist: zed has the git `livekit-api` and its
        // member `livekit_api`. Packages spelled exactly as the dependency come first.
        let exact: Vec<usize> = all_cands
            .iter()
            .copied()
            .filter(|&i| self.packages[i].name == real_name)
            .collect();
        let cand_indices: &[usize] = if exact.is_empty() { all_cands } else { &exact };

        if let Some(specs) = self.ctx_dep_specs[pkg_idx].get(&clean) {
            if specs.len() == 1 {
                let (req_ver, req_src) = specs[0];
                return Ok(self
                    .resolve_single_spec(pkg_idx, real_name, req_ver, req_src, cand_indices)?
                    .map(|i| self.pkg_ids[i].clone()));
            }
            let mut resolved_cands = Vec::new();
            for &(req_ver, req_src) in specs {
                if let Some(i) =
                    self.resolve_single_spec(pkg_idx, real_name, req_ver, req_src, cand_indices)?
                {
                    if !resolved_cands.contains(&i) {
                        resolved_cands.push(i);
                    }
                }
            }
            if resolved_cands.is_empty() {
                return Ok(None);
            }
            if resolved_cands.len() == 1 {
                return Ok(Some(self.pkg_ids[resolved_cands[0]].clone()));
            }
            if let Some(hint) = dep_hint {
                let hinted: Vec<usize> = resolved_cands
                    .iter()
                    .copied()
                    .filter(|&i| {
                        matches_toml_dep_hint(
                            &self.packages[i],
                            hint,
                            self.patched.contains(&dep_name.replace('-', "_")),
                        )
                    })
                    .collect();
                // Several locked versions satisfy this declaration (ahash's `getrandom =
                // ">=0.3.1, <0.5"` next to its wasm32-only `getrandom = "0.4"`, issue 295):
                // Cargo locks the edge to the first matching entry of the package's lockfile
                // dependency list, which `specs` and so `resolved_cands` follow.
                if let Some(&first) = hinted.first() {
                    return Ok(Some(self.pkg_ids[first].clone()));
                }
            }
            return Err(RustAdapterError::MetadataFailed(format!(
                "Ambiguous dependency '{}' in package '{}' ({} matching packages)",
                real_name,
                self.pkg_ids[pkg_idx],
                resolved_cands.len()
            )));
        }

        // A package that is the only one of its folded name. One made unique by the spelling
        // preference goes through the checks below first (it may be an inactive optional
        // dependency the lockfile leaves out).
        if all_cands.len() == 1 {
            return Ok(Some(self.pkg_ids[cand_indices[0]].clone()));
        }
        if let Some(hint) = dep_hint {
            let hinted: Vec<usize> = cand_indices
                .iter()
                .copied()
                .filter(|&i| {
                    matches_toml_dep_hint(
                        &self.packages[i],
                        hint,
                        self.patched.contains(&dep_name.replace('-', "_")),
                    )
                })
                .collect();
            if hinted.len() == 1 {
                return Ok(Some(self.pkg_ids[hinted[0]].clone()));
            }
        }
        // The lockfile lists a package's active dependencies. An optional dependency whose
        // feature is off is absent from that list, so it is inactive here: skip it instead of
        // resolving it against every same-named package (for example two locked versions).
        let package = &self.packages[pkg_idx];
        if !package.dependencies.is_empty() && is_any_optional_dep(package.toml, real_name) {
            return Ok(None);
        }
        if cand_indices.len() == 1 {
            return Ok(Some(self.pkg_ids[cand_indices[0]].clone()));
        }
        Err(RustAdapterError::MetadataFailed(format!(
            "Ambiguous dependency '{}' in package '{}' ({} candidate packages and no lockfile disambiguation)",
            real_name,
            self.pkg_ids[pkg_idx],
            cand_indices.len()
        )))
    }

    pub fn is_dep_proc_macro_with_hint(
        &self,
        pkg_idx: usize,
        dep_name: &str,
        dep_hint: Option<&TomlDependency>,
    ) -> Result<bool, RustAdapterError> {
        Ok(self
            .resolve_dep_id_with_hint(pkg_idx, dep_name, dep_hint)?
            .and_then(|tid| self.proc_macro_by_id.get(&tid).copied())
            .unwrap_or(false))
    }

    pub fn is_target_incompat(
        &mut self,
        spec: &str,
        for_host: bool,
    ) -> Result<bool, RustAdapterError> {
        if self.every_platform {
            return Ok(false);
        }
        let key = (spec.to_string(), for_host);
        if let Some(&cached) = self.cfg_incompat_cache.get(&key) {
            return Ok(cached);
        }
        let res = crate::adapter::rust::target_filter::is_target_cfg_incompatible_with_target(
            spec,
            for_host,
            self.explicit_target.as_deref(),
            self.start_dir,
        )?;
        self.cfg_incompat_cache.insert(key, res);
        Ok(res)
    }

    /// Every declaration of dependency `name` active for this package, runtime and build ones
    /// together (see [`Self::split_manifest_dependencies`]).
    pub fn collect_manifest_dependencies_with_dev<'t>(
        &mut self,
        toml: &'t CargoToml,
        name: &str,
        include_dev: bool,
        is_host_ctx: bool,
    ) -> Result<Vec<&'t TomlDependency>, RustAdapterError> {
        let (mut runtime, build) =
            self.split_manifest_dependencies(toml, name, include_dev, is_host_ctx)?;
        runtime.extend(build);
        Ok(runtime)
    }

    /// The active declarations of dependency `name`, split into the package's own
    /// (`[dependencies]`, plus `[dev-dependencies]` when `include_dev`) and its build script's
    /// (`[build-dependencies]`). Platform tables of the package's own dependencies are matched
    /// against the host when the package itself is built for the host, as Cargo does.
    pub fn split_manifest_dependencies<'t>(
        &mut self,
        toml: &'t CargoToml,
        name: &str,
        include_dev: bool,
        is_host_ctx: bool,
    ) -> Result<ManifestDecls<'t>, RustAdapterError> {
        let norm = name.replace('-', "_");
        let get =
            |map: &'t HashMap<String, TomlDependency>| map.get(name).or_else(|| map.get(&norm));
        let mut runtime = Vec::new();
        let mut build = Vec::new();
        runtime.extend(get(&toml.dependencies));
        build.extend(get(&toml.build_dependencies));
        if include_dev {
            runtime.extend(get(&toml.dev_dependencies));
        }
        for (spec, t) in &toml.target {
            if !self.is_target_incompat(spec, is_host_ctx)? {
                runtime.extend(get(&t.dependencies));
                if include_dev {
                    runtime.extend(get(&t.dev_dependencies));
                }
            }
            if !self.is_target_incompat(spec, true)? {
                build.extend(get(&t.build_dependencies));
            }
        }
        Ok((runtime, build))
    }

    pub fn activate_dep_instance(
        &self,
        pkg_idx: usize,
        dep_name: &str,
        dep: &TomlDependency,
        active_packages: &mut HashSet<String>,
        requested: &mut HashMap<String, HashSet<String>>,
        changed: &mut bool,
    ) -> Result<(), RustAdapterError> {
        let (feats, default_feats) = match dep {
            TomlDependency::Simple(_) => (Vec::new(), true),
            TomlDependency::Detailed(d) => (
                d.features.clone().unwrap_or_default(),
                d.default_features.unwrap_or(true),
            ),
        };

        if let Some(target_id) = self.resolve_dep_id_with_hint(pkg_idx, dep_name, Some(dep))? {
            if active_packages.insert(target_id.clone()) {
                *changed = true;
            }
            let set = requested.entry(target_id).or_default();
            if default_feats && set.insert("default".to_string()) {
                *changed = true;
            }
            for f in feats {
                if set.insert(f) {
                    *changed = true;
                }
            }
        }
        Ok(())
    }

    pub fn activate_manifest_dep(
        &self,
        pkg_idx: usize,
        dep_name: &str,
        deps: &[&TomlDependency],
        active_packages: &mut HashSet<String>,
        requested: &mut HashMap<String, HashSet<String>>,
        changed: &mut bool,
    ) -> Result<(), RustAdapterError> {
        for d in deps {
            self.activate_dep_instance(pkg_idx, dep_name, d, active_packages, requested, changed)?;
        }
        Ok(())
    }
}

pub fn finalize_feature_map(
    packages: &[PackageFeatureContext],
    pkg_ids: &[String],
    mut requested: HashMap<String, HashSet<String>>,
    _active_packages: &HashSet<String>,
) -> HashMap<String, Vec<String>> {
    let mut result = HashMap::new();
    for (idx, ctx) in packages.iter().enumerate() {
        let id = &pkg_ids[idx];
        let feats = requested.remove(id).unwrap_or_default();
        let mut list: Vec<String> = Vec::new();
        for f in feats {
            if f.starts_with("dep:")
                || (f == "default" && !ctx.toml.features.contains_key("default"))
            {
                continue;
            }
            if ctx.toml.features.contains_key(&f)
                || (is_any_optional_dep(ctx.toml, &f) && is_implicit_feature(ctx.toml, &f))
            {
                list.push(f);
            }
        }
        list.sort();
        list.dedup();
        result.insert(id.clone(), list.clone());
        result.entry(ctx.name.to_string()).or_insert(list);
    }
    result
}
