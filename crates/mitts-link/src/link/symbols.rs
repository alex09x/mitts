/*
 * Mitts Link — Cached resolution of input symbols
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::sync::OnceLock;

use super::{label, LinkTarget};
use crate::bytes::Result;
use crate::got::SlotKind;
use crate::imports::{self, Binding, Exports};
use crate::input::SymbolRequirements;
use crate::object::{Object, Symbol, UNDEF, WRITE};
use crate::options::SharedOptions;
use crate::shared::Library;
use crate::tls;

#[derive(Clone, Copy)]
enum Cached<'a> {
    Missing,
    Resolved(LinkTarget<'a>, bool),
}

#[derive(Clone)]
enum GlobalSymbol<'a> {
    Defined(usize, usize, bool),
    Undefined(OnceLock<Cached<'a>>),
}

const SYMBOLS_PER_PAGE: usize = 32;
type CachePage<'a> = OnceLock<Box<[OnceLock<GlobalSymbol<'a>>]>>;

pub struct LinkSymbols<'a, 'b> {
    pub objects: &'b [Object<'a>],
    libraries: &'b [Library<'a>],
    requirements: &'b SymbolRequirements<'a>,
    cache: Vec<Vec<CachePage<'a>>>,
    shared: Option<&'b SharedOptions>,
    exports: &'b Exports,
    runtime_weak: bool,
}

impl<'a, 'b> LinkSymbols<'a, 'b> {
    pub(super) fn new(
        objects: &'b [Object<'a>],
        libraries: &'b [Library<'a>],
        requirements: &'b SymbolRequirements<'a>,
        shared: Option<&'b SharedOptions>,
        exports: &'b Exports,
    ) -> Self {
        let cache = objects
            .iter()
            .map(|object| {
                (0..object.symbols.len().div_ceil(SYMBOLS_PER_PAGE))
                    .map(|_| OnceLock::new())
                    .collect()
            })
            .collect();
        Self {
            objects,
            libraries,
            requirements,
            cache,
            shared,
            exports,
            runtime_weak: false,
        }
    }

    /// Leaves unresolved weak non-TLS references of a dynamic executable to the
    /// loader, so a library loaded at run time (for example by `LD_PRELOAD`) can
    /// supply them through a weak dynamic symbol, as GNU ld does for a PIE.
    pub(super) fn bind_weak_at_runtime(mut self, enabled: bool) -> Self {
        self.runtime_weak = enabled;
        self
    }

    pub fn definition(&self, oid: usize, sid: usize) -> Option<(usize, usize)> {
        if sid == 0 {
            return None;
        }
        let symbol = &self.objects[oid].symbols[sid];
        if own_definition(&self.objects[oid], symbol) {
            return Some((oid, sid));
        }
        match self.global_symbol(oid, sid, symbol) {
            GlobalSymbol::Defined(object, symbol, _) => Some((*object, *symbol)),
            GlobalSymbol::Undefined(_) => None,
        }
    }

    pub(super) fn target_for(
        &self,
        oid: usize,
        sid: usize,
        kind: u32,
        section: usize,
    ) -> Result<LinkTarget<'a>> {
        if kind == tls::TLSLD && sid == 0 {
            return Ok(LinkTarget::Null);
        }
        let (mut target, is_tls) = self.resolve_for_relocation(oid, sid)?;
        // Runtime imports need an indirect slot or a writable pointer site.
        if !is_tls
            && (kind == 4
                || SlotKind::for_relocation(kind) == Some(SlotKind::Address)
                || (kind == 1 && self.objects[oid].sections[section].flags & WRITE != 0))
        {
            target = self.runtime_weak_target(oid, sid, target);
        }
        if self.shared.is_some() {
            if kind == tls::TPOFF32 {
                return Err("local-exec TLS relocation is not valid in a shared library".into());
            }
            target = self.preemptible_target(oid, sid, target)?;
        }
        if is_tls && matches!(target, LinkTarget::WeakUndefined(_)) {
            return if kind == tls::GOTTPOFF {
                Ok(target)
            } else {
                Err("unresolved weak TLS requires initial-exec access".into())
            };
        }
        let needs_tls = matches!(
            kind,
            tls::TLSGD | tls::TLSLD | tls::GOTTPOFF | tls::TPOFF32 | tls::DTPOFF32 | tls::DTPOFF64
        );
        if is_tls != needs_tls {
            return Err(format!(
                "relocation {kind} has an incompatible TLS symbol type for {}",
                label(self.objects[oid].symbols[sid].name)
            ));
        }
        if matches!(
            kind,
            tls::TLSLD | tls::TPOFF32 | tls::DTPOFF32 | tls::DTPOFF64
        ) && !matches!(target, LinkTarget::Defined(..))
        {
            return Err("local TLS relocation requires an executable TLS symbol".into());
        }
        if kind == tls::TLSLD {
            // Every TLSLD expression uses the same local module descriptor.
            Ok(LinkTarget::Null)
        } else {
            Ok(target)
        }
    }

    pub(super) fn elf_target(
        &self,
        oid: usize,
        sid: usize,
        allow_runtime: bool,
        needs_tls: bool,
    ) -> Result<LinkTarget<'a>> {
        let (target, is_tls) = self.resolve_for_relocation(oid, sid)?;
        if is_tls != needs_tls {
            return Err(format!(
                "relocation has an incompatible TLS symbol type for {}",
                label(self.objects[oid].symbols[sid].name)
            ));
        }
        let target = if allow_runtime && !is_tls {
            self.runtime_weak_target(oid, sid, target)
        } else {
            target
        };
        if self.shared.is_some() {
            self.preemptible_target(oid, sid, target)
        } else {
            Ok(target)
        }
    }

    fn preemptible_target(
        &self,
        oid: usize,
        sid: usize,
        target: LinkTarget<'a>,
    ) -> Result<LinkTarget<'a>> {
        let LinkTarget::Defined(object, symbol) = target else {
            return Ok(target);
        };
        let definition = &self.objects[object].symbols[symbol];
        if self.objects[object]
            .sections
            .get(definition.section as usize)
            .is_some_and(|section| !section.allocated() && section.name == b".rustc")
        {
            return Err("relocation refers to non-loaded Rust metadata".into());
        }
        if definition.visibility == 0
            && self.objects[oid].symbols[sid].visibility == 0
            && self.exports.is_preemptible(object, symbol)
        {
            Ok(LinkTarget::External(Binding::Export { object, symbol }))
        } else {
            Ok(target)
        }
    }

    fn runtime_weak_target(
        &self,
        oid: usize,
        sid: usize,
        target: LinkTarget<'a>,
    ) -> LinkTarget<'a> {
        let LinkTarget::WeakUndefined(name) = target else {
            return target;
        };
        if self.runtime_weak
            && self.objects[oid].symbols[sid].visibility == 0
            && !name.contains(&b'@')
            && !self
                .requirements
                .requires_local(self.requirements.hashes().key(name))
        {
            LinkTarget::External(Binding::Runtime {
                object: oid,
                symbol: sid,
            })
        } else {
            target
        }
    }

    fn resolve_for_relocation(&self, oid: usize, sid: usize) -> Result<(LinkTarget<'a>, bool)> {
        match self.resolve(oid, sid) {
            Cached::Resolved(target, is_tls) => Ok((target, is_tls)),
            Cached::Missing => Err(format!(
                "undefined symbol {}",
                label(self.objects[oid].symbols[sid].name)
            )),
        }
    }

    fn resolve(&self, oid: usize, sid: usize) -> Cached<'a> {
        if sid == 0 {
            return Cached::Resolved(LinkTarget::Null, false);
        }
        let symbol = &self.objects[oid].symbols[sid];
        if own_definition(&self.objects[oid], symbol) {
            return self.defined_target(oid, sid);
        }
        match self.global_symbol(oid, sid, symbol) {
            GlobalSymbol::Defined(object, definition, is_tls) => {
                Cached::Resolved(LinkTarget::Defined(*object, *definition), *is_tls)
            }
            GlobalSymbol::Undefined(import) => *import.get_or_init(|| {
                self.import_or_weak(oid, sid, symbol)
                    .map_or(Cached::Missing, |target| {
                        let is_tls = if matches!(target, LinkTarget::WeakUndefined(_)) {
                            symbol.kind == tls::SYMBOL
                        } else {
                            target.is_tls(self.objects, self.libraries)
                        };
                        Cached::Resolved(target, is_tls)
                    })
            }),
        }
    }

    fn global_symbol(&self, oid: usize, sid: usize, symbol: &Symbol<'a>) -> &GlobalSymbol<'a> {
        self.slot(oid, sid).get_or_init(|| {
            if let Some((object, definition)) = self.requirements.definition(symbol.name) {
                let target = LinkTarget::Defined(object, definition);
                GlobalSymbol::Defined(
                    object,
                    definition,
                    target.is_tls(self.objects, self.libraries),
                )
            } else {
                GlobalSymbol::Undefined(OnceLock::new())
            }
        })
    }

    fn slot(&self, oid: usize, sid: usize) -> &OnceLock<GlobalSymbol<'a>> {
        let page_index = sid / SYMBOLS_PER_PAGE;
        let page = self.cache[oid][page_index].get_or_init(|| {
            let remaining = self.objects[oid].symbols.len() - page_index * SYMBOLS_PER_PAGE;
            vec![OnceLock::new(); remaining.min(SYMBOLS_PER_PAGE)].into_boxed_slice()
        });
        &page[sid % SYMBOLS_PER_PAGE]
    }

    fn defined_target(&self, oid: usize, sid: usize) -> Cached<'a> {
        let target = LinkTarget::Defined(oid, sid);
        Cached::Resolved(target, target.is_tls(self.objects, self.libraries))
    }

    fn import_or_weak(
        &self,
        object: usize,
        id: usize,
        symbol: &Symbol<'a>,
    ) -> Option<LinkTarget<'a>> {
        if symbol.visibility == 0 {
            let hashes = self.requirements.hashes();
            let name = hashes.key(symbol.name);
            if !self.requirements.requires_local(name) {
                if let Some(binding) = imports::resolve(self.libraries, hashes, name) {
                    return Some(LinkTarget::External(binding));
                }
                if self
                    .shared
                    .is_some_and(|shared| !shared.require_defined || symbol.binding == 2)
                    && symbol.binding != 0
                    && !symbol.name.contains(&b'@')
                {
                    return Some(LinkTarget::External(Binding::Runtime {
                        object,
                        symbol: id,
                    }));
                }
            }
        }
        (symbol.binding == 2).then_some(LinkTarget::WeakUndefined(symbol.name))
    }
}

fn own_definition(object: &Object<'_>, symbol: &Symbol<'_>) -> bool {
    // The link rejects duplicate strong definitions before resolving uses.
    symbol.section != UNDEF
        && (symbol.binding == 0 || (symbol.binding == 1 && !object.discards_symbol(symbol)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{InputPlan, Inputs};

    #[test]
    fn definition_queries_leave_external_targets_unresolved() {
        let plan = InputPlan::default();
        let selection = Inputs::select(&plan, None, false, false, false).unwrap();
        let exports = Exports::default();
        let weak = Symbol {
            name: b"missing",
            value: 0,
            size: 0,
            section: UNDEF,
            binding: 2,
            visibility: 0,
            kind: 0,
        };
        let objects = [Object {
            header: Default::default(),
            sections: Vec::new(),
            symbols: vec![
                Symbol {
                    binding: 0,
                    name: b"",
                    ..weak
                },
                weak,
            ],
            relocations: Default::default(),
            groups: Vec::new(),
        }];
        let symbols = LinkSymbols::new(&objects, &[], &selection.requirements, None, &exports);
        assert!(symbols.definition(0, 1).is_none());
        let GlobalSymbol::Undefined(target) = symbols.global_symbol(0, 1, &objects[0].symbols[1])
        else {
            panic!("expected an undefined symbol");
        };
        assert!(target.get().is_none());
        assert!(matches!(
            symbols.target_for(0, 1, 2, 0),
            Ok(LinkTarget::WeakUndefined(_))
        ));
        assert!(target.get().is_some());
    }
}
