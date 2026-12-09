/*
 * Mitts Link — Recoverable staging for saved layouts
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use super::Cache;

pub(super) struct PendingStage {
    pub(super) path: PathBuf,
    pub(super) slot: usize,
}

impl Cache {
    pub(super) fn stage_marker(&self) -> PathBuf {
        self.path.with_extension("staging")
    }

    fn stage_prefix(&self) -> String {
        format!(
            "{}.stage-",
            self.path
                .file_name()
                .expect("cache slot name")
                .to_string_lossy()
        )
    }

    // Called under the writer lock. The marker names the reserved file before
    // it is created, so even a write interrupted before its header is recoverable.
    #[cfg(target_os = "linux")]
    pub(super) fn publish_frame(
        &self,
        path: &Path,
        header: &[u8],
        image: &[u8],
        replace: bool,
        retire: Option<&Path>,
    ) -> io::Result<()> {
        use std::hash::{BuildHasher, RandomState};
        use std::io::Write;
        use std::os::unix::fs::{symlink, OpenOptionsExt};

        let marker = self.stage_marker();
        let slot = usize::from(path != self.path);
        let name = format!(
            "{}{slot}-{:016x}",
            self.stage_prefix(),
            RandomState::new().hash_one(())
        );
        let stage = self.path.with_file_name(&name);
        symlink(&name, &marker)?;
        let mut file = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&stage)
        {
            Ok(file) => file,
            Err(error) => {
                let _ = fs::remove_file(&marker);
                return Err(error);
            }
        };
        let written = file.write_all(header).and_then(|()| file.write_all(image));
        drop(file);
        let result = written.and_then(|()| {
            if let Some(retire) = retire {
                self.replace_and_retire(&stage, path, replace, retire)
            } else {
                crate::commit_staged(&stage, path, replace)
            }
        });
        if retire.is_none_or(|retire| fs::symlink_metadata(self.recovery_path(retire)).is_err()) {
            let _ = self.reclaim_stage();
        }
        result
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn publish_frame(
        &self,
        _path: &Path,
        _header: &[u8],
        _image: &[u8],
        _replace: bool,
        _retire: Option<&Path>,
    ) -> io::Result<()> {
        Err(io::Error::from(ErrorKind::Unsupported))
    }

    pub(super) fn pending_stage(&self) -> io::Result<Option<PendingStage>> {
        let target = match fs::read_link(self.stage_marker()) {
            Ok(target) => target,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let prefix = self.stage_prefix();
        let tag = target
            .to_str()
            .and_then(|name| name.strip_prefix(&prefix))
            .ok_or(ErrorKind::InvalidData)?;
        let (slot, tag) = tag.split_once('-').ok_or(ErrorKind::InvalidData)?;
        let slot = match slot {
            "0" => 0,
            "1" => 1,
            _ => return Err(io::Error::from(ErrorKind::InvalidData)),
        };
        if tag.len() != 16 || !tag.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(io::Error::from(ErrorKind::InvalidData));
        }
        Ok(Some(PendingStage {
            path: self.path.with_file_name(target),
            slot,
        }))
    }

    pub(super) fn reclaim_stage(&self) -> io::Result<()> {
        let Some(stage) = self.pending_stage()? else {
            return Ok(());
        };
        self.remove_staged_file(&stage.path)?;
        fs::remove_file(self.stage_marker())
    }

    #[cfg(target_os = "linux")]
    fn remove_staged_file(&self, path: &Path) -> io::Result<()> {
        match fs::symlink_metadata(path) {
            Ok(metadata) if super::trusted_metadata(&metadata, self.owner) => fs::remove_file(path),
            Ok(_) => Err(io::Error::from(ErrorKind::PermissionDenied)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn remove_staged_file(&self, _path: &Path) -> io::Result<()> {
        Err(io::Error::from(ErrorKind::Unsupported))
    }
}
