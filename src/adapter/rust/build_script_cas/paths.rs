// Mitts Build — short Windows paths for build script outputs.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use crate::core::hash::Sha256;
use std::fs;
use std::path::{Path, PathBuf};

// MSVC needs to open headers below a dependency's stored OUT_DIR. With two
// full hex keys after the target and compiler, even libz's include/zlib.h
// can exceed MAX_PATH. Short names locate candidates only. The full keys
// travel in the same atomic rename as the output and must match on reuse.
pub(crate) struct ScriptPaths<'a> {
    pub dir: PathBuf,
    key: &'a str,
    compact: bool,
}

impl<'a> ScriptPaths<'a> {
    pub fn new(cas: &Path, key: &'a str) -> Self {
        Self::layout(
            cas,
            key,
            cfg!(windows) && crate::core::cache_namespace::owner(cas).is_some(),
        )
    }

    fn layout(cas: &Path, key: &'a str, compact: bool) -> Self {
        let root = cas.join("build_scripts");
        let dir = if compact {
            root.join(&Sha256::digest(key.as_bytes())[..24])
        } else {
            root.join(key)
        };
        Self { dir, key, compact }
    }

    pub fn entry(&self, execution: &str) -> PathBuf {
        if self.compact {
            self.dir.join(&Sha256::digest(execution.as_bytes())[..24])
        } else {
            self.dir.join(execution)
        }
    }

    pub fn record(&self, stage: &Path, execution: &str) -> std::io::Result<()> {
        if self.compact {
            fs::write(
                stage.join(".identity"),
                format!("{}\n{execution}", self.key),
            )?;
        }
        Ok(())
    }

    pub fn matches(&self, entry: &Path, requested: Option<&str>) -> bool {
        if !self.compact {
            return true;
        }
        let Ok(id) = fs::read_to_string(entry.join(".identity")) else {
            return false;
        };
        let Some((key, execution)) = id.split_once('\n') else {
            return false;
        };
        key == self.key
            && requested.is_none_or(|run| run == execution)
            && self.entry(execution) == entry
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msvc_can_open_the_header_and_short_names_do_not_prove_identity() {
        let cas = Path::new(r"D:\a\_temp\project-check\mitts-cache")
            .join("v2/x86_64-pc-windows-msvc")
            .join("a".repeat(64))
            .join("cas");
        let key = "b".repeat(64);
        let run = "c".repeat(64);
        let header = "debug/build/libz_sys/out/include/zlib.h";
        assert!(
            ScriptPaths::layout(&cas, &key, false)
                .entry(&run)
                .join(header)
                .as_os_str()
                .len()
                >= 260
        );
        assert!(
            ScriptPaths::layout(&cas, &key, true)
                .entry(&run)
                .join(header)
                .as_os_str()
                .len()
                < 240
        );

        let tmp = tempfile::tempdir().unwrap();
        let paths = ScriptPaths::layout(tmp.path(), &key, true);
        let entry = paths.entry(&run);
        fs::create_dir_all(&entry).unwrap();
        assert!(!paths.matches(&entry, None));
        paths.record(&entry, &run).unwrap();
        assert!(paths.matches(&entry, None));
        assert!(paths.matches(&entry, Some(&run)));
        assert!(!paths.matches(&entry, Some("different execution")));
        paths.record(&entry, "wrong directory").unwrap();
        assert!(!paths.matches(&entry, None));
        ScriptPaths::layout(tmp.path(), "different base", true)
            .record(&entry, &run)
            .unwrap();
        assert!(!paths.matches(&entry, None));
    }
}
