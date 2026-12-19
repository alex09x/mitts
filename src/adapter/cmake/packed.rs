// Mitts Build — portable object inspection and compact header searches.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use crate::core::cas::ContentAddressedStore;
use crate::core::hash::Sha256;
use flate2::{read::ZlibDecoder, write::ZlibEncoder, Compression};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

// Verify the actual clone before replacing a workspace object. A corrupt
// store hit or failed copy leaves the previous output intact.
pub(super) fn restore_verified(cas: &ContentAddressedStore, hash: &str, dest: &Path) -> Option<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = dest.parent()?;
    fs::create_dir_all(parent).ok()?;
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let stage = parent.join(format!(".mitts-{}-{id}", std::process::id()));
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&stage).ok()?;
    let tmp = stage.join("object");
    let ok = cas.restore_object(hash, &tmp, false).is_ok()
        && Sha256::digest_file(&tmp).ok().as_deref() == Some(hash)
        && fs::rename(&tmp, dest).is_ok();
    if !ok {
        let _ = fs::remove_file(&tmp);
    }
    let _ = fs::remove_dir(stage);
    ok.then_some(())
}

// Inspect the same chunks as the CAS hash, keeping just enough overlap
// to catch paths split across reads, including reads shorter than a path.
#[derive(Default)]
pub(super) struct PathScan {
    window: Vec<u8>,
    pub(super) found: bool,
}

impl PathScan {
    pub(super) fn push(&mut self, chunk: &[u8], roots: &[(String, &str)]) {
        if self.found {
            return;
        }
        self.window.extend_from_slice(chunk);
        let mut keep = 0;
        for (root, _) in roots {
            if memchr::memmem::find(&self.window, root.as_bytes()).is_some() {
                self.found = true;
                return;
            }
            keep = keep.max(root.len().saturating_sub(1));
        }
        self.window.drain(..self.window.len().saturating_sub(keep));
    }
}

pub(super) fn compress(data: &[u8]) -> Option<Vec<u8>> {
    let mut writer = ZlibEncoder::new(Vec::new(), Compression::fast());
    writer.write_all(data).ok()?;
    writer.finish().ok()
}

pub(super) fn expand(data: &[u8], limit: u64) -> Option<Vec<u8>> {
    let mut result = Vec::new();
    ZlibDecoder::new(data)
        .take(limit + 1)
        .read_to_end(&mut result)
        .ok()?;
    (result.len() as u64 <= limit).then_some(result)
}

// Manifest values are strings. Hex keeps the binary payload JSON-safe.
pub(super) fn encode(text: &str) -> Option<String> {
    if text.len() > 8 << 20 {
        return None;
    }
    let bytes = compress(text.as_bytes())?;
    let mut result = String::with_capacity(bytes.len() * 2);
    let digits = b"0123456789abcdef";
    for byte in bytes {
        result.push(digits[(byte >> 4) as usize] as char);
        result.push(digits[(byte & 15) as usize] as char);
    }
    Some(result)
}

pub(super) fn decode(text: &str) -> Option<Vec<u8>> {
    if text.len() > 18 << 20 || !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    let bytes = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect::<Option<Vec<_>>>()?;
    expand(&bytes, 8 << 20)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damaged_object_never_replaces_previous_output() {
        let dir = tempfile::tempdir().unwrap();
        let cas = ContentAddressedStore::new(dir.path().join("cas")).unwrap();
        let (hash, _) = cas.store_bytes(b"original").unwrap();
        let dest = dir.path().join("previous.o");
        fs::write(&dest, b"keep").unwrap();
        let path = cas.object_path(&hash);
        fs::remove_file(&path).unwrap();
        fs::write(path, b"tampered").unwrap();
        assert!(restore_verified(&cas, &hash, &dest).is_none());
        assert_eq!(fs::read(&dest).unwrap(), b"keep");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn checkout_paths_can_cross_hash_chunks() {
        let roots = [
            ("/project/".to_owned(), "src"),
            ("/out/".to_owned(), "build"),
        ];
        let mut scan = PathScan::default();
        for chunk in [b"prefix/pr".as_slice(), b"o", b"jec", b"t"] {
            scan.push(chunk, &roots);
            assert!(!scan.found);
        }
        scan.push(b"/file", &roots);
        assert!(scan.found);
    }

    #[test]
    fn bounded_search_roundtrip() {
        let text = "headers/α.hpp".repeat(500);
        let encoded = encode(&text).unwrap();
        assert!(encoded.len() < text.len());
        assert_eq!(decode(&encoded).unwrap(), text.as_bytes());
        assert!(decode("a").is_none());
        assert!(expand(&compress(text.as_bytes()).unwrap(), 100).is_none());
    }
}
