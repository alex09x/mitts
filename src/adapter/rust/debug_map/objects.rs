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
    clear(dir)?;
    // One that is not stored is there as long as it is the last one. `prune` sees to the others.
    for other in places(dir).iter().filter(|other| *other != dir) {
        let is_over = |list: List| list.key == NOT_STORED && !list.objects.is_empty();
        if !is_directory(other) || !List::read(other).is_ok_and(is_over) {
            continue;
        }
        if let Ok(Some(_alone)) = FileLock::try_acquire_exclusive(&other.with_extension("lock")) {
            List::write(other, NOT_STORED, &HashMap::new())?;
            clear(other)?;
        }
    }
    Ok(())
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
mod tests {
    use super::*;

    struct Unit(tempfile::TempDir, PathBuf);

    impl Unit {
        fn new(name: &str) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path().join(DIR).join(name);
            Self(temp, dir)
        }

        /// What a compile leaves before its outputs are published.
        fn compile(&self, object: &str) {
            begin(&self.1).unwrap();
            begin_program(&self.1, true);
            fs::create_dir_all(self.1.join("out/generated")).unwrap();
            for name in [object, "app", "build_script_build.0.1.rcgu.o"] {
                fs::write(self.1.join(name), "object").unwrap();
            }
        }

        fn left(&self) -> Vec<String> {
            let names = fs::read_dir(&self.1).unwrap().flatten();
            let names = names.filter_map(|entry| entry.file_name().into_string().ok());
            let mut names: Vec<_> = names.filter(|name| name != LIST).collect();
            names.sort();
            names
        }
    }

    fn program(hash: &str) -> [CachedOutput; 1] {
        [CachedOutput {
            relative_path: "debug/app".into(),
            cas_hash: hash.to_string(),
            file_size: 0,
            executable: true,
        }]
    }

    const UNIT: &str = "app-0123456789abcdef";

    #[test]
    fn the_objects_of_a_program_stay_until_the_next_one_is_there() {
        let unit = Unit::new(UNIT);
        let dir = &unit.1;
        assert!(is_kept(dir) && !is_kept(unit.0.path()));
        unit.compile("app.0.a.rcgu.o");
        settle(dir, Some("k1"), &program("h1")).unwrap();
        assert_eq!(unit.left(), ["app.0.a.rcgu.o"]);
        assert!(are_there(dir, &program("h1")) && !are_there(dir, &program("h2")));

        // This one is stopped, and the next one fails.
        unit.compile("app.0.b.rcgu.o");
        assert!(are_there(dir, &program("h1")));
        unit.compile("app.0.c.rcgu.o");
        assert!(!unit.left().contains(&"app.0.b.rcgu.o".to_string()));
        remove_staging(dir);
        assert_eq!(unit.left(), ["app.0.a.rcgu.o"]);

        // What was made cannot be written down.
        unit.compile("app.0.d.rcgu.o");
        fs::create_dir(dir.join(".mitts-list.new")).unwrap();
        assert!(settle(dir, Some("k2"), &program("h2")).is_err());
        for object in ["app.0.a.rcgu.o", "app.0.d.rcgu.o"] {
            assert!(unit.left().contains(&object.to_string()));
        }
        assert!(are_there(dir, &program("h1")) && !are_there(dir, &program("h2")));

        unit.compile("app.0.e.rcgu.o");
        settle(dir, None, &program("h3")).unwrap();
        assert_eq!(unit.left(), ["app.0.e.rcgu.o"]);
        assert!(are_there(dir, &program("h3")) && !are_there(dir, &program("h1")));
        fs::remove_file(dir.join("app.0.e.rcgu.o")).unwrap();
        assert!(!are_there(dir, &program("h3")));
    }

    /// An older rustc writes over the objects of the last compile.
    #[test]
    fn objects_of_the_same_name_belong_to_the_last_compile() {
        for object in ["app.0.rcgu.o", "app.0.a.rcgu.o"] {
            let unit = Unit::new(UNIT);
            for hash in ["h1", "h2"] {
                unit.compile(object);
                settle(&unit.1, Some(hash), &program(hash)).unwrap();
                assert_eq!(unit.left(), [object]);
                assert!(are_there(&unit.1, &program(hash)));
            }
            assert!(!are_there(&unit.1, &program("h1")));
        }
    }

    #[test]
    fn an_object_written_again_stays_beside_a_new_one() {
        let unit = Unit::new(UNIT);
        let dir = &unit.1;
        begin(dir).unwrap();
        for name in ["app.0.a.rcgu.o", "app.0.b.rcgu.o"] {
            fs::write(dir.join(name), "1").unwrap();
        }
        settle(dir, Some("k1"), &program("h1")).unwrap();
        begin(dir).unwrap();
        for name in ["app.0.a.rcgu.o", "app.0.c.rcgu.o"] {
            fs::write(dir.join(name), "of the second").unwrap();
        }
        settle(dir, Some("k2"), &program("h2")).unwrap();
        assert_eq!(unit.left(), ["app.0.a.rcgu.o", "app.0.c.rcgu.o"]);
        assert!(are_there(dir, &program("h2")));
    }

    #[test]
    fn neither_a_directory_nor_half_a_list_stands_for_the_objects() {
        let unit = Unit::new(UNIT);
        let dir = &unit.1;
        unit.compile("app.0.a.rcgu.o");
        settle(dir, Some("k1"), &program("h1")).unwrap();
        let object = dir.join("app.0.a.rcgu.o");
        fs::remove_file(&object).unwrap();
        fs::create_dir(&object).unwrap();
        assert!(!are_there(dir, &program("h1")));
        fs::remove_dir(&object).unwrap();
        // One that was cut short does not do, a copy of the whole one does.
        fs::write(&object, "").unwrap();
        assert!(!are_there(dir, &program("h1")));
        fs::write(&object, "object").unwrap();
        assert!(are_there(dir, &program("h1")));

        let list = fs::read_to_string(dir.join(LIST)).unwrap();
        let first = list.lines().next().unwrap();
        fs::write(dir.join(LIST), format!("{first}\n")).unwrap();
        assert!(!are_there(dir, &program("h1")));
        // The next compile begins anew.
        unit.compile("app.0.b.rcgu.o");
        settle(dir, Some("k2"), &program("h2")).unwrap();
        assert_eq!(unit.left(), ["app.0.b.rcgu.o"]);
        assert!(are_there(dir, &program("h2")));
    }

    #[test]
    fn a_program_may_be_called_like_a_build_script() {
        for (name, objects) in [
            (
                "build_script_builder",
                vec!["build_script_builder.0.a.rcgu.o"],
            ),
            (
                "build_script_build",
                vec![
                    "build_script_build.0.1.rcgu.o",
                    "build_script_build.0.a.rcgu.o",
                ],
            ),
        ] {
            let unit = Unit::new(&format!("{name}-0123456789abcdef"));
            unit.compile(&format!("{name}.0.a.rcgu.o"));
            settle(&unit.1, None, &program("h")).unwrap();
            assert_eq!(unit.left(), objects);
        }
    }

    #[cfg(unix)]
    #[test]
    fn what_mitts_did_not_make_is_left_alone() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let (target, other) = (temp.path().join("debug"), temp.path().join("other"));
        let unit = other.join(UNIT);
        fs::create_dir_all(&unit).unwrap();
        fs::write(unit.join("keep"), "").unwrap();
        fs::write(unit.join(LIST), "k1").unwrap();
        fs::create_dir_all(&target).unwrap();
        symlink(&other, target.join(DIR)).unwrap();
        assert!(begin(&target.join(DIR).join(UNIT)).is_err());
        assert!(all_in(&target).is_empty());
        prune(&target, &HashSet::new());

        let second = target.join(numbered(DIR, 1));
        fs::create_dir(&second).unwrap();
        symlink(&unit, second.join(UNIT)).unwrap();
        fs::create_dir(second.join("mine")).unwrap();
        fs::write(second.join("mine/keep"), "").unwrap();
        for name in [UNIT, "mine"] {
            assert!(begin(&second.join(name)).is_err());
        }
        assert!(all_in(&target).is_empty());
        prune(&target, &HashSet::new());
        assert!(unit.join("keep").is_file() && second.join("mine/keep").is_file());
    }

    #[test]
    fn objects_from_builds_at_the_same_time_go_with_their_program() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join(DIR).join(UNIT);
        let places = places(&first);
        assert_eq!(places.len(), MOST);
        let compile = |n: usize, key: Option<&str>| {
            begin(&places[n]).unwrap();
            fs::write(places[n].join("app.0.a.rcgu.o"), "").unwrap();
            settle(&places[n], key, &program(&format!("h{n}"))).unwrap();
            assert!(are_there(&first, &program(&format!("h{n}"))));
        };
        for (n, key) in ["k0", "k1", "k2"].iter().enumerate() {
            compile(n, Some(key));
        }
        // The first one stays while no other program of the unit is stored.
        prune(temp.path(), &HashSet::new());
        assert_eq!(all_in(temp.path()), places[..1]);
        compile(1, Some("k1"));
        prune(temp.path(), &HashSet::from(["k1".to_string()]));
        assert_eq!(all_in(temp.path()), places[1..2]);

        // One that is not stored has its objects until there is another program.
        compile(2, None);
        prune(temp.path(), &HashSet::from(["k1".to_string()]));
        assert!(are_there(&first, &program("h2")) && are_there(&first, &program("h1")));
        compile(3, None);
        assert!(!are_there(&first, &program("h2")) && are_there(&first, &program("h1")));
    }

    #[test]
    fn a_compile_that_uses_the_names_again_is_known() {
        for (object, to_incremental, to_other) in [
            ("app.app.35abddedf93c1c4d-cgu.0.rcgu.o", false, true),
            ("app.0ji2ddo31eb2hu65o1a9j0f78.rcgu.o", true, false),
            ("app.0ji2ddo31eb2hu65o1a9j0f78.1oust6y.rcgu.o", false, false),
        ] {
            for key in [Some("k1"), None] {
                let unit = Unit::new(UNIT);
                let dir = &unit.1;
                unit.compile(object);
                assert!(!has_objects_to_lose(dir, true), "nothing is there yet");
                settle(dir, key, &program("h1")).unwrap();
                assert_eq!(has_objects_to_lose(dir, true), to_incremental, "{object}");
                assert_eq!(has_objects_to_lose(dir, false), to_other, "{object}");
                // The build script is compiled in the same place, and the program may not be.
                begin(dir).unwrap();
                assert!(are_there(dir, &program("h1")));
                begin_program(dir, true);
                assert_eq!(are_there(dir, &program("h1")), !to_incremental);
            }
        }
    }
}
