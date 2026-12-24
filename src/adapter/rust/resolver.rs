/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::local_packages::{self, LocalPackages};
use super::lockfile::{CargoLock, CargoLockPackage};
use super::manifest::{CargoToml, TomlDependency};
use super::manifest_models::TomlDetailedDep;
use super::registry_config::{EffectiveSource, RegistryConfig, CRATES_IO_LOCK_SOURCE};
use super::resolve_graph::{entries, Graph};
use super::rust_version::Release;
use super::sparse_index::{SparseIndexClient, SparseIndexEntry};
use super::vendor_source::VendorDir;
use anyhow::{bail, Context, Result};
use semver::{Version, VersionReq};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
pub mod manifest_extract;
pub use manifest_extract::{extract_dependencies_with_reqs, extract_root_package};
pub(crate) mod member_deps;
mod path_packages;
use member_deps::DepSpec;
use std::sync::{Arc, Mutex};

/// A member's dependencies before they are resolved.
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

/// The Rust versions new lock entries should suit (`resolver.incompatible-rust-versions`
/// = `fallback`, explicit or from resolver "3"); none with `allow` or
/// `--ignore-rust-version`.
fn rust_versions_for(manifest_path: &Path, dir: &Path) -> Result<Vec<Release>> {
    if super::rust_version::is_ignored() {
        return Ok(Vec::new());
    }
    let Ok(toml) = CargoToml::from_file(manifest_path) else {
        return Ok(Vec::new());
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
    super::rust_version::resolver_versions(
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
    /// The git and path packages met so far.
    pub(crate) local_packages: Mutex<Option<LocalPackages>>,
    /// `--features dep/feat` of a build: the features of the members' dependencies.
    extra_features: Vec<String>,
    /// `resolver.incompatible-rust-versions = "fallback"`: the Rust versions new picks
    /// should suit, lowest first. Empty: any version (`allow`).
    pub(crate) rust_versions: Mutex<Vec<Release>>,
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
            local_packages: Mutex::new(None),
            extra_features: Vec::new(),
            rust_versions: Mutex::new(Vec::new()),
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
            local_packages: Mutex::new(None),
            extra_features: Vec::new(),
            rust_versions: Mutex::new(Vec::new()),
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

    /// Resolves with these features of dependencies turned on as well (`dep/feat`). The members
    /// have all of theirs anyway.
    pub fn with_features(mut self, features: &[String]) -> Self {
        self.extra_features = features.to_vec();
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
        // Every member asks for the manifest of the workspace.
        let _scope = super::manifest_snapshot::scope();
        let manifest_dir = manifest_path.parent().unwrap_or(Path::new("."));

        let mut path_deps = Vec::new();
        let mut remote_deps = Vec::new();
        // The native libraries that members link, and the member.
        let mut linked: BTreeMap<String, (String, String)> = BTreeMap::new();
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
        *self.rust_versions.lock().unwrap() = rust_versions_for(manifest_path, manifest_dir)?;
        let git_pins = self.git_pins.lock().unwrap().clone();
        let local = LocalPackages::new(self.cache_dir.as_deref(), config, git_pins);

        if let Ok(toml) = CargoToml::from_file(manifest_path) {
            // The members. A path package outside of the workspace is resolved like one from a
            // registry, with the features that somebody asks for.
            // They come in the order of Cargo: those listed, each with the members that it
            // depends on after it, and the root package last.
            let mut left: Vec<(PathBuf, CargoToml)> = Vec::new();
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
                    left.push((m_dir, m_toml));
                }
            }
            left.push((manifest_dir.to_path_buf(), toml.clone()));
            left.reverse();
            let mut seen: HashSet<PathBuf> = HashSet::new();
            while let Some((m_dir, m_toml)) = left.pop() {
                let canon = m_dir.canonicalize().unwrap_or_else(|_| m_dir.clone());
                if !seen.insert(canon) {
                    continue;
                }
                let mut depends_on = Vec::new();
                let mut m_dep_list: DepSpecs = Vec::new();
                // The keys of this member's dependencies, and where they are in `remote_deps`.
                let mut asked: Vec<(&str, usize)> = Vec::new();
                // Like `cargo generate-lockfile`: a member's regular, build and dev
                // dependencies, for every target, all enter the lockfile, the optional ones
                // too: it is resolved with every feature on.
                for declared in super::manifest_order::dependencies(&m_toml) {
                    let dep_name = declared.name;
                    let d = local_packages::detailed(declared.dep);
                    let mut name = d.package_name.as_ref().unwrap_or(dep_name).clone();
                    if let Some(path) = &d.path {
                        let dep_dir = m_dir.join(path);
                        let Ok(dt) = CargoToml::from_file(&dep_dir.join("Cargo.toml")) else {
                            continue;
                        };
                        let package = dt.package.as_ref();
                        name = package.map(|p| p.name.clone()).unwrap_or(name);
                        // A member's path dependency inside the workspace is a member too, its
                        // dev-dependencies included (parking_lot's lock_api, which no `members`
                        // list names).
                        let is_member = toml.workspace.as_ref().is_some_and(|ws| {
                            super::workspace_glob::path_dependency_is_member(
                                manifest_dir,
                                &ws.exclude,
                                &ws.members,
                                &dep_dir,
                            )
                        });
                        let version = package.and_then(|p| p.version.clone());
                        let own = (name.clone(), version.unwrap_or("0.0.0".to_string()));
                        if is_member || path_deps.contains(&own) {
                            m_dep_list.push(DepSpec::Path(own.clone()));
                            if !path_deps.contains(&own) {
                                path_deps.push(own);
                            }
                            if is_member {
                                depends_on.push((dep_dir, dt));
                            }
                            continue;
                        }
                    }
                    let source = local.source_of(&d, &m_dir)?;
                    let req = local_packages::requirement(&d, &source);
                    let key = (source.clone(), name.clone());
                    m_dep_list.push(DepSpec::Asked((key, req.clone())));
                    asked.push((dep_name, remote_deps.len()));
                    remote_deps.push(ManifestDirectDep {
                        name,
                        req,
                        source,
                        features: d.features.clone().unwrap_or_default(),
                        default_features: d.default_features.unwrap_or(true),
                    });
                }
                // `dep/feat` entries in its `[features]` request `feat` on that dependency.
                let own = m_toml.features.values().flatten();
                for value in own.chain(&self.extra_features) {
                    let Some((dep, feat)) = value.split_once('/') else {
                        continue;
                    };
                    let dep = dep.trim_end_matches('?');
                    for (_, at) in asked.iter().filter(|(key, _)| *key == dep) {
                        let features = &mut remote_deps[*at].features;
                        if !features.iter().any(|f| f == feat) {
                            features.push(feat.to_string());
                        }
                    }
                }
                if let Some(p) = &m_toml.package {
                    if let Some(library) = &p.links {
                        let here = TomlDetailedDep {
                            path: Some(".".to_string()),
                            ..Default::default()
                        };
                        let member = (local.source_of(&here, &m_dir)?, p.name.clone());
                        if let Some((_, other)) = linked.insert(library.clone(), member) {
                            let one = &p.name;
                            bail!("`{other}` and `{one}` both link the native library `{library}`: only one package can");
                        }
                    }
                    let ver = p.version.clone().unwrap_or_else(|| "0.0.0".to_string());
                    member_deps.insert(format!("{} {}", p.name, ver), m_dep_list);
                }
                left.extend(depends_on.into_iter().rev());
            }
        } else {
            bail!("Failed to parse manifest at {:?}", manifest_path);
        }

        *self.local_packages.lock().unwrap() = Some(local);
        let links: Vec<_> = linked.into_iter().collect();
        let Graph { mut lock, answers } = self.resolve_graph(&remote_deps, &links, offline)?;
        // A new lockfile is written in version 4, as Cargo writes it, unless a workspace
        // member's `rust-version` predates 1.78 (which cannot read it): then version 3.
        if let Ok(toml) = CargoToml::from_file(manifest_path) {
            let old_toolchain = workspace_rust_versions(manifest_dir, &toml)
                .iter()
                .filter_map(|v| super::rust_version::parse(v))
                .any(|(major, minor, _)| (major, minor) < (1, 78));
            lock.version = if old_toolchain { 3 } else { 4 };
        }
        path_deps.sort();
        path_deps.dedup();
        // A `[patch]` that points at a workspace member put it into the graph already.
        path_packages::drop_listed_twice(&mut lock.packages, &path_deps);
        // Inherited fields are filled in; a package without a version is 0.0.0, as in Cargo.
        let root_package = CargoToml::from_file(manifest_path)
            .ok()
            .and_then(|toml| toml.package)
            .map(|p| (p.name, p.version.unwrap_or_else(|| "0.0.0".to_string())));
        path_deps.extend(root_package.filter(|root| !path_deps.contains(root)));
        for (name, version) in path_deps {
            let specs = member_deps.remove(&format!("{name} {version}"));
            let entries = specs.iter().flatten().filter_map(|spec| match spec {
                DepSpec::Path((name, version)) => Some(entries::full(name, version, None)),
                DepSpec::Asked(asked) => answers.get(asked).cloned(),
            });
            lock.packages.push(CargoLockPackage {
                dependencies: entries.collect(),
                name,
                version,
                source: None,
                checksum: None,
            });
        }
        entries::shorten(&mut lock.packages);
        lock.packages.sort_by(entries::compare);
        Ok(lock)
    }

    /// Resolves root requirements into a lockfile graph (see [`super::resolve_graph`]).
    pub fn resolve_dependencies(
        &self,
        root_deps: &[ManifestDirectDep],
        offline: bool,
    ) -> Result<CargoLock> {
        let mut lock = self.resolve_graph(root_deps, &[], offline)?.lock;
        entries::shorten(&mut lock.packages);
        Ok(lock)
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
