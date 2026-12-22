/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::lockfile::{CargoLock, CargoLockPackage};
use super::manifest::{CargoToml, TomlDependency};
use super::registry_config::{EffectiveSource, RegistryConfig, CRATES_IO_LOCK_SOURCE};
use super::sparse_index::{SparseIndexClient, SparseIndexEntry};
use super::vendor_source::VendorDir;
use anyhow::{bail, Context, Result};
use semver::{Version, VersionReq};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
pub mod manifest_extract;
pub use manifest_extract::{extract_dependencies_with_reqs, extract_root_package};
pub(crate) mod member_deps;
mod path_packages;
use member_deps::DepSpec;
use std::sync::{Arc, Mutex};

/// A package's dependency entries before qualification (see [`DepSpec`]).
type DepSpecs = Vec<DepSpec>;

#[derive(Debug, Clone)]
pub struct ManifestDirectDep {
    pub name: String,
    pub req: String,
    /// Lock source id of the registry the requirement is resolved against.
    pub source: String,
    /// Features the requester turns on, plus the package's `default` unless opted out.
    pub features: Vec<String>,
    pub default_features: bool,
}

impl ManifestDirectDep {
    pub fn crates_io(name: impl Into<String>, req: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            req: req.into(),
            source: CRATES_IO_LOCK_SOURCE.to_string(),
            features: Vec::new(),
            default_features: true,
        }
    }
}

/// Where one registry's index entries come from.
pub(crate) enum IndexSource {
    Sparse(Arc<SparseIndexClient>),
    Vendor(Arc<VendorDir>),
}

impl IndexSource {
    pub(crate) fn versions(&self, name: &str, offline: bool) -> Result<Vec<SparseIndexEntry>> {
        match self {
            IndexSource::Sparse(c) => c.fetch_crate_versions(name, offline),
            IndexSource::Vendor(v) => Ok(v.entries(name)),
        }
    }
}

/// The Rust version new lock entries should support (`resolver.incompatible-rust-versions`
/// = `fallback`, explicit or from resolver "3"); `None` with `allow` or
/// `--ignore-rust-version`.
fn rust_limit_for(manifest_path: &Path, dir: &Path) -> Result<Option<(u64, u64, u64)>> {
    if super::rust_version::is_ignored() {
        return Ok(None);
    }
    let Ok(toml) = CargoToml::from_file(manifest_path) else {
        return Ok(None);
    };
    // Cargo reads its configuration from where it was started (`-C` already moved there),
    // not from the manifest's directory.
    let cwd = std::env::current_dir().unwrap_or_else(|_| dir.to_path_buf());
    let configured = super::cargo_config_value::get(&cwd, "resolver.incompatible-rust-versions")?
        .map(|v| v.as_str().map(str::to_string))
        .transpose()?;
    let resolver = toml
        .workspace
        .as_ref()
        .and_then(|w| w.resolver.clone())
        .or_else(|| toml.package.as_ref().and_then(|p| p.resolver.clone()));
    let edition = toml.package.as_ref().and_then(|p| p.edition.clone());
    let versions = workspace_rust_versions(dir, &toml);
    let refs: Vec<&str> = versions.iter().map(String::as_str).collect();
    super::rust_version::resolver_limit(
        configured.as_deref(),
        resolver.as_deref(),
        edition.as_deref(),
        &refs,
        || {
            super::RustAdapter::detect_toolchain()
                .ok()
                .map(|t| t.version)
        },
    )
}

/// The `rust-version` of every workspace member: the root package, the listed members,
/// and, as Cargo counts them, path dependencies inside the workspace root that `exclude`
/// does not name.
fn workspace_rust_versions(root: &Path, toml: &CargoToml) -> Vec<String> {
    let root = &super::planner_paths::normalize_lexically(root);
    let mut out: Vec<String> = toml
        .package
        .as_ref()
        .and_then(|p| p.rust_version.clone())
        .into_iter()
        .collect();
    let Some(workspace) = &toml.workspace else {
        return out;
    };
    let mut queue: Vec<PathBuf> = vec![root.to_path_buf()];
    queue.extend(
        toml.discover_workspace_members(root)
            .unwrap_or_default()
            .into_iter()
            .map(|(_, dir)| dir),
    );
    let mut seen: HashSet<PathBuf> = HashSet::new();
    while let Some(dir) = queue.pop() {
        let dir = super::planner_paths::normalize_lexically(&dir);
        if !seen.insert(dir.clone()) {
            continue;
        }
        let Ok(member) = CargoToml::from_file(&dir.join("Cargo.toml")) else {
            continue;
        };
        if dir != *root {
            if let Some(rv) = member.package.as_ref().and_then(|p| p.rust_version.clone()) {
                out.push(rv);
            }
        }
        let mut tables = vec![
            &member.dependencies,
            &member.build_dependencies,
            &member.dev_dependencies,
        ];
        for spec in member.target.values() {
            tables.extend([
                &spec.dependencies,
                &spec.build_dependencies,
                &spec.dev_dependencies,
            ]);
        }
        for table in tables {
            for dep in table.values() {
                let TomlDependency::Detailed(d) = dep else {
                    continue;
                };
                let Some(path) = &d.path else {
                    continue;
                };
                let target = super::planner_paths::normalize_lexically(&dir.join(path));
                let Ok(rel) = target.strip_prefix(root) else {
                    continue;
                };
                // Cargo's `is_excluded`: under an `exclude` path, not under a `members` one.
                if !super::workspace_glob::excluded(&workspace.exclude, &workspace.members, rel) {
                    queue.push(target);
                }
            }
        }
    }
    out
}

/// Standalone native dependency resolver evaluating crates.io sparse index.
pub struct NativeResolver {
    index_client: Arc<SparseIndexClient>,
    /// Cache root whose `git/` holds the mirrors used to resolve git dependencies.
    pub(crate) cache_dir: Option<std::path::PathBuf>,
    /// `[registries]` and `[source]` of the project being resolved.
    pub(crate) config: Mutex<RegistryConfig>,
    sources: Mutex<HashMap<String, Arc<IndexSource>>>,
    /// `[patch]` of the root manifest being resolved.
    pub(crate) patches: Mutex<super::patch_resolve::PatchSet>,
    /// Versions the existing Cargo.lock pins, by `(source, name)`: kept whenever they still
    /// satisfy every requirement, as Cargo does when it updates a lock.
    pub(crate) preferred: Mutex<HashMap<(String, String), Vec<String>>>,
    /// Commits the existing Cargo.lock pins for git dependencies, by unpinned lock source
    /// (`git+<url>?branch=<b>`): used instead of asking the remote, as Cargo does (#330).
    pub(crate) git_pins: Mutex<HashMap<String, String>>,
    /// `resolver.incompatible-rust-versions = "fallback"`: the Rust version new picks
    /// should support. `None`: any version (`allow`).
    pub(crate) rust_limit: Mutex<Option<(u64, u64, u64)>>,
    /// Packages (by name) whose pick the limit changed in the last resolution.
    pub(crate) rust_affected: Mutex<Vec<String>>,
    /// Packages the limit does not apply to in this attempt.
    pub(crate) rust_relaxed: Mutex<HashSet<String>>,
    /// The limit applies to no package in this attempt (it is still evaluated, to record
    /// the packages it would change).
    pub(crate) rust_relax_all: Mutex<bool>,
}

impl NativeResolver {
    /// Creates a new NativeResolver backed by the index cache under the default cache root.
    pub fn new() -> Result<Self> {
        Self::for_cache_dir(None)
    }

    /// Resolver whose index cache lives under `cache_dir`, or under the default cache
    /// root when `None`.
    pub fn for_cache_dir(cache_dir: Option<&Path>) -> Result<Self> {
        Ok(Self {
            index_client: Arc::new(SparseIndexClient::for_cache_dir(cache_dir)?),
            cache_dir: cache_dir.map(Path::to_path_buf),
            config: Mutex::new(RegistryConfig::default()),
            sources: Mutex::new(HashMap::new()),
            patches: Mutex::new(Default::default()),
            preferred: Mutex::new(HashMap::new()),
            git_pins: Mutex::new(HashMap::new()),
            rust_limit: Mutex::new(None),
            rust_affected: Mutex::new(Vec::new()),
            rust_relaxed: Mutex::new(HashSet::new()),
            rust_relax_all: Mutex::new(false),
        })
    }

    /// Custom index client for tests or isolated environments.
    pub fn with_client(index_client: SparseIndexClient) -> Self {
        Self {
            index_client: Arc::new(index_client),
            cache_dir: None,
            config: Mutex::new(RegistryConfig::default()),
            sources: Mutex::new(HashMap::new()),
            patches: Mutex::new(Default::default()),
            preferred: Mutex::new(HashMap::new()),
            git_pins: Mutex::new(HashMap::new()),
            rust_limit: Mutex::new(None),
            rust_affected: Mutex::new(Vec::new()),
            rust_relaxed: Mutex::new(HashSet::new()),
            rust_relax_all: Mutex::new(false),
        }
    }

    /// Keeps the registry versions `lock` pins wherever they still satisfy the manifests:
    /// an update then only adds what is new, instead of moving unrelated packages.
    pub fn prefer_locked(self, lock: &CargoLock) -> Self {
        let mut preferred = self.preferred.lock().unwrap();
        for pkg in &lock.packages {
            if let Some(source) = pkg.source.as_deref().filter(|s| !s.starts_with("git+")) {
                preferred
                    .entry((source.to_string(), pkg.name.clone()))
                    .or_default()
                    .push(pkg.version.clone());
            }
        }
        drop(preferred);
        self
    }

    /// Keeps the commits `lock` pins for git dependencies: a build that resolves the graph
    /// again (a feature needs a package the lock lacks, a manifest changed) uses them instead
    /// of asking the remote for a branch or `HEAD`, as Cargo does (#330). Not for `update`,
    /// which moves git sources on purpose.
    pub fn keep_git_revisions(self, lock: &CargoLock) -> Self {
        let mut git_pins = self.git_pins.lock().unwrap();
        for source in lock.packages.iter().filter_map(|p| p.source.as_deref()) {
            if let Some(git) = super::git_source::GitSource::parse(source) {
                git_pins.insert(git.unpinned(), git.precise);
            }
        }
        drop(git_pins);
        self
    }

    /// `update --precise`: `name` at exactly `version` from every registry source, in place
    /// of any version the lock pinned for it.
    pub fn prefer_version(self, name: &str, version: &str) -> Self {
        let mut preferred = self.preferred.lock().unwrap();
        let mut sources: Vec<String> = preferred
            .keys()
            .filter(|(_, n)| n == name)
            .map(|(s, _)| s.clone())
            .collect();
        if sources.is_empty() {
            sources.push("registry+https://github.com/rust-lang/crates.io-index".to_string());
        }
        preferred.retain(|(_, n), _| n != name);
        for source in sources {
            preferred.insert((source, name.to_string()), vec![version.to_string()]);
        }
        drop(preferred);
        self
    }

    /// Every published version of `name` in `registry` (crates.io when `None`), with the
    /// project's `[registries]`, mirrors and vendor directories applied.
    pub fn registry_versions(
        &self,
        project_dir: &Path,
        registry: Option<&str>,
        name: &str,
        offline: bool,
    ) -> Result<Vec<super::sparse_index::SparseIndexEntry>> {
        let config = RegistryConfig::load(project_dir)?;
        let lock_source = config.lock_source_for_registry(registry)?;
        *self.config.lock().unwrap() = config;
        self.sources.lock().unwrap().clear();
        self.source_for(&lock_source)?.versions(name, offline)
    }

    /// The same for a registry named by its lock source id (an `--index` URL).
    pub fn registry_versions_at(
        &self,
        project_dir: &Path,
        lock_source: &str,
        name: &str,
        offline: bool,
    ) -> Result<Vec<super::sparse_index::SparseIndexEntry>> {
        let config = RegistryConfig::load(project_dir)?;
        *self.config.lock().unwrap() = config;
        self.sources.lock().unwrap().clear();
        self.source_for(lock_source)?.versions(name, offline)
    }

    /// Uses `[registries]`, mirrors and vendor directories from this config.
    pub fn with_registry_config(self, config: RegistryConfig) -> Self {
        *self.config.lock().unwrap() = config;
        self.sources.lock().unwrap().clear();
        self
    }

    /// The index to query for a lock source, after `[source]` replacement.
    pub(crate) fn source_for(&self, lock_source: &str) -> Result<Arc<IndexSource>> {
        if let Some(found) = self.sources.lock().unwrap().get(lock_source) {
            return Ok(found.clone());
        }
        let effective = self.config.lock().unwrap().effective_source(lock_source)?;
        let source = match effective {
            EffectiveSource::CratesIo => IndexSource::Sparse(self.index_client.clone()),
            EffectiveSource::Sparse { index_url, token } => IndexSource::Sparse(Arc::new(
                SparseIndexClient::for_index(self.cache_dir.as_deref(), &index_url, token)?,
            )),
            EffectiveSource::GitIndex { url, token } => IndexSource::Sparse(Arc::new(
                SparseIndexClient::for_git_index(self.cache_dir.as_deref(), &url, token)?,
            )),
            EffectiveSource::LocalRegistry(root) => {
                IndexSource::Sparse(Arc::new(SparseIndexClient::for_local_registry(&root)?))
            }
            EffectiveSource::Directory(dir) => IndexSource::Vendor(VendorDir::open(&dir)?),
            EffectiveSource::Git => bail!("{lock_source} is not a registry"),
        };
        let source = Arc::new(source);
        self.sources
            .lock()
            .unwrap()
            .insert(lock_source.to_string(), source.clone());
        Ok(source)
    }

    /// Resolves dependencies from a Cargo.toml manifest directly into a valid CargoLock.
    pub fn resolve_manifest(&self, manifest_path: &Path, offline: bool) -> Result<CargoLock> {
        fs::read_to_string(manifest_path)
            .with_context(|| format!("Failed to read manifest at {:?}", manifest_path))?;
        let manifest_dir = manifest_path.parent().unwrap_or(Path::new("."));

        let mut path_deps = Vec::new();
        let mut remote_deps = Vec::new();
        // Keyed by "name version": two path packages may share a name (rand_core 0.3 is a
        // shim over rand_core 0.4). A dependency entry carries the path package's version
        // so an ambiguous name can be qualified like Cargo writes it.
        let mut member_deps: HashMap<String, DepSpecs> = HashMap::new();
        let config = RegistryConfig::load(manifest_dir)?;
        *self.config.lock().unwrap() = config.clone();
        self.sources.lock().unwrap().clear();
        *self.patches.lock().unwrap() = CargoToml::from_file(manifest_path)
            .ok()
            .map(|t| super::patch_resolve::PatchSet::from_manifest(&t, manifest_dir, &config))
            .transpose()?
            .unwrap_or_default();
        *self.rust_limit.lock().unwrap() = rust_limit_for(manifest_path, manifest_dir)?;
        let mut git_resolver = super::git_resolve::GitResolver::for_cache_dir(
            self.cache_dir.as_deref(),
            config.clone(),
        )
        .with_pins(self.git_pins.lock().unwrap().clone());
        let mut git_out = super::git_resolve::GitResolution::default();

        if let Ok(toml) = CargoToml::from_file(manifest_path) {
            // (dir, manifest, is_member): path packages outside the workspace are walked
            // too, as Cargo does, but only their regular and build dependencies count.
            let mut manifests: Vec<(PathBuf, CargoToml, bool)> =
                vec![(manifest_dir.to_path_buf(), toml.clone(), true)];
            // A member that cannot be read fails the resolve: dropping it would write a
            // Cargo.lock without its dependencies.
            if toml.workspace.is_some() {
                for (m_name, m_dir) in toml.discover_workspace_members(manifest_dir)? {
                    let m_manifest = m_dir.join("Cargo.toml");
                    let m_toml = CargoToml::from_file(&m_manifest)
                        .with_context(|| format!("workspace member {}", m_manifest.display()))?;
                    let ver = m_toml
                        .package
                        .as_ref()
                        .and_then(|p| p.version.clone())
                        .unwrap_or_else(|| "0.0.0".to_string());
                    path_deps.push((m_name, ver));
                    if m_dir != manifest_dir {
                        manifests.push((m_dir, m_toml, true));
                    }
                }
            }
            // The members: a dependency without `path` names one of them only if its version
            // fits; otherwise it is a published namesake, resolved in its registry.
            let local_packages: Vec<(String, String)> = path_deps.clone();
            let mut seen_path_dirs: HashSet<PathBuf> = HashSet::new();
            let mut i = 0;
            while i < manifests.len() {
                let (m_dir, m_toml, is_member) = manifests[i].clone();
                i += 1;
                let mut m_dep_list: DepSpecs = Vec::new();
                // Like `cargo generate-lockfile`: a member's regular, build and dev
                // dependencies, for every target, all enter the lockfile.
                let mut dep_tables: Vec<&HashMap<String, TomlDependency>> =
                    vec![&m_toml.dependencies, &m_toml.build_dependencies];
                if is_member {
                    dep_tables.push(&m_toml.dev_dependencies);
                }
                for spec in m_toml.target.values() {
                    dep_tables.push(&spec.dependencies);
                    dep_tables.push(&spec.build_dependencies);
                    if is_member {
                        dep_tables.push(&spec.dev_dependencies);
                    }
                }
                for (dep_name, dep_val) in dep_tables.into_iter().flatten() {
                    match dep_val {
                        TomlDependency::Detailed(d) if d.path.is_some() => {
                            let dep_dir = m_dir.join(d.path.as_ref().unwrap());
                            let dep_m = dep_dir.join("Cargo.toml");
                            if let Ok(dt) = CargoToml::from_file(&dep_m) {
                                let p_ref = dt.package.as_ref();
                                let name = p_ref
                                    .map(|p| p.name.clone())
                                    .unwrap_or_else(|| dep_name.clone());
                                let ver = p_ref
                                    .and_then(|p| p.version.clone())
                                    .unwrap_or_else(|| "0.0.0".to_string());
                                m_dep_list.push(DepSpec::path(name.clone(), ver.clone()));
                                if !path_deps.iter().any(|(n, v)| n == &name && v == &ver) {
                                    path_deps.push((name.clone(), ver));
                                    let canon =
                                        dep_dir.canonicalize().unwrap_or_else(|_| dep_dir.clone());
                                    // A member's path dependency inside the workspace is
                                    // a member too, dev-dependencies included (parking_lot's
                                    // lock_api, which no `members` list names).
                                    let dep_is_member = is_member
                                        && toml.workspace.as_ref().is_some_and(|ws| {
                                            super::workspace_glob::path_dependency_is_member(
                                                manifest_dir,
                                                &ws.exclude,
                                                &ws.members,
                                                &dep_dir,
                                            )
                                        });
                                    if seen_path_dirs.insert(canon) {
                                        manifests.push((dep_dir, dt, dep_is_member));
                                    }
                                }
                            }
                        }
                        // A git dependency is pinned to the commit its tag, branch or rev names
                        // right now; its own dependencies join the resolution below.
                        // A member's optional dependencies stay in: it resolves with every feature on.
                        TomlDependency::Detailed(d) if d.git.is_some() => {
                            let name = git_resolver.resolve(dep_name, d, offline, &mut git_out)?;
                            m_dep_list.push(DepSpec::bare(name));
                        }
                        TomlDependency::Simple(req) => {
                            m_dep_list.push(DepSpec::registry(dep_name.clone(), Some(req.clone())));
                            if !member_deps::path_package_takes(
                                &local_packages,
                                dep_name,
                                Some(req),
                            ) {
                                remote_deps.push(ManifestDirectDep::crates_io(dep_name, req));
                            }
                        }
                        TomlDependency::Detailed(d) => {
                            let pkg = d.package_name.as_ref().unwrap_or(dep_name).clone();
                            m_dep_list.push(DepSpec::registry(pkg.clone(), d.version.clone()));
                            if !member_deps::path_package_takes(
                                &local_packages,
                                &pkg,
                                d.version.as_deref(),
                            ) {
                                remote_deps.push(ManifestDirectDep {
                                    name: pkg,
                                    req: d.version.clone().unwrap_or_else(|| "*".to_string()),
                                    source: config
                                        .lock_source_for_registry(d.registry.as_deref())?,
                                    features: d.features.clone().unwrap_or_default(),
                                    default_features: d.default_features.unwrap_or(true),
                                });
                            }
                        }
                    }
                }
                // A member resolves with every feature on: `dep/feat` entries in its
                // `[features]` request `feat` on that dependency.
                for value in m_toml.features.values().flatten() {
                    let Some((dep, feat)) = value.split_once('/') else {
                        continue;
                    };
                    let dep = dep.trim_end_matches('?');
                    for r in remote_deps.iter_mut().filter(|r| r.name == dep) {
                        if !r.features.iter().any(|f| f == feat) {
                            r.features.push(feat.to_string());
                        }
                    }
                }
                if let Some(p) = &m_toml.package {
                    m_dep_list.sort();
                    m_dep_list.dedup();
                    let ver = p.version.clone().unwrap_or_else(|| "0.0.0".to_string());
                    member_deps.insert(format!("{} {}", p.name, ver), m_dep_list);
                }
            }
        } else {
            bail!("Failed to parse manifest at {:?}", manifest_path);
        }

        let direct_remote_names: Vec<String> = remote_deps.iter().map(|d| d.name.clone()).collect();
        remote_deps.append(&mut git_out.registry_deps);
        let mut lock = self.resolve_dependencies(&remote_deps, offline)?;
        // A new lockfile is written in version 4, as Cargo writes it, unless a workspace
        // member's `rust-version` predates 1.78 (which cannot read it): then version 3.
        if let Ok(toml) = CargoToml::from_file(manifest_path) {
            let old_toolchain = workspace_rust_versions(manifest_dir, &toml)
                .iter()
                .filter_map(|v| super::rust_version::parse(v))
                .any(|(major, minor, _)| (major, minor) < (1, 78));
            lock.version = if old_toolchain { 3 } else { 4 };
        }
        lock.packages.append(&mut git_out.packages);
        path_deps.sort();
        path_deps.dedup();
        // A `[patch]` that points at a workspace member put it into the graph already.
        path_packages::drop_listed_twice(&mut lock.packages, &path_deps);
        // Dependency lists are attached once every package is known: a name shared by
        // several packages is written as "name version", as Cargo does.
        let mut pending_specs: Vec<(usize, DepSpecs)> = Vec::new();
        for (p_name, p_ver) in &path_deps {
            let specs = member_deps
                .remove(&format!("{p_name} {p_ver}"))
                .unwrap_or_default();
            pending_specs.push((lock.packages.len(), specs));
            lock.packages.push(CargoLockPackage {
                name: p_name.clone(),
                version: p_ver.clone(),
                source: None,
                checksum: None,
                dependencies: Vec::new(),
            });
        }
        // Inherited fields are filled in; a package without a version is 0.0.0, as in Cargo.
        let root_package = CargoToml::from_file(manifest_path)
            .ok()
            .and_then(|toml| toml.package)
            .map(|p| (p.name, p.version.unwrap_or_else(|| "0.0.0".to_string())));
        if let Some((root_name, root_version)) = root_package {
            if !path_deps
                .iter()
                .any(|(n, v)| n == &root_name && v == &root_version)
            {
                let root_specs: DepSpecs =
                    match member_deps.remove(&format!("{root_name} {root_version}")) {
                        Some(listed) => listed,
                        None => direct_remote_names
                            .iter()
                            .map(|n| DepSpec::bare(n.clone()))
                            .chain(
                                path_deps
                                    .iter()
                                    .map(|(n, v)| DepSpec::path(n.clone(), v.clone())),
                            )
                            .collect(),
                    };
                pending_specs.push((lock.packages.len(), root_specs));
                lock.packages.push(CargoLockPackage {
                    name: root_name,
                    version: root_version,
                    source: None,
                    checksum: None,
                    dependencies: Vec::new(),
                });
            }
        }
        let mut name_counts: HashMap<&str, usize> = HashMap::new();
        for pkg in &lock.packages {
            *name_counts.entry(pkg.name.as_str()).or_default() += 1;
        }
        let qualified: Vec<(usize, Vec<String>)> = pending_specs
            .into_iter()
            .map(|(idx, specs)| {
                let mut list: Vec<String> = specs
                    .iter()
                    .map(|spec| {
                        let count = name_counts.get(spec.name.as_str()).copied().unwrap_or(0);
                        spec.lock_entry(&lock.packages, count)
                    })
                    .collect();
                list.sort();
                list.dedup();
                (idx, list)
            })
            .collect();
        // Git packages: their bare name lists, qualified the same way now.
        let git_lists: Vec<(usize, Vec<String>)> = lock
            .packages
            .iter()
            .enumerate()
            .filter_map(|(idx, p)| {
                let key = (p.name.clone(), p.version.clone(), p.source.clone()?);
                let specs = git_out.dep_specs.get(&key)?;
                let mut list: Vec<String> = specs
                    .iter()
                    .map(|spec| {
                        let count = name_counts.get(spec.name.as_str()).copied().unwrap_or(0);
                        spec.lock_entry(&lock.packages, count)
                    })
                    .collect();
                list.sort();
                list.dedup();
                Some((idx, list))
            })
            .collect();
        let mut listed = vec![false; lock.packages.len()];
        for (idx, list) in qualified.into_iter().chain(git_lists) {
            lock.packages[idx].dependencies = list;
            listed[idx] = true;
        }
        // Registry packages: their entries were written before the path packages joined.
        for idx in (0..lock.packages.len()).filter(|&i| !listed[i]) {
            let list: Vec<String> = lock.packages[idx]
                .dependencies
                .iter()
                .map(|entry| member_deps::qualify_remote_entry(entry, &lock.packages))
                .collect();
            lock.packages[idx].dependencies = list;
        }
        lock.packages.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(lock)
    }

    /// Resolves root requirements into a lockfile graph (see [`super::resolve_graph`]).
    pub fn resolve_dependencies(
        &self,
        root_deps: &[ManifestDirectDep],
        offline: bool,
    ) -> Result<CargoLock> {
        self.resolve_graph(root_deps, offline)
    }
}

/// Selects the highest non-yanked version matching the semver requirement.
pub fn select_best_version<'a>(
    entries: &'a [super::sparse_index::SparseIndexEntry],
    req_str: &str,
) -> Result<&'a super::sparse_index::SparseIndexEntry> {
    let clean_req = req_str.trim().trim_matches('"');
    let req = VersionReq::parse(if clean_req.is_empty() || clean_req == "*" {
        "*"
    } else {
        clean_req
    })
    .unwrap_or(VersionReq::STAR);

    for entry in entries.iter().rev() {
        if entry.yanked {
            continue;
        }
        if let Ok(ver) = Version::parse(&entry.vers) {
            if req.matches(&ver) {
                return Ok(entry);
            }
        }
    }

    // Fallback: pick the latest non-yanked entry if strict semver failed
    if let Some(latest) = entries.iter().rev().find(|e| !e.yanked) {
        return Ok(latest);
    }

    bail!(
        "No compatible non-yanked version found for requirement '{}'",
        req_str
    );
}
