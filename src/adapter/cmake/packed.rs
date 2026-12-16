// Mitts Build — compact portable CMake objects and header searches.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use crate::core::hash::Sha256;
use flate2::{read::ZlibDecoder, write::ZlibEncoder, Compression};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

// Bound both the stored and expanded size per worker. Oversized objects
// still compile normally, but don't enter this in-memory portable path.
const LIMIT: u64 = 32 << 20;

pub(super) fn read(path: &Path) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len > LIMIT {
        return None;
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 == len).then_some(bytes)
}

fn compress(data: &[u8]) -> Option<Vec<u8>> {
    let mut writer = ZlibEncoder::new(Vec::new(), Compression::fast());
    writer.write_all(data).ok()?;
    writer.finish().ok()
}

fn expand(data: &[u8], limit: u64) -> Option<Vec<u8>> {
    let mut result = Vec::new();
    ZlibDecoder::new(data)
        .take(limit + 1)
        .read_to_end(&mut result)
        .ok()?;
    (result.len() as u64 <= limit).then_some(result)
}

// The CAS authenticates the entire envelope, including the digest of the
// original object. Verify that digest again after decompression.
pub(super) fn pack(bytes: &[u8], expected: &str) -> Option<Vec<u8>> {
    if Sha256::digest(bytes) != expected {
        return None;
    }
    let mut blob = expected.as_bytes().to_vec();
    blob.extend(compress(bytes)?);
    (blob.len() as u64 <= LIMIT).then_some(blob)
}

pub(super) fn restore(path: &Path, hash: &str, dest: &Path) -> Option<String> {
    let blob = read(path)?;
    if Sha256::digest(&blob) != hash {
        return None;
    }
    let expected = std::str::from_utf8(blob.get(..64)?).ok()?;
    let bytes = expand(&blob[64..], LIMIT)?;
    if Sha256::digest(&bytes) != expected {
        return None;
    }
    let parent = dest.parent()?;
    std::fs::create_dir_all(parent).ok()?;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".mitts-object-{}-{id}", std::process::id()));
    let mut file = std::fs::File::create_new(&tmp).ok()?;
    let result = file.write_all(&bytes);
    drop(file);
    if result.and_then(|_| std::fs::rename(&tmp, dest)).is_err() {
        let _ = std::fs::remove_file(tmp);
        return None;
    }
    Some(expected.to_owned())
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
    fn damaged_objects_never_replace_a_working_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cas");
        let dest = dir.path().join("result");
        let raw = b"verified object";
        let hash = Sha256::digest(raw);
        assert!(pack(raw, "wrong").is_none());
        let mut blob = pack(raw, &hash).unwrap();
        let key = Sha256::digest(&blob);
        std::fs::write(&path, &blob).unwrap();
        assert_eq!(restore(&path, &key, &dest), Some(hash));
        blob[0] ^= 1;
        std::fs::write(&path, &blob).unwrap();
        std::fs::write(&dest, b"keep").unwrap();
        assert!(restore(&path, &key, &dest).is_none());
        assert!(restore(&path, &Sha256::digest(&blob), &dest).is_none());
        assert_eq!(std::fs::read(dest).unwrap(), b"keep");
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
