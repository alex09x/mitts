/*
 * Mitts Link — Symbol requirements during archive selection
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::num::NonZeroUsize;

use crate::bytes::Result;
use crate::shared::Library;
use crate::symbol_name::{SymbolMap, SymbolName, SymbolNames};

#[derive(Clone, Copy)]
struct Definition {
    object: usize,
    symbol: usize,
    strong: bool,
}

struct Requirement<'a> {
    name: SymbolName<'a>,
    definition: Option<Definition>,
    strong: bool,
    local: bool,
    pending: Option<NonZeroUsize>,
    required_by_library: bool,
    archive_member: usize,
}

pub struct SymbolRequirements<'a> {
    names: SymbolMap<'a, usize>,
    hashes: SymbolNames,
    symbols: Vec<Requirement<'a>>,
    // An active slot is also indexed in its requirement for constant-time removal.
    pending: Vec<usize>,
    duplicate: Option<&'a [u8]>,
}

impl<'a> SymbolRequirements<'a> {
    pub(super) fn new(entry: Option<&'a [u8]>) -> Self {
        let mut requirements = Self {
            names: SymbolMap::default(),
            hashes: SymbolNames::default(),
            symbols: Vec::new(),
            pending: Vec::new(),
            duplicate: None,
        };
        if let Some(entry) = entry {
            let id = requirements.intern(requirements.hashes.key(entry));
            requirements.symbols[id].strong = true;
            requirements.symbols[id].local = true;
            requirements.add_pending(id);
        }
        requirements
    }

    pub(crate) fn hashes(&self) -> &SymbolNames {
        &self.hashes
    }

    fn intern(&mut self, name: SymbolName<'a>) -> usize {
        let index = self.symbols.len();
        let id = *self.names.entry(name).or_insert(index);
        if id == index {
            self.symbols.push(Requirement {
                name,
                definition: None,
                strong: false,
                local: false,
                pending: None,
                required_by_library: false,
                archive_member: 0,
            });
        }
        id
    }

    fn add_pending(&mut self, id: usize) {
        self.pending.push(id);
        self.symbols[id].pending = NonZeroUsize::new(self.pending.len());
    }

    fn remove_pending(&mut self, id: usize) {
        if let Some(position) = self.symbols[id].pending.take() {
            let index = position.get() - 1;
            self.pending.swap_remove(index);
            if let Some(&moved) = self.pending.get(index) {
                self.symbols[moved].pending = Some(position);
            }
        }
    }

    // Weak references do not pull in archive members, but can still name
    // boundaries of sections that were selected for other reasons.
    pub(super) fn unresolved_names(&self) -> impl Iterator<Item = &'a [u8]> + '_ {
        self.symbols
            .iter()
            .filter(|s| s.definition.is_none())
            .map(|s| s.name.bytes)
    }

    pub(super) fn pending_names(&self) -> impl Iterator<Item = SymbolName<'a>> + '_ {
        self.pending.iter().map(|&id| self.symbols[id].name)
    }

    pub(super) fn is_pending(&self, name: SymbolName<'_>) -> bool {
        self.get(name).is_some_and(|state| state.pending.is_some())
    }

    fn get(&self, name: SymbolName<'_>) -> Option<&Requirement<'a>> {
        self.names.get(&name).map(|&id| &self.symbols[id])
    }

    pub fn requires_local(&self, name: SymbolName<'_>) -> bool {
        self.get(name).is_some_and(|state| state.local)
    }

    pub fn definition(&self, name: &[u8]) -> Option<(usize, usize)> {
        let definition = self.get(self.hashes.key(name))?.definition?;
        Some((definition.object, definition.symbol))
    }

    pub fn definition_names(&self) -> impl Iterator<Item = &'a [u8]> + '_ {
        self.symbols
            .iter()
            .filter_map(|state| state.definition.map(|_| state.name.bytes))
    }

    pub fn check_duplicates(&self) -> Result<()> {
        if let Some(name) = self.duplicate {
            return Err(format!(
                "duplicate symbol {}",
                String::from_utf8_lossy(name)
            ));
        }
        Ok(())
    }

    pub(super) fn define(&mut self, name: &'a [u8], object: usize, symbol: usize, strong: bool) {
        let id = self.intern(self.hashes.key(name));
        self.define_id(id, object, symbol, strong);
    }

    pub(super) fn archive_definition(&mut self, name: SymbolName<'a>, object: usize) -> usize {
        let id = self.intern(name);
        self.symbols[id].archive_member = object + 1;
        id
    }

    pub(super) fn member_defines(&self, name: SymbolName<'_>, object: usize) -> bool {
        self.get(name)
            .is_some_and(|state| state.archive_member == object + 1)
    }

    pub(super) fn define_id(&mut self, id: usize, object: usize, symbol: usize, strong: bool) {
        let state = &self.symbols[id];
        if let Some(previous) = state.definition {
            if !strong {
                return;
            }
            if previous.strong {
                self.duplicate.get_or_insert(state.name.bytes);
                return;
            }
        }
        self.remove_pending(id);
        let state = &mut self.symbols[id];
        state.definition = Some(Definition {
            object,
            symbol,
            strong,
        });
        state.strong = false;
        state.local = false;
        state.required_by_library = false;
    }

    pub(super) fn require_from_object(
        &mut self,
        name: &'a [u8],
        strong: bool,
        local: bool,
        libraries: &[Library<'a>],
    ) -> Option<SymbolName<'a>> {
        let name = self.hashes.key(name);
        let id = self.intern(name);
        let state = &mut self.symbols[id];
        if state.definition.is_some() {
            return None;
        }
        state.strong |= strong;
        state.local |= local;
        if state.pending.is_some()
            || !state.strong
            || (!state.local && provided_by(libraries, &self.hashes, name))
        {
            return None;
        }
        self.add_pending(id);
        Some(name)
    }

    pub(super) fn require_from_library(&mut self, name: &'a [u8], libraries: &[Library<'a>]) {
        let name = self.hashes.key(name);
        let id = self.intern(name);
        let state = &mut self.symbols[id];
        if state.definition.is_some()
            || state.required_by_library
            || provided_by(libraries, &self.hashes, name)
        {
            return;
        }
        state.required_by_library = true;
        if state.pending.is_none() {
            self.add_pending(id);
        }
    }

    pub(super) fn satisfy_with(&mut self, library: &Library<'a>) {
        let mut position = 0;
        while let Some(&id) = self.pending.get(position) {
            let state = &mut self.symbols[id];
            if library
                .find_export(self.hashes.reference(state.name))
                .is_some()
            {
                state.required_by_library = false;
                if !(state.local && state.strong) {
                    self.remove_pending(id);
                    continue;
                }
            }
            position += 1;
        }
    }

    pub(super) fn needs_library(&self, library: &Library<'a>, retained: &[Library<'a>]) -> bool {
        let transitive = retained
            .iter()
            .any(|prior| prior.needed.contains(&library.soname));
        self.pending.iter().any(|&id| {
            let state = &self.symbols[id];
            let needed = state.strong && !state.local || state.required_by_library && !transitive;
            needed
                && library
                    .find_export(self.hashes.reference(state.name))
                    .is_some()
        })
    }
}

fn provided_by(libraries: &[Library<'_>], hashes: &SymbolNames, name: SymbolName<'_>) -> bool {
    if libraries.is_empty() {
        return false;
    }
    let reference = hashes.reference(name);
    libraries
        .iter()
        .any(|library| library.find_export(reference).is_some())
}

#[cfg(test)]
mod tests {
    use super::SymbolRequirements;

    #[test]
    fn defining_a_pending_symbol_keeps_the_moved_slot_removable() {
        let mut requirements = SymbolRequirements::new(Some(b"entry"));
        assert!(requirements
            .require_from_object(b"next", true, false, &[])
            .is_some());
        let entry_key = requirements.hashes().key(b"entry");
        let entry = requirements.archive_definition(entry_key, 0);
        assert!(requirements.member_defines(entry_key, 0));
        assert!(!requirements.member_defines(entry_key, 1));

        requirements.define_id(entry, 0, 7, true);
        assert_eq!(requirements.definition(b"entry"), Some((0, 7)));
        assert_eq!(
            requirements
                .pending_names()
                .map(|name| name.bytes)
                .collect::<Vec<_>>(),
            [b"next"]
        );

        requirements.define(b"next", 1, 3, true);
        assert_eq!(requirements.definition(b"next"), Some((1, 3)));
        assert!(requirements.pending_names().next().is_none());
    }
}
