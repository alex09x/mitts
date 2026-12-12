/*
 * Mitts Link — GOT slots indexed by object or library symbol number
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::num::NonZeroUsize;

use super::SlotKind;

const SYMBOLS_PER_PAGE: usize = 32;
const SLOT_KINDS: usize = 5;
const INLINE_SLOTS: usize = 4;
pub(super) type SymbolRow = [Option<NonZeroUsize>; SLOT_KINDS];
type DensePage = Box<[SymbolRow; SYMBOLS_PER_PAGE]>;

enum Page {
    Sparse(SparsePage),
    Dense(DensePage),
}

#[derive(Default)]
struct SparsePage {
    used: usize,
    keys: [u8; INLINE_SLOTS],
    slots: [Option<NonZeroUsize>; INLINE_SLOTS],
}

impl SparsePage {
    fn find(&self, key: u8) -> Option<usize> {
        self.keys[..self.used]
            .iter()
            .position(|&entry| entry == key)
    }
}

impl Page {
    fn get(&self, symbol: usize, kind: SlotKind) -> Option<NonZeroUsize> {
        match self {
            Self::Dense(page) => page[symbol][kind as usize],
            Self::Sparse(page) => page.slots[page.find(page_key(symbol, kind))?],
        }
    }

    fn entry(&mut self, symbol: usize, kind: SlotKind) -> &mut Option<NonZeroUsize> {
        let key = page_key(symbol, kind);
        if let Self::Sparse(sparse) = self {
            if sparse.used == INLINE_SLOTS && sparse.find(key).is_none() {
                let mut dense = Box::new([[None; SLOT_KINDS]; SYMBOLS_PER_PAGE]);
                for (key, slot) in sparse.keys.into_iter().zip(sparse.slots) {
                    let key = usize::from(key);
                    dense[key / SLOT_KINDS][key % SLOT_KINDS] = slot;
                }
                *self = Self::Dense(dense);
            }
        }
        match self {
            Self::Dense(page) => &mut page[symbol][kind as usize],
            Self::Sparse(page) => {
                let index = page.find(key).unwrap_or_else(|| {
                    let index = page.used;
                    page.used += 1;
                    page.keys[index] = key;
                    index
                });
                &mut page.slots[index]
            }
        }
    }
}

fn page_key(symbol: usize, kind: SlotKind) -> u8 {
    (symbol * SLOT_KINDS + kind as usize) as u8
}

#[derive(Default)]
pub(super) struct SymbolSlots {
    pages: Vec<Vec<Option<Box<Page>>>>,
}

impl SymbolSlots {
    pub(super) fn get(&self, file: usize, symbol: usize, kind: SlotKind) -> Option<NonZeroUsize> {
        let page = self
            .pages
            .get(file)?
            .get(symbol / SYMBOLS_PER_PAGE)?
            .as_ref()?;
        page.get(symbol % SYMBOLS_PER_PAGE, kind)
    }

    pub(super) fn entry(
        &mut self,
        file: usize,
        symbol: usize,
        kind: SlotKind,
    ) -> &mut Option<NonZeroUsize> {
        if self.pages.len() <= file {
            self.pages.resize_with(file + 1, Vec::new);
        }
        let pages = &mut self.pages[file];
        let index = symbol / SYMBOLS_PER_PAGE;
        if pages.len() <= index {
            pages.resize_with(index + 1, || None);
        }
        pages[index]
            .get_or_insert_with(|| Box::new(Page::Sparse(SparsePage::default())))
            .entry(symbol % SYMBOLS_PER_PAGE, kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promoting_a_page_preserves_entries_for_each_slot_kind() {
        let mut slots = SymbolSlots::default();
        let keys = [
            (0, SlotKind::Address),
            (0, SlotKind::DynamicIndex),
            (31, SlotKind::Address),
            (16, SlotKind::Module),
            (0, SlotKind::ThreadOffset),
        ];
        for (index, (symbol, kind)) in keys.into_iter().enumerate() {
            *slots.entry(1, symbol, kind) = NonZeroUsize::new(index + 1);
        }
        for (index, (symbol, kind)) in keys.into_iter().enumerate() {
            assert_eq!(slots.get(1, symbol, kind), NonZeroUsize::new(index + 1));
        }
        assert!(matches!(slots.pages[1][0].as_deref(), Some(Page::Dense(_))));
        assert_eq!(slots.get(1, 0, SlotKind::Module), None);
        assert_eq!(slots.get(0, 0, SlotKind::Address), None);
    }
}
