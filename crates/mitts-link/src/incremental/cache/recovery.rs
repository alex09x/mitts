/*
 * Mitts Link — Recovery of interrupted layout publication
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

use super::{slot_identity, Cache, Frame, Slot, MAX_STATE_BYTES};

impl Cache {
    pub(super) fn recovery_path(&self, slot: &Path) -> PathBuf {
        self.path.with_extension(if slot == self.path {
            "primary-recovery"
        } else {
            "previous-recovery"
        })
    }

    pub(super) fn has_recovery(&self) -> bool {
        ["primary-recovery", "previous-recovery", "staging"]
            .into_iter()
            .any(|part| fs::symlink_metadata(self.path.with_extension(part)).is_ok())
    }

    // The caller holds the same writer lock used for both publication slots.
    pub(super) fn recover(&self) -> io::Result<()> {
        let previous = self.path.with_extension("previous");
        let paths = [self.path.as_path(), previous.as_path()];
        let pending = self.pending_stage()?;
        let committed = pending.as_ref().is_some_and(|stage| {
            let destination = paths[stage.slot];
            let linked = match slot_identity(&stage.path) {
                Some(staged) => slot_identity(destination) == Some(staged),
                None => fs::symlink_metadata(&stage.path)
                    .is_err_and(|error| error.kind() == ErrorKind::NotFound),
            };
            linked && self.intact_frame(destination)
        });
        for (index, path) in paths.into_iter().enumerate() {
            let recovery = self.recovery_path(path);
            let recovered = self.inspect(&recovery);
            if !recovered.owned() {
                continue;
            }
            if !committed && matches!(recovered, Slot::Saved { .. }) {
                let other = paths[1 - index];
                if matches!(self.inspect(path), Slot::Empty)
                    && self
                        .inspect(other)
                        .bytes()
                        .saturating_add(recovered.bytes())
                        <= MAX_STATE_BYTES
                {
                    fs::hard_link(&recovery, path)?;
                } else if slot_identity(path) != slot_identity(&recovery)
                    && !self.intact_frame(path)
                    && (pending.is_some() || !self.intact_frame(other))
                {
                    // An occupied or oversized peer can itself be corrupt. Keep
                    // the backup until an intact frame is confirmed.
                    return Err(io::Error::from(ErrorKind::InvalidData));
                }
            }
            fs::remove_file(&recovery)?;
        }
        if pending.is_some() {
            self.reclaim_stage()?;
        }
        Ok(())
    }

    fn intact_frame(&self, path: &Path) -> bool {
        self.read_slot(path)
            .ok()
            .and_then(Frame::open)
            .and_then(|frame| frame.read_proofs())
            .and_then(|(_, image)| image.read_verified())
            .is_some()
    }

    #[cfg(target_os = "linux")]
    pub(super) fn replace_and_retire(
        &self,
        temporary: &Path,
        path: &Path,
        replace: bool,
        retire: &Path,
    ) -> io::Result<()> {
        let recovery = self.recovery_path(retire);
        // Keep the old inode recoverable until the staged frame is published.
        // A pre-existing recovery path is never overwritten.
        fs::hard_link(retire, &recovery)?;
        if !self.inspect(&recovery).owned() {
            let _ = fs::remove_file(&recovery);
            return Err(io::Error::from(ErrorKind::InvalidData));
        }
        if let Err(error) = fs::remove_file(retire) {
            let _ = fs::remove_file(&recovery);
            return Err(error);
        }
        let result = crate::commit_staged(temporary, path, replace);
        if result.is_ok() || fs::hard_link(&recovery, retire).is_ok() {
            let _ = fs::remove_file(&recovery);
        }
        result
    }
}
