// Mitts Build — incremental artifact publication
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{Path, PathBuf, PublishArgs};
use memchr::memmem::Finder;
use std::io::{self, Read};

pub(super) struct Scan<'a> {
    finder: Finder<'a>,
    overlap: Vec<u8>,
    found: bool,
}

impl<'a> Scan<'a> {
    pub(super) fn new(needle: &'a [u8]) -> Self {
        Self {
            finder: Finder::new(needle),
            overlap: Vec::new(),
            found: false,
        }
    }

    pub(super) fn found(&self) -> bool {
        self.found
    }

    pub(super) fn push(&mut self, chunk: &[u8]) {
        if self.found {
            return;
        }
        let keep = self.finder.needle().len().saturating_sub(1);
        // Only the first keep bytes can complete a match from an earlier chunk.
        self.overlap
            .extend_from_slice(&chunk[..keep.min(chunk.len())]);
        self.found = self.finder.find(&self.overlap).is_some() || self.finder.find(chunk).is_some();
        if chunk.len() >= keep {
            self.overlap.clear();
            self.overlap.extend_from_slice(&chunk[chunk.len() - keep..]);
        } else if self.overlap.len() > keep {
            self.overlap.drain(..self.overlap.len() - keep);
        }
    }
}

fn contains(path: &Path, needle: &[u8]) -> io::Result<bool> {
    let mut file = std::fs::File::open(path)?;
    let mut scan = Scan::new(needle);
    let mut buf = [0; 65536];
    while !scan.found() {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        scan.push(&buf[..n]);
    }
    Ok(scan.found())
}

pub(super) fn remaining(
    root: &Path,
    args: &PublishArgs<'_>,
    links: &[PathBuf],
    binary_scanned: bool,
) -> bool {
    let root = root.to_string_lossy();
    if root.is_empty() {
        return false;
    }
    let debug = super::super::split_debuginfo::staged_paths(args.staging_dir);
    let other = args
        .output
        .metadata_output
        .as_deref()
        .into_iter()
        .chain(links.iter().map(PathBuf::as_path))
        .chain(debug.iter().map(PathBuf::as_path));
    inspect_remaining(
        binary_scanned,
        args.dest_binary,
        args.output.primary_output.as_deref(),
        other,
        |path| contains(path, root.as_bytes()),
    )
}

fn inspect_remaining<'a>(
    binary_scanned: bool,
    dest: Option<&'a Path>,
    primary: Option<&'a Path>,
    other: impl Iterator<Item = &'a Path>,
    mut inspect: impl FnMut(&Path) -> io::Result<bool>,
) -> bool {
    let mut paths = std::collections::BTreeSet::new();
    if !binary_scanned {
        paths.extend(dest);
        paths.extend(primary);
    }
    paths.extend(other);
    // An unreadable output cannot prove portability across checkouts.
    for path in paths {
        if inspect(path).unwrap_or(true) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unchecked_outputs_are_opened_once() {
        let exe = Path::new("app");
        let debug = Path::new("app.dwo");
        for scanned in [true, false] {
            let mut reads = Vec::new();
            let leak = inspect_remaining(
                scanned,
                Some(exe),
                Some(exe),
                [debug, debug].into_iter(),
                |path| {
                    reads.push(path.to_owned());
                    Ok(path == debug)
                },
            );
            assert!(leak);
            let expected = if scanned {
                vec![debug]
            } else {
                vec![exe, debug]
            };
            assert_eq!(reads, expected);
        }
        assert!(inspect_remaining(
            false,
            Some(exe),
            None,
            std::iter::empty(),
            |_| Err(io::ErrorKind::NotFound.into())
        ));
    }

    #[test]
    fn hashing_checks_chunk_boundaries_and_repairs_a_same_length_corrupt_object() {
        use crate::core::{cas::ContentAddressedStore, hash::Sha256};
        let temp = tempfile::tempdir().unwrap();
        let cas = ContentAddressedStore::new(temp.path().join("cas")).unwrap();
        let path = temp.path().join("app");
        let root = b"/checkout/root";
        let mut bytes = vec![0; 65536 - 3];
        bytes.extend_from_slice(root);
        std::fs::write(&path, &bytes).unwrap();
        let digest = Sha256::digest(&bytes);
        let obj = cas.object_path(&digest);
        crate::core::cache_layout::prepare(&obj).unwrap();
        std::fs::write(&obj, vec![1; bytes.len()]).unwrap();
        let mut scan = Scan::new(root);
        let mut seen = 0;
        let (hash, size) = cas
            .store_inspecting(&path, |chunk| {
                seen += chunk.len();
                scan.push(chunk);
            })
            .unwrap();
        assert!(scan.found());
        assert_eq!(seen, bytes.len());
        assert_eq!(size, bytes.len() as u64);
        assert_eq!(hash, digest);
        assert_eq!(std::fs::read(obj).unwrap(), bytes);
    }
    #[test]
    fn checkout_path_across_short_reads() {
        let needle = b"/checkout/root";
        for size in 1..=32 {
            for bytes in [b"abc/checkout/rootxyz".as_slice(), b"abc/checkout/roXotxyz"] {
                let mut scan = Scan::new(needle);
                for chunk in bytes.chunks(size) {
                    scan.push(chunk)
                }
                assert_eq!(
                    scan.found(),
                    bytes.windows(needle.len()).any(|w| w == needle),
                    "{size}"
                );
            }
        }
    }
}
