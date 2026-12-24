/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The directories where the objects of the project's programs stay.
//!
//! The objects of a new compile have other names than those of the last one and lie beside them
//! until the new program is published. A program that is still there because a compile failed or
//! was stopped has its objects all the time. Which they are says [`LIST`] in each directory; a
//! directory without it is not Mitts' own, and nothing is removed from it.

use crate::core::action_cache::CachedOutput;
use crate::core::lock::FileLock;
use crate::core::owned_dir::{is_directory, numbered};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};

pub(crate) const DIR: &str = ".mitts-objects";
/// Processes that compile one unit at the same time, beyond this many, leave no objects.
const MOST: usize = 4;
/// So often a compile chooses again because others have published programs in the meantime.
const MOST_LOOKS: usize = 8;
/// The key of the stored program and the digests of what was compiled with it, a line for each
/// of its objects with its [`stamp`], and [`END`].
const LIST: &str = ".mitts-list";
/// The last line: without it the list was not written to the end.
const END: &str = ".";
/// In place of the key: the program is not stored.
const NOT_STORED: &str = "-";
/// The crate of a build script. It is compiled in the directory of its package's unit.
const SCRIPT: &str = "build_script_build";

/// The directories of the unit whose first is `dir`, one for each process that compiles it at
/// the same time: the same name in `.mitts-objects`, `.mitts-objects-1` and so on.
pub(crate) fn places(dir: &Path) -> Vec<PathBuf> {
    let profile_dir = dir.parent().and_then(Path::parent);
    let Some((profile_dir, unit)) = profile_dir.zip(dir.file_name()) else {
        return Vec::new();
    };
    roots(profile_dir).map(|root| root.join(unit)).collect()
}

fn roots(profile_dir: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    (0..MOST).map(|n| profile_dir.join(numbered(DIR, n)))
}

/// Whether `staging` is a directory whose objects stay.
pub(crate) fn is_kept(staging: &Path) -> bool {
    let root = staging.parent().and_then(Path::file_name);
    let root = root.and_then(OsStr::to_str);
    root.is_some_and(|name| (0..MOST).any(|n| name == numbered(DIR, n)))
}

/// Those of every unit in `profile_dir`.
pub(crate) fn all_in(profile_dir: &Path) -> Vec<PathBuf> {
    roots(profile_dir)
        .flat_map(|root| units_in(&root))
        .collect()
}

fn units_in(root: &Path) -> Vec<PathBuf> {
    let entries = is_directory(root)
        .then(|| fs::read_dir(root).ok())
        .flatten();
    let dirs = entries.into_iter().flatten().flatten();
    dirs.map(|entry| entry.path())
        .filter(|dir| is_directory(dir) && dir.join(LIST).is_file())
        .collect()
}

/// What [`LIST`] says.
struct List {
    key: String,
    outputs: HashSet<String>,
    /// The names of the objects and what they looked like.
    objects: HashMap<String, String>,
    is_whole: bool,
}

impl List {
    fn read(dir: &Path) -> Result<Self> {
        let text = fs::read_to_string(dir.join(LIST))?;
        let mut lines: Vec<&str> = text.lines().collect();
        let is_whole = lines.pop_if(|last| *last == END).is_some();
        let mut lines = lines.into_iter();
        let mut words = lines.next().unwrap_or_default().split(' ');
        let object = |line: &str| {
            let (stamp, name) = line.split_once(' ')?;
            Some((name.to_string(), stamp.to_string()))
        };
        Ok(Self {
            key: words.next().unwrap_or_default().to_string(),
            outputs: words.map(str::to_string).collect(),
            objects: lines.filter_map(object).collect(),
            is_whole,
        })
    }

    fn write(dir: &Path, first: &str, objects: &HashMap<String, String>) -> Result<()> {
        let mut text = format!("{first}\n");
        for (name, stamp) in objects {
            text += &format!("{stamp} {name}\n");
        }
        let written = dir.join(format!("{LIST}.new"));
        fs::write(&written, format!("{text}{END}\n"))?;
        fs::rename(&written, dir.join(LIST))
    }
}

/// Tells an object from another one with its name.
fn stamp(path: &Path) -> String {
    let file = crate::core::file_id::of(path).map(|id| id.key());
    let meta = fs::metadata(path).ok();
    let time = meta.as_ref().and_then(|meta| meta.modified().ok());
    let time = time.and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
    let size = meta.map_or(0, |meta| meta.len());
    format!("{size}:{}:{file:?}", time.map_or(0, |time| time.as_nanos())).replace(' ', "")
}

/// The size of the object with this [`stamp`]. A target directory that was copied, by a CI cache
/// for one, has the objects of the program with other times and as other files.
fn size(stamp: &str) -> &str {
    stamp.split(':').next().unwrap_or_default()
}

/// An object file rustc has made.
pub(crate) fn is_object(name: &str) -> bool {
    name.ends_with(".rcgu.o")
}

/// The objects in `dir` that are the unit's, not its build script's. A directory or a link with
/// such a name is none.
fn made_in(dir: &Path) -> Result<HashMap<String, String>> {
    let unit = dir.file_name().and_then(OsStr::to_str).unwrap_or_default();
    let is_script = |name: &str| name.split('.').next() == Some(SCRIPT);
    let is_script_unit = unit
        .rsplit_once('-')
        .is_some_and(|(krate, _)| krate == SCRIPT);
    let mut objects = HashMap::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if let Ok(name) = entry.file_name().into_string() {
            let is_own = is_object(&name) && (is_script_unit || !is_script(&name));
            if is_own && entry.file_type()?.is_file() {
                objects.insert(name, stamp(&entry.path()));
            }
        }
    }
    Ok(objects)
}

/// Whether the program among `outputs` still has its objects in one of the [`places`] of `dir`.
pub(crate) fn are_there(dir: &Path, outputs: &[CachedOutput]) -> bool {
    let is_there = |hash: &String| outputs.iter().any(|output| output.cas_hash == *hash);
    places(dir).iter().any(|dir| {
        List::read(dir).is_ok_and(|list| {
            let has_all = |made: HashMap<String, String>| {
                let mut objects = list.objects.iter();
                objects.all(|(name, stamp)| {
                    let now = made.get(name);
                    now.is_some_and(|now| size(now) == size(stamp))
                })
            };
            list.is_whole
                && !list.outputs.is_empty()
                && list.outputs.iter().all(is_there)
                && made_in(dir).is_ok_and(has_all)
        })
    })
}

/// Makes the directory that `dir` lies in. Fails when it is a link.
pub(crate) fn make_root(dir: &Path) -> Result<()> {
    let root = dir.parent().unwrap_or(dir);
    fs::create_dir_all(root)?;
    match is_directory(root) {
        true => Ok(()),
        false => Err(Error::new(ErrorKind::AlreadyExists, "a link")),
    }
}

/// Whether another compile gives an object of it this name again. The names are
/// `<crate>.<codegen unit>.<compile>` when it is incremental, without the compile from an older
/// rustc, and `<crate>.<crate>.<hash>-cgu.<n>` when it is not.
fn comes_again(name: &str, is_incremental: bool) -> bool {
    !crate::adapter::rust::target_versions::names_its_compile(name)
        && name.contains("-cgu.") != is_incremental
}

/// Whether a compile of the program in `dir` would write over the objects of the last one.
pub(crate) fn has_objects_to_lose(dir: &Path, is_incremental: bool) -> bool {
    List::read(dir).is_ok_and(|list| {
        let mut names = list.objects.keys();
        list.is_whole && names.any(|name| comes_again(name, is_incremental))
    })
}

/// Takes the first of the [`places_for`] this compile that is free and readies it. It belongs to
/// this process as long as the lock is held.
pub(crate) fn take(dir: &Path, is_incremental: bool) -> Option<(PathBuf, FileLock)> {
    take_after(dir, is_incremental, || {})
}

/// [`take`], with a call of `looked` between the choice and the lock.
fn take_after(
    dir: &Path,
    is_incremental: bool,
    mut looked: impl FnMut(),
) -> Option<(PathBuf, FileLock)> {
    let mut looks = 0;
    'look: loop {
        let places = places_for(dir, is_incremental);
        looks += 1;
        looked();
        for place in &places {
            if make_root(place).is_err() {
                continue;
            }
            let lock = FileLock::try_acquire_exclusive(&place.with_extension("lock"));
            let Ok(Some(lock)) = lock else { continue };
            // Another process may have published a program here until now.
            if looks < MOST_LOOKS && places_for(dir, is_incremental) != places {
                continue 'look;
            }
            if begin(place).is_ok() {
                return Some((place.clone(), lock));
            }
        }
        return None;
    }
}

/// The [`places`] of `dir`, the one that a compile takes first if it is free at the front. An
/// incremental compile goes to the same one each time, because its session is only good there.
/// Another one leaves the objects of the last program alone. Those of an older one that is not
/// stored are of no use any more, and [`prune`] sees to the others.
fn places_for(dir: &Path, is_incremental: bool) -> Vec<PathBuf> {
    let mut places = places(dir);
    if is_incremental {
        return places;
    }
    let made = |place: &PathBuf| {
        place.parent().filter(|root| is_directory(root))?;
        let list = List::read(place)
            .ok()
            .filter(|list| !list.objects.is_empty())?;
        let time = fs::metadata(place.join(LIST)).and_then(|meta| meta.modified());
        Some((time.ok()?, list.key == NOT_STORED))
    };
    let last = places.iter().filter_map(made).map(|(time, _)| time).max();
    places.sort_by_cached_key(|place| {
        let made = made(place);
        let is_over = made.is_some_and(|(time, is_unstored)| is_unstored && Some(time) < last);
        let loses = has_objects_to_lose(place, is_incremental);
        // The oldest first when all of them have something to lose.
        let time = made.map(|(time, _)| time).filter(|_| loses);
        (!is_over, loses, time)
    });
    places
}

/// The compile of the program in `dir` begins now. If it writes over the objects of the last one,
/// that one has none any more.
pub(crate) fn begin_program(dir: &Path, is_incremental: bool) {
    if is_kept(dir) && has_objects_to_lose(dir, is_incremental) {
        let _ = List::write(dir, NOT_STORED, &HashMap::new());
    }
}

/// Readies `dir` for a compile of the program or of its build script: what stays in it are the
/// objects of the last program. Fails when `dir` is not Mitts' own.
pub(crate) fn begin(dir: &Path) -> Result<()> {
    make_root(dir)?;
    match fs::create_dir(dir) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists || !is_directory(dir) => {
            return Err(error)
        }
        _ => {}
    }
    let is_new = || fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none());
    if is_new() || !List::read(dir)?.is_whole {
        List::write(dir, NOT_STORED, &HashMap::new())?;
    }
    clear(dir)
}

/// The `outputs` of the compile in `dir` are published, and stored under `key` if there is one:
/// from now on its objects are the ones that stay. If that cannot be written down, those of the
/// last program stay as well, and this one is not restored.
pub(crate) fn settle(dir: &Path, key: Option<&str>, outputs: &[CachedOutput]) -> Result<()> {
    let last = List::read(dir)?.objects;
    let made = made_in(dir)?;
    // Under a new name, or written again.
    let is_new = |(name, stamp): &(&String, &String)| last.get(*name) != Some(*stamp);
    let new = made.iter().filter(is_new);
    let new = new.map(|(name, stamp)| (name.clone(), stamp.clone()));
    let mut new: HashMap<String, String> = new.collect();
    if new.is_empty() {
        // All written again, faster than the clock of the file system goes on.
        new = made;
    }
    let mut first = key.unwrap_or(NOT_STORED).to_string();
    for output in outputs {
        first.push(' ');
        first += &output.cas_hash;
    }
    List::write(dir, &first, &new)?;
    clear(dir)
}

/// Removes everything but the objects of the last program from `dir`.
fn clear(dir: &Path) -> Result<()> {
    let stay = List::read(dir)?.objects;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == LIST || stay.contains_key(&*name) {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Removes the staging directory of a compile that has failed or was not needed.
pub(crate) fn remove_staging(dir: &Path) {
    let _ = match is_kept(dir) {
        true => clear(dir),
        false => fs::remove_dir_all(dir),
    };
}

/// Removes the directories of units in `profile_dir` whose program was stored and is no longer:
/// `keys` are those of the entries in the store. The first one of a unit stays unless there is
/// another with a stored program, because the next compile uses it again.
pub(crate) fn prune(profile_dir: &Path, keys: &HashSet<String>) {
    let is_stored = |dir: &Path| List::read(dir).is_ok_and(|list| keys.contains(&list.key));
    let first = profile_dir.join(DIR);
    for dir in all_in(profile_dir) {
        let Ok(list) = List::read(&dir) else {
            continue;
        };
        if list.key == NOT_STORED || list.key.is_empty() || keys.contains(&list.key) {
            continue;
        }
        let is_first = dir.parent() == Some(&*first);
        if is_first && !places(&dir).iter().any(|place| is_stored(place)) {
            continue;
        }
        if let Ok(Some(_alone)) = FileLock::try_acquire_exclusive(&dir.with_extension("lock")) {
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

#[cfg(test)]
#[path = "objects_tests.rs"]
mod tests;
