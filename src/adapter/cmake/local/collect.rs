// Mitts Build — intern input IDs for a validated CMake plan.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{Collector, HashMap, HashSet, Snapshot, State, Unit};

impl Snapshot {
    // Number each input file once; every unit must agree on its hash.
    fn intern<'a>(
        &mut self,
        ids: &mut HashMap<String, u32>,
        inputs: impl ExactSizeIterator<Item = &'a (String, String)>,
    ) -> Option<Vec<u32>> {
        let mut refs = Vec::with_capacity(inputs.len());
        for (path, hash) in inputs {
            let id = match ids.get(path) {
                Some(&id) => id,
                None => {
                    let id = u32::try_from(self.files.len()).ok()?;
                    ids.insert(path.clone(), id);
                    self.files.push((path.clone(), hash.clone()));
                    id
                }
            };
            if self.files[id as usize].1 != *hash {
                return None;
            }
            refs.push(id);
        }
        Some(refs)
    }

    // `plain` names compiles that portable mode never maps. The regular path
    // accepts them from their depfile hashes alone, and so does the snapshot;
    // their index stays empty so a later mapping invalidates the unit.
    pub(super) fn collect(
        state: &State,
        collector: Collector,
        plain: &HashSet<String>,
    ) -> Option<Self> {
        let mut found = collector.found.into_inner().ok()?;
        if found.is_empty() {
            return None;
        }
        let mut ids = HashMap::new();
        let mut out = Self {
            generator: state.edges.get("build.ninja").cloned(),
            ..Self::default()
        };
        for (name, record) in &state.edges {
            let Some(key) = record.key.as_ref() else {
                continue;
            };
            let compile = if let Some(obs) = found.remove(name) {
                if record.preprocessed.as_ref()?.text != obs.search.digest
                    || !record.discovered.iter().eq(&obs.inputs)
                {
                    return None;
                }
                let refs = out.intern(&mut ids, obs.inputs.iter())?;
                let search = obs.search;
                for header in search.headers {
                    if !header.starts_with("external:") {
                        out.canonical.insert(header);
                    }
                }
                out.search.missing.extend(search.missing);
                out.search.dirs.extend(search.dirs);
                for (tool, stamp) in search.tools {
                    if out
                        .search
                        .tools
                        .insert(tool, stamp)
                        .is_some_and(|s| s != stamp)
                    {
                        return None;
                    }
                }
                Some((obs.index, refs))
            } else if record.preprocessed.is_none() && record.discovered.is_empty() {
                None
            } else if plain.contains(name) {
                Some((
                    String::new(),
                    out.intern(&mut ids, record.discovered.iter())?,
                ))
            } else {
                continue;
            };
            out.units.insert(
                name.clone(),
                Unit {
                    key: key.clone(),
                    outputs: record.outputs.clone(),
                    compile,
                },
            );
        }
        for list in [&mut out.search.missing, &mut out.search.dirs] {
            list.sort_unstable();
            list.dedup();
        }
        (!out.files.is_empty()).then_some(out)
    }
}
