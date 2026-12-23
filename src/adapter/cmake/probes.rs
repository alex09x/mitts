// Mitts Build — share compiler probes across CMake workers.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::hasher::Hasher;
use super::toolchain::output_of;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

mod programs;

type Answer = Arc<OnceLock<Option<String>>>;

#[derive(Debug, Default)]
pub struct Probes {
    // A new set for each invocation, never shared across builds in the same process.
    answers: Mutex<HashMap<String, Answer>>,
    saved: Mutex<HashMap<PathBuf, Search>>,
    changed: AtomicBool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Search {
    identity: String,
    dirs: Vec<PathBuf>,
    files: HashMap<String, String>,
    #[serde(default)]
    programs: programs::Programs,
    // Answers the driver binary alone decides, keyed by its content hash,
    // the arguments and the locale. Saves two process starts per build.
    #[serde(default)]
    outputs: HashMap<String, String>,
}

impl Probes {
    pub fn changed(&self) -> bool {
        self.changed.load(Ordering::Relaxed)
    }

    pub fn load(saved: HashMap<PathBuf, Search>) -> Self {
        Self {
            saved: Mutex::new(saved),
            ..Self::default()
        }
    }

    pub fn finish(self) -> HashMap<PathBuf, Search> {
        self.saved.into_inner().unwrap_or_default()
    }

    pub fn once(&self, key: String, compute: impl FnOnce() -> Option<String>) -> Option<String> {
        let slot = self.answers.lock().ok()?.entry(key).or_default().clone();
        slot.get_or_init(compute).clone()
    }

    /// `driver ARGS` for queries such as `--version` whose answer is fixed by
    /// the driver binary (`content` is its hash) and the message locale.
    pub fn fixed_output(&self, driver: &Path, content: &str, args: &[&str]) -> Option<String> {
        let locale: Vec<_> = ["LANG", "LC_ALL", "LC_MESSAGES"]
            .iter()
            .map(|k| std::env::var(k).unwrap_or_default())
            .collect();
        let key = format!("{content}\0{}\0{}", args.join("\0"), locale.join("\0"));
        if let Some(found) = self
            .saved
            .lock()
            .ok()?
            .get(driver)
            .and_then(|s| s.outputs.get(&key))
        {
            return Some(found.clone());
        }
        let text = output_of(driver, args)?;
        let mut saved = self.saved.lock().ok()?;
        let outputs = &mut saved.entry(driver.to_owned()).or_default().outputs;
        if outputs.len() >= 16 {
            outputs.clear();
        }
        outputs.insert(key, text.clone());
        self.changed.store(true, Ordering::Relaxed);
        Some(text)
    }

    // Only native system GCC on Linux has this known search layout. Query
    // the driver again for wrappers, other compilers and custom search roots.
    fn discover(&self, driver: &Path, hasher: &Hasher) -> Option<String> {
        let binary = driver.canonicalize().ok()?;
        let (name, version) = binary.file_name()?.to_str()?.rsplit_once('-')?;
        if !cfg!(target_os = "linux")
            || binary.parent()? != Path::new("/usr/bin")
            || version.parse::<u32>().is_err()
            || !matches!(name.rsplit('-').next(), Some("gcc" | "g++"))
            || ["GCC_EXEC_PREFIX", "COMPILER_PATH", "LIBRARY_PATH"]
                .iter()
                .any(|k| std::env::var_os(k).is_some())
        {
            return None;
        }
        let identity = hasher.hash(&binary)?;
        let text = self.fixed_output(driver, &identity, &["-print-search-dirs"])?;
        let first = programs::first_directory(&text, name, version);
        let list = text.lines().find_map(|l| l.strip_prefix("libraries: ="))?;
        let dirs: Vec<_> = std::env::split_paths(list).collect();
        if dirs.is_empty() || dirs.iter().any(|d| !d.is_absolute()) {
            return None;
        }
        let mut saved = self.saved.lock().ok()?;
        let search = saved.entry(driver.to_owned()).or_default();
        if search.identity != identity || search.dirs != dirs || search.programs.first != first {
            self.changed.store(true, Ordering::Relaxed);
            *search = Search {
                identity,
                dirs,
                files: HashMap::new(),
                programs: programs::Programs::new(first),
                // Keyed by content hash, so still valid after this reset.
                outputs: std::mem::take(&mut search.outputs),
            };
        }
        Some(String::new())
    }

    pub fn library(&self, driver: &Path, name: &str, hasher: &Hasher) -> Option<String> {
        let probe = || output_of(driver, &[&format!("-print-file-name={name}")]);
        let Some(driver_name) = driver.to_str() else {
            return probe();
        };
        if name.contains('/')
            || self
                .once(format!("search:{driver_name}"), || {
                    self.discover(driver, hasher)
                })
                .is_none()
        {
            return probe();
        }
        let mut db = self.saved.lock().ok()?;
        let search = db.get_mut(driver)?;
        if let Some(found) = search.checked(name) {
            return Some(found);
        }
        drop(db);
        let found = probe()?;
        let mut db = self.saved.lock().ok()?;
        let files = &mut db.get_mut(driver)?.files;
        if files.get(name) != Some(&found) {
            files.insert(name.into(), found.clone());
            self.changed.store(true, Ordering::Relaxed);
        }
        Some(found)
    }
}

impl Search {
    /// The driver's library directories, in search order.
    pub(super) fn library_dirs(&self) -> &[PathBuf] {
        &self.dirs
    }

    pub(super) fn system_only(&self) -> bool {
        let system = |p: &Path| {
            p.starts_with("/usr/lib")
                || p.starts_with("/lib")
                || p.starts_with("/lib64")
                || p.starts_with("/usr/lib64")
        };
        self.dirs.iter().all(|d| system(d))
            && self.files.iter().all(|(name, path)| {
                !name.contains('/') && (name == path || system(Path::new(path)))
            })
    }

    /// Recheck every higher-priority location, including old misses. This
    /// remembers only the spelling of a path. Callers still hash the file.
    fn checked(&self, name: &str) -> Option<String> {
        let previous = self.files.get(name)?;
        for dir in &self.dirs {
            let candidate = dir.join(name);
            match candidate.metadata() {
                Ok(meta) if meta.is_file() && candidate == Path::new(previous) => {
                    return Some(previous.clone());
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                _ => return None,
            }
        }
        (previous == name).then(|| previous.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_query_per_key_per_build_even_with_concurrent_workers() {
        let probes = Probes::default();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let answer = probes.once("cc".into(), || {
                        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Some("value".into())
                    });
                    assert_eq!(answer.as_deref(), Some("value"));
                });
            }
        });
        assert_eq!(calls.into_inner(), 1);
        let next = Probes::load(probes.finish());
        assert_eq!(next.once("cc".into(), || None), None);
    }

    #[cfg(unix)]
    #[test]
    fn fixed_answers_run_the_driver_once_per_binary_across_builds() {
        let tmp = tempfile::tempdir().unwrap();
        let driver = tmp.path().join("g++");
        let count = tmp.path().join("count");
        let script = |tag: &str| {
            let body = format!("#!/bin/sh\necho x >> '{}'\necho {tag}\n", count.display());
            // Written by another process. A program that a test on another thread starts just
            // then would inherit the file open for writing, and such a file cannot be run.
            let write = "printf %s \"$1\" > \"$2\" && chmod 755 \"$2\"";
            let mut shell = std::process::Command::new("sh");
            shell.args(["-c", write, "sh", &body]).arg(&driver);
            assert!(shell.status().unwrap().success());
        };
        let runs = || {
            std::fs::read_to_string(&count)
                .unwrap_or_default()
                .lines()
                .count()
        };
        script("one");
        let probes = Probes::default();
        assert_eq!(
            probes.fixed_output(&driver, "h1", &["--version"]).unwrap(),
            "one"
        );
        let next = Probes::load(probes.finish());
        assert_eq!(
            next.fixed_output(&driver, "h1", &["--version"]).unwrap(),
            "one"
        );
        assert_eq!(runs(), 1);
        script("two");
        assert_eq!(
            next.fixed_output(&driver, "h2", &["--version"]).unwrap(),
            "two"
        );
        assert_eq!(
            next.fixed_output(&driver, "h2", &["-dumpversion"]).unwrap(),
            "two"
        );
        assert_eq!(runs(), 3);
    }

    #[test]
    fn same_path_replacement_changes_the_tool_identity_across_builds() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("ar");
        std::fs::write(&file, b"version 1").unwrap();
        let hasher = Hasher::default();
        let first = super::super::toolchain::tool_identity(&file, &hasher).unwrap();
        let replacement = tmp.path().join("new");
        std::fs::write(&replacement, b"version 2").unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::rename(replacement, &file).unwrap();
        let next = Hasher::with_memo(hasher.into_memo());
        let second = super::super::toolchain::tool_identity(&file, &next).unwrap();
        assert_ne!(first, second);
    }

    #[test]
    fn a_new_library_or_a_deleted_file_forces_a_fresh_lookup() {
        let tmp = tempfile::tempdir().unwrap();
        let first = tmp.path().join("first");
        let second = tmp.path().join("second");
        let name = "libexample.so";
        let mut search = Search {
            dirs: vec![first.clone(), second.clone()],
            ..Default::default()
        };
        search.files.insert(name.into(), name.into());
        assert_eq!(search.checked(name).as_deref(), Some(name));
        std::fs::create_dir(&second).unwrap();
        std::fs::write(second.join(name), b"second").unwrap();
        assert!(search.checked(name).is_none());
        let path = second.join(name).to_str().unwrap().to_owned();
        search.files.insert(name.into(), path.clone());
        assert_eq!(search.checked(name), Some(path));
        std::fs::create_dir(&first).unwrap();
        std::fs::write(first.join(name), b"first").unwrap();
        assert!(search.checked(name).is_none());
        std::fs::remove_file(first.join(name)).unwrap();
        std::fs::remove_file(second.join(name)).unwrap();
        assert!(search.checked(name).is_none());
    }
}
