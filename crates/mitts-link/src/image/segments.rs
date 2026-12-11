/*
 * Mitts Build — writable ELF segment addresses
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::Image;

impl Image {
    pub fn loader_writable(&self, offset: usize, size: usize) -> bool {
        let offset = offset as u64;
        self.segments.last().is_some_and(|segment| {
            segment.flags & 2 != 0
                && offset >= segment.offset
                && offset + size as u64 <= segment.offset + segment.file_size
        })
    }

    pub(crate) fn writable_start(&self) -> Option<u64> {
        self.segments
            .iter()
            .find(|segment| segment.flags & 2 != 0)
            .map(|segment| self.base + segment.offset)
    }
}
