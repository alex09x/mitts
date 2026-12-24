/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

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

    // Whether one that is not stored is the last one, only the next compile knows.
    compile(2, None);
    prune(temp.path(), &HashSet::from(["k1".to_string()]));
    assert!(are_there(&first, &program("h2")) && are_there(&first, &program("h1")));
}

/// `.mitts-objects-1` can be a link to that of another target directory.
#[cfg(unix)]
#[test]
fn nothing_behind_a_link_is_touched() {
    let temp = tempfile::tempdir().unwrap();
    let (ours, theirs) = (temp.path().join("ours"), temp.path().join("theirs"));
    let compile = |profile_dir: &Path, key: Option<&str>| {
        let (place, _lock) = take(&profile_dir.join(DIR).join(UNIT), false).unwrap();
        fs::write(place.join("app.app.0-cgu.0.rcgu.o"), "").unwrap();
        settle(&place, key, &program("h")).unwrap();
    };
    compile(&theirs, None);
    let unit = theirs.join(DIR).join(UNIT);
    fs::write(unit.join("keep"), "").unwrap();
    fs::create_dir(&ours).unwrap();
    std::os::unix::fs::symlink(theirs.join(DIR), ours.join(numbered(DIR, 1))).unwrap();
    let before = fs::read_to_string(unit.join(LIST)).unwrap();
    for key in [None, None, Some("k1"), Some("k2"), None] {
        compile(&ours, key);
        prune(&ours, &HashSet::new());
    }
    assert_eq!(fs::read_to_string(unit.join(LIST)).unwrap(), before);
    assert!(unit.join("keep").is_file() && unit.join("app.app.0-cgu.0.rcgu.o").is_file());
    assert_eq!(
        fs::read_dir(theirs.join(DIR)).unwrap().count(),
        2,
        "the unit and its lock"
    );
}

/// Another process publishes a program in the directory that a compile has just chosen.
#[test]
fn a_program_published_in_the_meantime_keeps_its_objects() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join(DIR).join(UNIT);
    let places = places(&dir);
    let publish = |key: Option<&str>, hash: &str| {
        let (place, _lock) = take(&dir, false).unwrap();
        begin_program(&place, false);
        fs::write(place.join("app.app.0-cgu.0.rcgu.o"), "").unwrap();
        settle(&place, key, &program(hash)).unwrap();
        // The clock of the file system goes on.
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    for key in [None, Some("k1")] {
        let mut looks = 0;
        let taken = take_after(&dir, false, || {
            looks += 1;
            if looks == 1 {
                publish(key, "h1");
            }
        });
        let (place, _lock) = taken.unwrap();
        // This compile fails.
        begin_program(&place, false);
        assert!(are_there(&dir, &program("h1")));
        assert_eq!(looks, 2);
        fs::remove_dir_all(temp.path().join(DIR)).unwrap();
        let _ = fs::remove_dir_all(places[1].parent().unwrap());
    }
    // It does not look for ever, and takes no directory rather than the one of the last program.
    let mut looks = 0;
    let taken = take_after(&dir, false, || {
        looks += 1;
        publish(None, &format!("h2-{looks}"));
    });
    assert!(taken.is_none());
    assert!(are_there(&dir, &program(&format!("h2-{MOST_LOOKS}"))));
    assert_eq!(looks, MOST_LOOKS);
}

/// Which directory each of several compiles takes that name their objects the same.
#[test]
fn a_compile_goes_where_the_last_program_is_not() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join(DIR).join(UNIT);
    let places = places(&dir);
    let compile = |key: Option<&str>| {
        let (place, _lock) = take(&dir, false).unwrap();
        begin_program(&place, false);
        fs::write(place.join("app.app.0-cgu.0.rcgu.o"), "").unwrap();
        settle(&place, key, &program("h")).unwrap();
        // The clock of the file system goes on.
        std::thread::sleep(std::time::Duration::from_millis(20));
        places.iter().position(|other| *other == place).unwrap()
    };
    assert_eq!(places_for(&dir, true), places);
    // Without a store two are enough.
    assert_eq!([None; 5].map(&compile), [0, 1, 0, 1, 0]);
    // Stored ones stay until `prune` knows that they are gone.
    assert_eq!([Some("k1"), Some("k2")].map(&compile), [1, 0]);
    assert_eq!([Some("k3"), Some("k4")].map(&compile), [2, 3]);
    // All of them are taken: the oldest gives way.
    assert_eq!(compile(Some("k5")), 1);
    prune(temp.path(), &HashSet::from(["k5".to_string()]));
    assert_eq!(all_in(temp.path()), places[1..2]);
    assert_eq!(compile(Some("k6")), 0);
    // An incremental one does not look.
    assert_eq!(places_for(&dir, true), places);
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
