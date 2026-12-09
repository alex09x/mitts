/*
 * Mitts Link — Cached Mach-O relocation symbol targets
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::cell::{Cell, OnceCell};

use crate::bytes::Result;

use super::{label, target_defined, Inputs, Symbol, SymbolKind, Target};

const SYMBOLS_PER_PAGE: usize = 64;

type Page = OnceCell<Box<[Cell<Option<Resolution>>]>>;

#[derive(Default)]
pub(super) struct Cache(Vec<Box<[Page]>>);

#[derive(Clone, Copy)]
enum Resolution {
    Definition(usize, usize),
    Import(usize, bool),
    ImageBase,
    Zero,
    Missing,
}

impl Cache {
    pub(super) fn new(symbol_counts: impl Iterator<Item = usize>) -> Self {
        Self(
            symbol_counts
                .map(|count| {
                    (0..count.div_ceil(SYMBOLS_PER_PAGE))
                        .map(|_| OnceCell::new())
                        .collect()
                })
                .collect(),
        )
    }

    fn resolve(
        &self,
        object: usize,
        symbol: usize,
        symbol_count: usize,
        lookup: impl FnOnce() -> Resolution,
    ) -> Resolution {
        let Some(pages) = self.0.get(object) else {
            // Input discovery may still be adding objects and definitions.
            return lookup();
        };
        let page_index = symbol / SYMBOLS_PER_PAGE;
        let page_begin = page_index * SYMBOLS_PER_PAGE;
        let page = pages[page_index].get_or_init(|| {
            let len = (symbol_count - page_begin).min(SYMBOLS_PER_PAGE);
            vec![Cell::new(None); len].into_boxed_slice()
        });
        let slot = &page[symbol - page_begin];
        if let Some(value) = slot.get() {
            return value;
        }
        let value = lookup();
        slot.set(Some(value));
        value
    }
}

impl Inputs {
    pub(super) fn symbol(&self, oid: usize, sid: usize) -> Result<Target<'_>> {
        let object = &self.objects[oid];
        let symbol = object
            .symbols
            .get(sid)
            .ok_or("Mach-O relocation references an invalid symbol")?;
        if !symbol.external && symbol.kind != SymbolKind::Undefined {
            return target_defined(oid, object, symbol);
        }
        let resolved = self
            .symbol_cache
            .resolve(oid, sid, object.symbols.len(), || {
                self.resolve_symbol(oid, sid, symbol)
            });
        match resolved {
            Resolution::Definition(object, index) => {
                let definition = &self.objects[object];
                target_defined(object, definition, &definition.symbols[index])
            }
            Resolution::Import(library, weak_definition) => Ok(Target::Import {
                library,
                name: &symbol.name,
                weak: symbol.weak,
                weak_definition,
            }),
            Resolution::ImageBase => Ok(Target::ImageBase),
            Resolution::Zero => Ok(Target::Absolute(0)),
            Resolution::Missing => Err(format!("undefined Mach-O symbol {}", label(&symbol.name))),
        }
    }

    fn resolve_symbol(&self, oid: usize, sid: usize, symbol: &Symbol) -> Resolution {
        if symbol.external {
            if let Some(&(object, index)) = self.definitions.get(&symbol.name) {
                return Resolution::Definition(object, index);
            }
        }
        if symbol.kind != SymbolKind::Undefined {
            return Resolution::Definition(oid, sid);
        }
        if symbol.external && symbol.name == b"___dso_handle" {
            return Resolution::ImageBase;
        }
        let mut providers = self
            .libraries
            .iter()
            .enumerate()
            .filter_map(|(i, lib)| lib.symbols.get(&symbol.name).map(|&weak| (i, weak)));
        if let Some(first) = providers.next() {
            let (library, weak_definition) = if first.1 {
                providers.find(|&(_, weak)| !weak).unwrap_or(first)
            } else {
                first
            };
            return Resolution::Import(library, weak_definition);
        }
        if symbol.weak {
            Resolution::Zero
        } else {
            Resolution::Missing
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Cache, Resolution, SYMBOLS_PER_PAGE};

    #[test]
    fn caches_each_object_and_symbol_separately() {
        let len = SYMBOLS_PER_PAGE + 1;
        let cache = Cache::new([len, len].into_iter());
        for (object, symbol) in [(0, 0), (0, SYMBOLS_PER_PAGE), (1, 0)] {
            let value = cache.resolve(object, symbol, len, || {
                Resolution::Definition(object, symbol)
            });
            assert!(matches!(value, Resolution::Definition(o, s) if (o, s) == (object, symbol)));
            let value = cache.resolve(object, symbol, len, || panic!("repeated symbol lookup"));
            assert!(matches!(value, Resolution::Definition(o, s) if (o, s) == (object, symbol)));
        }
    }
}
