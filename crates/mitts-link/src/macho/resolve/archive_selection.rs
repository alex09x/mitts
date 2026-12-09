/*
 * Mitts Link — Ordered Mach-O archive member selection
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use crate::bytes::Result;

use super::{defines, label, objc, Archive, Inputs, Object, Options, SymbolKind};

type MemberId = (usize, usize);

#[derive(Default)]
struct Selection {
    providers: HashMap<Vec<u8>, Vec<MemberId>>,
    required: HashSet<Vec<u8>>,
    ready: BinaryHeap<Reverse<(usize, MemberId)>>,
    queued: HashMap<MemberId, usize>,
    loaded: HashSet<MemberId>,
}

pub(super) fn extract(
    inputs: &mut Inputs,
    mut archives: Vec<Archive>,
    options: &Options,
) -> Result<()> {
    let mut selection = Selection::default();
    let mut next_pass = 0;
    selection.index(inputs, &archives, 0, next_pass);
    if !options.dylib {
        selection.require(&options.entry, inputs, 0, None);
    }
    if let Some(exports) = &options.exports {
        for name in exports {
            selection.require(name, inputs, 0, None);
        }
    }
    for object in &inputs.objects {
        selection.references(object, inputs, 0, None);
    }
    let mut processed = 0;
    let mut linked: HashSet<_> = options.inputs.iter().cloned().collect();
    loop {
        let mut directives = Vec::new();
        for object in &inputs.objects[processed..] {
            object.append_auto_link(&mut directives)?;
        }
        processed = inputs.objects.len();
        let existing = archives.len();
        for directive in directives {
            if linked.insert(directive.clone()) {
                inputs.load_input(&directive, options, &mut archives, true)?;
            }
        }
        selection.index(inputs, &archives, existing, next_pass);
        for object in &inputs.objects[processed..] {
            selection.references(object, inputs, next_pass, None);
        }
        if let Some(current) = drain_pass(&mut selection, inputs, &mut archives)? {
            next_pass = current + 1;
        }
        if processed != inputs.objects.len() || !selection.ready.is_empty() {
            continue;
        }
        // Give archive definitions priority over synthesized selector stubs.
        if !objc::needs_stubs(inputs) {
            return Ok(());
        }
        selection.require(objc::MESSAGE_SENDER, inputs, next_pass, None);
        if !selection.ready.is_empty() {
            continue;
        }
        objc::install(inputs)?;
        let Some(object) = inputs.objects.get(processed) else {
            return Ok(());
        };
        selection.references(object, inputs, next_pass, None);
    }
}

fn drain_pass(
    selection: &mut Selection,
    inputs: &mut Inputs,
    archives: &mut [Archive],
) -> Result<Option<usize>> {
    let Some(&Reverse((current, _))) = selection.ready.peek() else {
        return Ok(None);
    };
    let mut open_archive: Option<usize> = None;
    while selection
        .ready
        .peek()
        .is_some_and(|Reverse((pass, _))| *pass == current)
    {
        let Reverse((pass, id @ (archive, member))) = selection.ready.pop().unwrap();
        if selection.queued.get(&id) != Some(&pass) {
            continue;
        }
        selection.queued.remove(&id);
        let entry = &archives[archive].members[member];
        if !entry.names.iter().any(|name| selection.needs(name, inputs)) {
            continue;
        }
        selection.loaded.insert(id);
        if let Some(previous) = open_archive.replace(archive).filter(|&old| old != archive) {
            archives[previous].finish_reads()?;
        }
        let object = archives[archive].load(member)?;
        let mut expected: HashSet<_> = archives[archive].members[member]
            .names
            .iter()
            .map(Vec::as_slice)
            .filter(|name| selection.needs(name, inputs))
            .collect();
        for symbol in &object.symbols {
            if symbol.external && defines(symbol) {
                expected.remove(symbol.name.as_slice());
            }
        }
        if let Some(name) = expected.into_iter().min() {
            return Err(format!(
                "{}: stale Mach-O archive index for {}",
                object.name,
                label(name)
            ));
        }
        let has_auto_link = !object.auto_link.is_empty();
        inputs.include(object)?;
        selection.references(
            inputs.objects.last().expect("included object"),
            inputs,
            pass,
            Some(id),
        );
        if has_auto_link {
            // A selected member can bring in another object that supplies
            // definitions before the next member is considered.
            break;
        }
    }
    if let Some(archive) = open_archive {
        archives[archive].finish_reads()?;
    }
    Ok(Some(current))
}

impl Selection {
    fn index(&mut self, inputs: &Inputs, archives: &[Archive], start: usize, pass: usize) {
        for (archive, input) in archives.iter().enumerate().skip(start) {
            for (member, entry) in input.members.iter().enumerate() {
                for name in &entry.names {
                    let id = (archive, member);
                    self.providers.entry(name.clone()).or_default().push(id);
                    if self.needs(name, inputs) && self.queued.get(&id) != Some(&pass) {
                        self.queued.insert(id, pass);
                        self.ready.push(Reverse((pass, id)));
                    }
                }
            }
        }
    }

    fn needs(&self, name: &[u8], inputs: &Inputs) -> bool {
        self.required.contains(name) && !inputs.definitions.contains_key(name)
    }

    fn references(
        &mut self,
        object: &Object,
        inputs: &Inputs,
        pass: usize,
        after: Option<MemberId>,
    ) {
        for symbol in &object.symbols {
            if symbol.external && symbol.kind == SymbolKind::Undefined && !symbol.weak {
                self.require(&symbol.name, inputs, pass, after);
            }
        }
    }

    fn require(&mut self, name: &[u8], inputs: &Inputs, pass: usize, after: Option<MemberId>) {
        if inputs.definitions.contains_key(name) || !self.required.insert(name.to_vec()) {
            return;
        }
        for &id in self.providers.get(name).into_iter().flatten() {
            if self.loaded.contains(&id) {
                continue;
            }
            // Earlier members would have been passed already in a sequential
            // scan. Consider them only after the rest of the current pass.
            let pass = pass + usize::from(after.is_some_and(|member| id <= member));
            if self.queued.get(&id).is_none_or(|&earlier| pass < earlier) {
                self.queued.insert(id, pass);
                self.ready.push(Reverse((pass, id)));
            }
        }
    }
}
