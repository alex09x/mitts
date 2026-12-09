/*
 * Mitts Link — Batch the bytes of a semantic ELF fingerprint
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use blake3::Hasher;

const BUFFER_BYTES: usize = 8 * 1024;

pub(super) struct BufferedHash {
    hasher: Hasher,
    buffer: [u8; BUFFER_BYTES],
    used: usize,
}

impl BufferedHash {
    pub(super) fn new() -> Self {
        Self {
            hasher: Hasher::new(),
            buffer: [0; BUFFER_BYTES],
            used: 0,
        }
    }

    #[inline]
    pub(super) fn update(&mut self, bytes: &[u8]) {
        if bytes.len() <= BUFFER_BYTES - self.used {
            let end = self.used + bytes.len();
            self.buffer[self.used..end].copy_from_slice(bytes);
            self.used = end;
        } else {
            self.update_across_block(bytes);
        }
    }

    fn update_across_block(&mut self, bytes: &[u8]) {
        let (head, remainder) = bytes.split_at(BUFFER_BYTES - self.used);
        self.buffer[self.used..].copy_from_slice(head);
        self.hasher.update(&self.buffer);

        // Keep full BLAKE3 chunks together so large updates use SIMD.
        let (blocks, tail) = remainder.split_at(remainder.len() / BUFFER_BYTES * BUFFER_BYTES);
        if !blocks.is_empty() {
            self.hasher.update(blocks);
        }
        self.buffer[..tail.len()].copy_from_slice(tail);
        self.used = tail.len();
    }

    pub(super) fn finish(mut self) -> [u8; 32] {
        self.hasher.update(&self.buffer[..self.used]);
        *self.hasher.finalize().as_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::{BufferedHash, BUFFER_BYTES};

    #[test]
    fn batching_preserves_blake3_for_small_and_large_fields() {
        let data: Vec<_> = (0..BUFFER_BYTES * 7 + 43)
            .map(|offset| (offset ^ (offset >> 5)) as u8)
            .collect();
        for lengths in [
            [0, 1, 7, 23, 1024, 1025],
            [
                BUFFER_BYTES - 1,
                1,
                BUFFER_BYTES,
                0,
                17,
                BUFFER_BYTES * 3 + 23,
            ],
            [BUFFER_BYTES * 2, 5, BUFFER_BYTES * 3, 13, 0, 27],
        ] {
            let mut hash = BufferedHash::new();
            let mut offset = 0;
            for len in lengths {
                hash.update(&data[offset..offset + len]);
                offset += len;
            }
            hash.update(&data[offset..]);
            assert_eq!(hash.finish(), *blake3::hash(&data).as_bytes());
        }
    }
}
