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
    let mut paths = std::collections::BTreeSet::new();
    if !binary_scanned {
        paths.extend(args.dest_binary);
        paths.extend(args.output.primary_output.as_deref());
    }
    paths.extend(args.output.metadata_output.as_deref());
    paths.extend(links.iter().map(PathBuf::as_path));
    paths.extend(debug.iter().map(PathBuf::as_path));
    // An unreadable output cannot prove portability across checkouts.
    for path in paths {
        if contains(path, root.as_bytes()).unwrap_or(true) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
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
