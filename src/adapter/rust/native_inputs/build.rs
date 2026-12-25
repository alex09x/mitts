/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The native files of each unit of one build.

use super::attributes::Attributes;
use super::leads::{self, Leads};
use super::library::Linker;
use super::listings::Listings;
use super::records::{Records, State};
use super::request::Request;
use super::search::archives_in;
use super::{lock, Library, MISSING};
use crate::adapter::rust::build_script_directives::BuildScriptDirectives;
use crate::adapter::rust::key_flags::receives_target_rustflags;
use crate::adapter::rust::types::PlannedCompilationUnit;
use crate::adapter::rust::unit_inputs::{clean_path, is_mutable_unit};
use crate::core::watched;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// What the units of a build have in common.
pub struct Settings<'p> {
    pub units: &'p [PlannedCompilationUnit],
    pub target_dir: &'p Path,
    /// `RUSTFLAGS`, or what stands in the configuration.
    pub rustflags: &'p [String],
    pub explicit_target: Option<String>,
    pub target_triple: String,
    pub host_triple: String,
    /// A check reads no library for the target.
    pub is_check: bool,
}

pub struct Natives<'p> {
    settings: Settings<'p>,
    units: HashMap<String, &'p PlannedCompilationUnit>,
    passed: Mutex<HashMap<String, Passed>>,
    /// The attributes of packages that may be edited, and of what scripts have written. Each is
    /// read once, though many units ask for it at the same time.
    attributes: Mutex<HashMap<PathBuf, Arc<OnceLock<Attributes>>>>,
    /// The libraries of a crate and of all it depends on.
    linked: Mutex<HashMap<String, Arc<Attributes>>>,
    records: Records,
    listings: Listings,
    /// What decided on the libraries of each unit when its key was made.
    seen: Mutex<HashMap<String, Seen>>,
    has_changed: AtomicBool,
}

/// What a unit has for those that depend on it.
#[derive(Clone, Default)]
struct Passed {
    /// What its script names. A program that is linked with it asks for these again.
    libraries: BTreeSet<Library>,
    out_dir: Option<PathBuf>,
    /// The library directories of its script and of all it depends on.
    dirs: Vec<PathBuf>,
}

/// The state of files, and the archives in directories whose archives all count.
struct Seen {
    files: Vec<(PathBuf, String)>,
    listed: Vec<(PathBuf, Vec<String>)>,
}

/// The native files of a unit.
#[derive(Default)]
pub(crate) struct UnitNatives {
    /// For its key: names and digests.
    pub(crate) key: Vec<(String, String)>,
    /// For the next command's check that nothing has changed.
    pub(crate) watched: Vec<(PathBuf, String)>,
}

impl<'p> Natives<'p> {
    pub fn new(settings: Settings<'p>) -> Self {
        let units = settings.units.iter();
        Self {
            units: units.map(|unit| (unit.unit_id(), unit)).collect(),
            records: Records::new(settings.target_dir),
            listings: Listings::default(),
            settings,
            passed: Mutex::default(),
            attributes: Mutex::default(),
            linked: Mutex::default(),
            seen: Mutex::default(),
            has_changed: AtomicBool::new(false),
        }
    }

    /// Asked once for each unit, after those it depends on.
    pub(crate) fn of_unit(
        &self,
        unit: &PlannedCompilationUnit,
        directives: Option<&BuildScriptDirectives>,
    ) -> UnitNatives {
        let settings = &self.settings;
        let pkg_dir = unit.manifest_path.parent().unwrap_or(Path::new("."));
        let out_dir = directives.and_then(|directives| directives.out_dir.as_deref());
        let is_linked = crate::adapter::rust::pipelining::is_linking_kind(&unit.kind)
            || !unit.library_example.is_empty();
        let mut request = Request::default();
        let asks = directives.filter(|directives| asks_for_native_files(directives));
        // Where rustc and with it the linker runs, then where the script ran.
        let mut bases = vec![pkg_dir.to_path_buf()];
        if unit.is_workspace && (asks.is_some() || !settings.rustflags.is_empty()) {
            let root = crate::adapter::rust::compiler::find_workspace_root(&unit.manifest_path);
            if root != pkg_dir {
                bases.insert(0, root);
            }
        }
        let bases: Vec<&Path> = bases.iter().map(PathBuf::as_path).collect();
        if let Some(directives) = asks {
            add_script(&mut request, directives, is_linked, &bases);
        }

        // In the key by the contents of OUT_DIR, or files of a package that does not change.
        let mut inner: Vec<PathBuf> = out_dir.into_iter().map(real).collect();
        if asks.is_some() && !is_mutable_unit(unit) {
            inner.push(real(pkg_dir));
        }
        let is_known = |path: &Path| {
            let path = real(path);
            inner.iter().any(|dir| path.starts_with(dir))
        };
        request
            .dirs
            .retain(|dir| !is_known(dir) || leads_out(dir, is_known));

        for dep in &unit.dependencies {
            for dir in lock(&self.passed).get(dep).iter().flat_map(|dep| &dep.dirs) {
                if !request.dirs.contains(dir) {
                    request.dirs.push(dir.clone());
                }
            }
        }
        if asks.is_some() || !request.dirs.is_empty() || out_dir.is_some() {
            let passed = Passed {
                libraries: request.libraries.clone(),
                out_dir: out_dir.map(Path::to_path_buf),
                dirs: request.dirs.clone(),
            };
            lock(&self.passed).insert(unit.unit_id(), passed);
        }

        if settings.is_check && !unit.for_host {
            return UnitNatives::default();
        }
        if receives_target_rustflags(unit, settings.explicit_target.as_deref()) {
            let flags = settings.rustflags.iter().map(String::as_str);
            request.flags(flags, &bases);
        }
        if request.dirs.is_empty() && request.arguments.is_empty() {
            return UnitNatives::default();
        }
        if !request.dirs.is_empty() {
            let mut named = self.attributes_of(unit, out_dir);
            for dep in unit.dependencies.iter().filter(|_| is_linked) {
                named.add(&self.linked_with(dep));
            }
            request.libraries.extend(named.libraries);
            request.has_unknown |= named.has_unknown;
        }
        if !is_linked {
            // Shared ones are only noted in the crate, whatever they are.
            request.libraries.retain(|library| library.is_static);
        }
        self.look_up(unit, request, &bases, is_known)
    }

    fn look_up(
        &self,
        unit: &PlannedCompilationUnit,
        mut request: Request,
        bases: &[&Path],
        is_known: impl Fn(&Path) -> bool,
    ) -> UnitNatives {
        let settings = &self.settings;
        let triple = match unit.for_host {
            true => &settings.host_triple,
            false => &settings.target_triple,
        };
        let words = settings.rustflags.iter().chain(&request.arguments);
        let linker = Linker::of(triple, words);
        let of = format!("{} {} {request:?}", unit.package_id, unit.for_host);

        // Again with what the scripts ask for that have been found.
        let mut asked = HashSet::new();
        let (search, mut natives, mut now) = loop {
            let mut search = request.search(&linker, bases, &self.listings);
            let mut natives = UnitNatives::default();
            let mut now: BTreeMap<String, State> = BTreeMap::new();
            let mut arguments = Vec::new();
            for (library, files) in std::mem::take(&mut search.found) {
                let state = now.entry(library).or_default();
                for file in files {
                    let (mut next, mut seen) = (vec![file], HashSet::new());
                    while let Some((at, path)) = next.pop() {
                        if !seen.insert(path.clone()) {
                            continue;
                        }
                        let leads = if is_known(&path) {
                            leads::of(&path)
                        } else {
                            // Before it is read: a later write shows.
                            let metadata = watched::metadata(&path);
                            let metadata = metadata.unwrap_or(MISSING.to_string());
                            natives.watched.push((path.clone(), metadata));
                            let contents = self.records.contents(&path).unwrap_or_default();
                            state.insert(at.clone(), (path.clone(), contents.digest));
                            contents.leads
                        };
                        for (n, member) in leads.members.into_iter().enumerate() {
                            next.push((format!("{at}>{n}"), member));
                        }
                        let dir = path.parent().unwrap_or(Path::new("."));
                        let new = leads.arguments.into_iter();
                        arguments.extend(new.map(|argument| (dir.to_path_buf(), argument)));
                    }
                }
            }
            arguments.retain(|argument| asked.insert(argument.clone()));
            if arguments.is_empty() {
                break (search, natives, now);
            }
            for (dir, argument) in arguments {
                if !request.dirs.contains(&dir) {
                    request.dirs.push(dir);
                }
                request.argument(&argument, bases);
            }
        };
        self.records.recall(&of, &mut now);
        for (library, state) in now {
            for (at, (path, digest)) in state {
                if !natives.watched.iter().any(|(there, _)| *there == path) {
                    natives.watched.push((path, MISSING.to_string()));
                }
                natives.key.push((format!("{library}/{at}"), digest));
            }
        }
        natives.watched.extend(search.absent);
        let seen = Seen {
            files: natives.watched.clone(),
            listed: search.listed,
        };
        for (dir, _) in &seen.listed {
            let state = watched::metadata(dir).unwrap_or(MISSING.to_string());
            natives.watched.push((dir.clone(), state));
        }
        lock(&self.seen).insert(unit.unit_id(), seen);
        natives
    }

    /// Whether a library has been replaced, or one that is preferred to it has come, since the key
    /// of `unit` was made. Then nobody knows which one the unit has got, and nothing that is
    /// finished from now on may be stored.
    pub(crate) fn has_changed_during(&self, unit: &PlannedCompilationUnit) -> bool {
        let seen = lock(&self.seen).remove(&unit.unit_id());
        let has_changed = seen.is_some_and(|seen| {
            let is_same = |(path, state): &(PathBuf, String)| {
                watched::metadata(path).as_deref().unwrap_or(MISSING) == state
            };
            let lists_same = |(dir, archives): &(PathBuf, _)| archives_in(dir) == *archives;
            !seen.files.iter().all(is_same) || !seen.listed.iter().all(lists_same)
        });
        if has_changed {
            self.has_changed.store(true, Ordering::SeqCst);
        }
        self.has_changed.load(Ordering::SeqCst)
    }

    fn attributes_of(&self, unit: &PlannedCompilationUnit, out_dir: Option<&Path>) -> Attributes {
        let package = unit.manifest_path.parent().unwrap_or(Path::new("."));
        let mut attributes = match is_mutable_unit(unit) {
            true => self.attributes_in(package),
            false => self.records.attributes(package),
        };
        // What a script has generated is part of the crate, and `[lib] path` may lead away.
        let source = clean_path(&unit.src_path);
        let is_away = unit.is_workspace && !source.starts_with(clean_path(package));
        for dir in out_dir
            .into_iter()
            .chain(source.parent().filter(|_| is_away))
        {
            attributes.add(&self.attributes_in(dir));
        }
        attributes
    }

    fn attributes_in(&self, dir: &Path) -> Attributes {
        let known = lock(&self.attributes)
            .entry(dir.to_path_buf())
            .or_default()
            .clone();
        known.get_or_init(|| Attributes::in_dir(dir)).clone()
    }

    /// The libraries that a program is linked with because of the crate `id`: rustc notes them in
    /// the crate and in those it depends on, and asks the linker for them when it makes a program.
    fn linked_with(&self, id: &str) -> Arc<Attributes> {
        if let Some(known) = lock(&self.linked).get(id) {
            return known.clone();
        }
        let mut all = Attributes::default();
        if let Some(unit) = self.units.get(id) {
            let passed = lock(&self.passed).get(id).cloned().unwrap_or_default();
            all = self.attributes_of(unit, passed.out_dir.as_deref());
            all.libraries.extend(passed.libraries);
            for dep in &unit.dependencies {
                all.add(&self.linked_with(dep));
            }
        }
        let all = Arc::new(all);
        lock(&self.linked).insert(id.to_string(), all.clone());
        all
    }
}

fn asks_for_native_files(directives: &BuildScriptDirectives) -> bool {
    let lists = [
        &directives.link_libs,
        &directives.link_searches,
        &directives.link_args,
        &directives.flags,
    ];
    !directives.scoped_link_args.is_empty() || lists.iter().any(|list| !list.is_empty())
}

/// Every path that the words of a script may stand for: library directories, the libraries in
/// them, whatever system it is for, and what the arguments for the linker name.
pub(crate) fn named_by_script(directives: &BuildScriptDirectives) -> Vec<PathBuf> {
    let here = [Path::new("")];
    let mut request = Request::default();
    add_script(&mut request, directives, true, &here);
    let mut named = request.dirs.clone();
    for dir in &request.dirs {
        let names = request.libraries.iter().flat_map(Library::file_names);
        named.extend(names.map(|name| dir.join(name)));
    }
    let arguments = request.arguments.iter();
    named.extend(arguments.flat_map(|argument| request.files_in(argument, &here)));
    named
}

fn add_script(
    request: &mut Request,
    directives: &BuildScriptDirectives,
    is_linked: bool,
    bases: &[&Path],
) {
    for spec in &directives.link_libs {
        request.library(spec);
    }
    for spec in &directives.link_searches {
        request.dir(spec, bases);
    }
    for flags in &directives.flags {
        request.flags(flags.split_whitespace(), bases);
    }
    let scoped = directives.scoped_link_args.iter();
    let arguments = directives.link_args.iter();
    let arguments = arguments.chain(scoped.map(|(_, argument)| argument));
    for argument in arguments.filter(|_| is_linked) {
        request.argument(argument, bases);
    }
}

/// `path` without links in it, or as it is when nothing is there.
fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Whether a file in `dir` is a link to one that `is_known` does not cover, or a library that only
/// leads to others.
fn leads_out(dir: &Path, is_known: impl Fn(&Path) -> bool) -> bool {
    let mut entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries.any(|entry| {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_symlink()) && !is_known(&path) {
            return true;
        }
        let end = path.extension().and_then(|end| end.to_str());
        let Leads { members, arguments } = match end {
            Some("a" | "so" | "lib") => leads::of(&path),
            _ => return false,
        };
        !arguments.is_empty() || members.iter().any(|member| !is_known(member))
    })
}
