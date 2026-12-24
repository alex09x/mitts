/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What builds into a target directory have learned about native libraries, in
//! `<target>/.mitts-native`: small files that are written whole, so builds at the same time never
//! mix two of them, and that can all be missing.

use super::attributes::Attributes;
use super::leads::{self, Leads};
use super::{lock, Library};
use crate::core::hash::Sha256;
use crate::core::watched;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

const DIR: &str = ".mitts-native";
/// It takes as long to read a record as such a file.
const SMALL: u64 = 16 * 1024;
/// A write in the same tick of the file system's clock would not show.
#[cfg(not(test))]
const SETTLED_AFTER: Duration = Duration::from_secs(2);
#[cfg(test)]
pub(super) const SETTLED_AFTER: Duration = Duration::from_millis(50);

/// What a library came to for a unit: digests by directory and file name.
pub(super) type State = BTreeMap<String, (PathBuf, String)>;

/// What is in a library, and the files it leads to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Contents {
    pub(super) digest: String,
    pub(super) leads: Leads,
}

pub(super) struct Records {
    dir: PathBuf,
    /// With the metadata they belong to: many programs ask for the same library.
    contents: Mutex<HashMap<PathBuf, (String, Contents)>>,
    /// The attributes of published packages, which do not change.
    attributes: Mutex<Option<HashMap<PathBuf, Attributes>>>,
    has_new: std::sync::atomic::AtomicBool,
}

impl Records {
    pub(super) fn new(target_dir: &Path) -> Self {
        Self {
            dir: target_dir.join(DIR),
            contents: Mutex::default(),
            attributes: Mutex::new(None),
            has_new: false.into(),
        }
    }

    fn write(&self, name: &str, text: &str) {
        let id = std::thread::current().id();
        let new = self
            .dir
            .join(format!("{name}.{}.{id:?}", std::process::id()));
        let written = fs::create_dir_all(&self.dir)
            .and_then(|()| fs::write(&new, text))
            .and_then(|()| fs::rename(&new, self.dir.join(name)));
        if written.is_err() {
            let _ = fs::remove_file(&new);
        }
    }

    /// A library is not read again while its metadata is the same; on Windows that does not tell
    /// enough.
    pub(super) fn contents(&self, path: &Path) -> Option<Contents> {
        let metadata = watched::metadata(path)?;
        let known = || lock(&self.contents);
        if let Some((_, contents)) = known().get(path).filter(|(of, _)| *of == metadata) {
            return Some(contents.clone());
        }
        let is_recorded = cfg!(unix) && fs::metadata(path).ok()?.len() > SMALL;
        let name = format!("file-{}", key(&path.to_string_lossy()));
        let record = fs::read_to_string(self.dir.join(&name)).ok();
        let record = record.filter(|_| is_recorded).and_then(|record| {
            let mut lines = record.lines();
            lines.next().filter(|of| *of == metadata)?;
            let digest = lines.next()?.to_string();
            let mut leads = Leads::default();
            for line in lines {
                match line.split_at_checked(1)? {
                    ("=", member) => leads.members.push(member.into()),
                    (_, argument) => leads.arguments.push(argument.to_string()),
                }
            }
            Some(Contents { digest, leads })
        });
        let is_new = record.is_none();
        let contents = match record {
            Some(contents) => contents,
            None => Contents {
                digest: Sha256::digest_file(path).ok()?,
                leads: leads::of(path),
            },
        };
        if cfg!(unix) && is_settled(path) && watched::metadata(path).as_ref() == Some(&metadata) {
            if is_new && is_recorded {
                let mut text = format!("{metadata}\n{}\n", contents.digest);
                for member in &contents.leads.members {
                    text += &format!(
                        "={}
",
                        member.display()
                    );
                }
                for argument in &contents.leads.arguments {
                    text += &format!(
                        "+{argument}
"
                    );
                }
                self.write(&name, &text);
            }
            known().insert(path.to_path_buf(), (metadata, contents.clone()));
        }
        Some(contents)
    }

    /// Fills in what is gone: a library of which no file is left counts as the last build saw it.
    /// What was made with it is as good as before, and Cargo does not ask for it either. `of`
    /// stands for the unit and all it asks for.
    pub(super) fn recall(&self, of: &str, now: &mut BTreeMap<String, State>) {
        let name = format!("unit-{}", key(of));
        let before = fs::read_to_string(self.dir.join(&name)).unwrap_or_default();
        let mut gone: BTreeMap<String, State> = BTreeMap::new();
        for line in before.lines() {
            let words: Vec<&str> = line.splitn(4, '\t').collect();
            let [library, at, digest, path] = words[..] else {
                continue;
            };
            if !now.contains_key(library) {
                let state = gone.entry(library.to_string()).or_default();
                state.insert(at.to_string(), (path.into(), digest.to_string()));
            }
        }
        now.extend(gone);
        let mut text = String::new();
        for (library, state) in now.iter() {
            for (at, (path, digest)) in state {
                text += &format!("{library}\t{at}\t{digest}\t{}\n", path.display());
            }
        }
        if text != before {
            self.write(&name, &text);
        }
    }

    /// The attributes of a published package.
    pub(super) fn attributes(&self, package: &Path) -> Attributes {
        let known = || lock(&self.attributes);
        if let Some(attributes) = known().get_or_insert_with(|| self.load()).get(package) {
            return attributes.clone();
        }
        let attributes = Attributes::in_dir(package);
        known()
            .get_or_insert_default()
            .insert(package.to_path_buf(), attributes.clone());
        self.has_new
            .store(true, std::sync::atomic::Ordering::Relaxed);
        attributes
    }

    fn load(&self) -> HashMap<PathBuf, Attributes> {
        let text = fs::read_to_string(self.dir.join("attributes")).unwrap_or_default();
        let parse = |line: &str| {
            let mut words = line.split('\t');
            let (package, unknown) = (words.next()?, words.next()?);
            let attributes = Attributes {
                has_unknown: unknown == "?",
                libraries: words.filter_map(Library::parse).collect(),
            };
            Some((PathBuf::from(package), attributes))
        };
        text.lines().filter_map(parse).collect()
    }
}

impl Drop for Records {
    fn drop(&mut self) {
        if !*self.has_new.get_mut() {
            return;
        }
        let attributes = self.attributes.get_mut().unwrap_or_else(|e| e.into_inner());
        let mut text = String::new();
        for (package, attributes) in attributes.iter().flatten() {
            text += &format!(
                "{}\t{}",
                package.display(),
                if attributes.has_unknown { "?" } else { "" }
            );
            for library in &attributes.libraries {
                let kind = if library.is_static { "static" } else { "dylib" };
                let verbatim = if library.is_verbatim {
                    ":+verbatim"
                } else {
                    ""
                };
                text += &format!("\t{kind}{verbatim}={}", library.name);
            }
            text.push('\n');
        }
        self.write("attributes", &text);
    }
}

/// Whether a write to `path` from now on is sure to change its times. That of the last write can
/// be set to anything (`cp -p`, `tar`), so the one of the last change counts as well.
pub(super) fn is_settled(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::MetadataExt;
        let (seconds, rest) = (meta.ctime().try_into(), meta.ctime_nsec().try_into());
        let since = Duration::new(seconds.unwrap_or(0), rest.unwrap_or(0));
        SystemTime::UNIX_EPOCH + since
    };
    #[cfg(not(unix))]
    let changed = SystemTime::UNIX_EPOCH;
    let is_old = |time: SystemTime| {
        let age = SystemTime::now().duration_since(time);
        age.is_ok_and(|age| age > SETTLED_AFTER)
    };
    is_old(changed) && meta.modified().is_ok_and(is_old)
}

fn key(of: &str) -> String {
    Sha256::digest(of.as_bytes())[..24].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_library_that_is_gone_is_remembered_until_there_is_another() {
        let temp = tempfile::tempdir().unwrap();
        let records = Records::new(temp.path());
        let state = |digest: &str| {
            let file = (PathBuf::from("/x/lib foo.a"), digest.to_string());
            BTreeMap::from([("0/libfoo.a".to_string(), file)])
        };
        let mut now = BTreeMap::from([("lib:foo".to_string(), state("one"))]);
        records.recall("unit", &mut now);
        let mut gone = BTreeMap::new();
        records.recall("unit", &mut gone);
        assert_eq!(gone, now);
        // Here in another form: nothing is left of the old one.
        let shared = BTreeMap::from([("0/libfoo.so".to_string(), Default::default())]);
        let mut now = BTreeMap::from([("lib:foo".to_string(), shared)]);
        records.recall("unit", &mut now);
        assert_eq!(now["lib:foo"].len(), 1);
        let mut other = BTreeMap::new();
        records.recall("another unit", &mut other);
        assert!(other.is_empty());
    }

    #[test]
    fn what_was_learned_is_there_for_the_next_build() {
        let temp = tempfile::tempdir().unwrap();
        let package = temp.path().join("foo-1.0.0");
        std::fs::create_dir(&package).unwrap();
        let source = "#[link(name = \"foo\", kind = \"static\")] #[link(name = $x)]";
        std::fs::write(package.join("lib.rs"), source).unwrap();
        let first = Records::new(temp.path()).attributes(&package);
        assert!(first.has_unknown && first.libraries.len() == 1);
        std::fs::remove_dir_all(&package).unwrap();
        assert_eq!(Records::new(temp.path()).attributes(&package), first);

        let library = temp.path().join("libfoo.a");
        let old = SystemTime::now() - Duration::from_secs(60);
        for size in [3, 2 * SMALL as usize] {
            for (text, is_old) in [("a", false), ("b", false), ("c", true), ("d", true)] {
                let text = text.repeat(size);
                std::fs::write(&library, &text).unwrap();
                if is_old {
                    let file = fs::File::options().write(true).open(&library).unwrap();
                    file.set_times(fs::FileTimes::new().set_modified(old))
                        .unwrap();
                }
                if is_old {
                    std::thread::sleep(2 * SETTLED_AFTER);
                }
                let records = Records::new(temp.path());
                for records in [&records, &records, &Records::new(temp.path())] {
                    let digest = records.contents(&library).unwrap().digest;
                    assert_eq!(digest, Sha256::digest(text.as_bytes()));
                }
            }
        }
    }
}
