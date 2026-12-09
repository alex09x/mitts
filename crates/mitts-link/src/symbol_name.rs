/*
 * Mitts Link — Symbol names with per-link hashes
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::HashMap;
use std::hash::{BuildHasher, BuildHasherDefault, Hash, Hasher, RandomState};

#[derive(Default)]
pub(crate) struct SymbolNames(RandomState);

impl SymbolNames {
    pub(crate) fn key<'a>(&self, bytes: &'a [u8]) -> SymbolName<'a> {
        SymbolName {
            hash: self.0.hash_one(bytes),
            bytes,
        }
    }

    pub(crate) fn reference<'a>(&self, name: SymbolName<'a>) -> SymbolReference<'a> {
        if let Some(at) = name.bytes.iter().position(|&byte| byte == b'@') {
            SymbolReference {
                name: self.key(&name.bytes[..at]),
                version: Some(&name.bytes[at + 1..]),
            }
        } else {
            SymbolReference {
                name,
                version: None,
            }
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct SymbolName<'a> {
    hash: u64,
    pub(crate) bytes: &'a [u8],
}

impl SymbolName<'_> {
    pub(crate) fn with_matching_bytes<'a>(self, bytes: &'a [u8]) -> Option<SymbolName<'a>> {
        (self.bytes == bytes).then_some(SymbolName {
            hash: self.hash,
            bytes,
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct SymbolReference<'a> {
    pub(crate) name: SymbolName<'a>,
    pub(crate) version: Option<&'a [u8]>,
}

impl Hash for SymbolName<'_> {
    fn hash<H: Hasher>(&self, hasher: &mut H) {
        hasher.write_u64(self.hash);
    }
}

// All keys in a link use the same random state. Only the transient lookup
// tables use this hash; full byte equality still decides symbol identity.
pub(crate) type SymbolMap<'a, V> = HashMap<SymbolName<'a>, V, BuildHasherDefault<SymbolHash>>;

#[derive(Default)]
pub(crate) struct SymbolHash(u64);

impl Hasher for SymbolHash {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, _: &[u8]) {
        unreachable!("symbol keys write one precomputed u64 hash");
    }

    fn write_u64(&mut self, hash: u64) {
        self.0 = hash;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_with_the_same_hash_keep_distinct_values() {
        let name = SymbolNames::default().key(b"first");
        let collision = SymbolName {
            bytes: b"second",
            ..name
        };
        let mut names = SymbolMap::default();
        names.insert(name, 17);
        names.insert(collision, 25);
        assert_eq!(names.get(&name), Some(&17));
        assert_eq!(names.get(&collision), Some(&25));
    }
}
