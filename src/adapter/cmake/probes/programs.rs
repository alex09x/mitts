// Mitts Build — validate GCC's first-choice helper programs.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{output_of, Hasher, Ordering, Path, PathBuf, Probes};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Programs {
    pub first: Option<PathBuf>,
    answers: HashMap<String, String>,
}

// Limit this shortcut to the native versioned Linux GCC layout. Search
// directories are queried again on every invocation, even on a cache hit.
pub(super) fn first_directory(text: &str, driver: &str, version: &str) -> Option<PathBuf> {
    let (target, _) = driver.rsplit_once('-')?;
    let list = text.lines().find_map(|l| l.strip_prefix("programs: ="))?;
    let first = std::env::split_paths(list).next()?;
    let expected = Path::new("/usr/lib/gcc").join(target).join(version);
    (first == expected && first.canonicalize().ok()? == expected).then_some(first)
}

impl Programs {
    pub fn new(first: Option<PathBuf>) -> Self {
        Self {
            first,
            ..Self::default()
        }
    }

    fn checked(&self, name: &str) -> Option<String> {
        let first = self.first.as_ref()?;
        let path = first.join(name);
        let saved = self.answers.get(name)?;
        if path != Path::new(saved) || !executable(&path) {
            return None;
        }
        // GCC may prefer a target-prefixed executable. Ask the driver if
        // one appears or we cannot prove absence. Never infer PATH results.
        let target = first.parent()?.file_name()?.to_str()?;
        let preferred = first.join(format!("{target}-{name}"));
        match preferred.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(saved.clone()),
            _ => None,
        }
    }
}

#[cfg(target_os = "linux")]
fn executable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: name is NUL-terminated and remains alive across access().
    path.is_file() && unsafe { libc::access(name.as_ptr(), libc::X_OK) == 0 }
}

#[cfg(not(target_os = "linux"))]
fn executable(_: &Path) -> bool {
    false
}

impl Probes {
    pub(crate) fn program(&self, driver: &Path, name: &str, hasher: &Hasher) -> Option<String> {
        let query = || output_of(driver, &[&format!("-print-prog-name={name}")]);
        if !matches!(name, "cc1" | "cc1plus" | "collect2")
            || self
                .once(format!("search:{}", driver.to_str()?), || {
                    self.discover(driver, hasher)
                })
                .is_none()
        {
            return query();
        }
        let db = self.saved.lock().ok()?;
        let programs = &db.get(driver)?.programs;
        if let Some(path) = programs.checked(name) {
            return Some(path);
        }
        let first = programs.first.clone();
        drop(db);
        let answer = query()?;
        if first.is_some_and(|dir| dir.join(name) == Path::new(&answer)) {
            let mut db = self.saved.lock().ok()?;
            let answers = &mut db.get_mut(driver)?.programs.answers;
            if answers.get(name) != Some(&answer) {
                answers.insert(name.into(), answer.clone());
                self.changed.store(true, Ordering::Relaxed);
            }
        }
        Some(answer)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn only_reuse_an_executable_first_choice_without_a_prefixed_sibling() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("test-target/12");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("cc1plus");
        let mut programs = Programs::new(Some(dir.clone()));
        programs.answers.insert("cc1plus".into(), "cc1plus".into());
        std::fs::write(&file, "test").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(programs.checked("cc1plus").is_none());
        let expected = file.to_str().unwrap().to_owned();
        programs.answers.insert("cc1plus".into(), expected.clone());
        assert_eq!(programs.checked("cc1plus"), Some(expected));
        let other = dir.join("test-target-cc1plus");
        std::fs::write(&other, "test").unwrap();
        assert!(programs.checked("cc1plus").is_none());
        std::fs::remove_file(other).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(programs.checked("cc1plus").is_none());
        std::fs::remove_file(file).unwrap();
        assert!(programs.checked("cc1plus").is_none());
    }
}
