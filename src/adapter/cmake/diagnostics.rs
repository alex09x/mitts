// Mitts Build — rebase plain GCC source diagnostics for CMake worktrees.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::ninja::Edge;
use super::portable::Roots;
use super::{job::Shared, preprocess::Probe, state::EdgeRecord};

mod include_chain;

// Only replay a warning we could rebase for this exact source and object.
// The caller still checks the local object's bytes and current GCC output.
pub(super) fn replay(
    shared: &Shared<'_>,
    edge: &Edge,
    probe: &Probe,
    previous: &EdgeRecord,
) -> Option<String> {
    let proof = previous.preprocessed.as_ref()?;
    if !proof.diagnostics {
        return Some(String::new());
    }
    let roots = shared.roots.as_ref()?;
    let key = roots.key(shared, probe, &previous.discovered, edge)?;
    let entry = shared.store?.ac.get(&key).ok()??;
    let [obj] = entry.outputs.as_slice() else {
        return None;
    };
    if entry.action_key != key
        || entry.exit_code != 0
        || !entry.stderr.is_empty()
        || entry.stdout.is_empty()
        || obj.relative_path != std::path::Path::new(edge.outputs.first()?)
        || obj.cas_hash != proof.object
    {
        return None;
    }
    roots.decode_diagnostics(edge, &entry.stdout)
}

// Only transform the filename at the beginning of a diagnostic. Preserve the
// compiler's source excerpt, caret alignment and message verbatim. Reject
// unrecognized output instead of hiding it or leaking the first checkout.
const MARKER: &str = "@mitts-source@:";

impl Roots {
    pub(super) fn encode_output(
        &self,
        edge: &Edge,
        log: &str,
        inputs: &[(String, String)],
    ) -> Option<String> {
        self.encode_diagnostics(edge, log)
            .or_else(|| include_chain::encode(self, edge, log, inputs))
    }

    pub(super) fn decode_output(
        &self,
        edge: &Edge,
        log: &str,
        inputs: &[(String, String)],
    ) -> Option<String> {
        self.decode_diagnostics(edge, log)
            .or_else(|| include_chain::decode(self, edge, log, inputs))
    }

    pub fn encode_diagnostics(&self, edge: &Edge, log: &str) -> Option<String> {
        if log.is_empty() {
            return Some(String::new());
        }
        let src = edge.inputs.first()?;
        if !self.name(src).starts_with("/mitts/src/")
            || log.contains(MARKER)
            || log.contains(['\x1b', '\u{fffd}', '\r'])
            || !log.contains(": warning: ")
        {
            return None;
        }
        let mut encoded = String::new();
        for line in log.split_inclusive('\n') {
            if let Some(rest) = line.strip_prefix(src).and_then(|s| s.strip_prefix(':')) {
                encoded.push_str(MARKER);
                encoded.push_str(rest);
            } else if line.trim_start().starts_with('|')
                || line
                    .split_once('|')
                    .is_some_and(|(n, _)| n.trim().parse::<u32>().is_ok())
            {
                encoded.push_str(line);
            } else {
                return None;
            }
        }
        if self
            .roots
            .iter()
            .any(|(root, _)| encoded.contains(root.trim_end_matches('/')))
        {
            return None;
        }
        Some(encoded)
    }

    pub fn decode_diagnostics(&self, edge: &Edge, log: &str) -> Option<String> {
        if log.is_empty() {
            return Some(String::new());
        }
        let src = edge.inputs.first()?;
        let mut decoded = String::new();
        for line in log.split_inclusive('\n') {
            if let Some(rest) = line.strip_prefix(MARKER) {
                decoded.push_str(src);
                decoded.push(':');
                decoded.push_str(rest);
            } else {
                decoded.push_str(line);
            }
        }
        (self.encode_diagnostics(edge, &decoded)? == log).then_some(decoded)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn only_source_locations_are_rewritten() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("CMakeCache.txt"),
            "CMAKE_HOME_DIRECTORY:INTERNAL=/src\n",
        )
        .unwrap();
        let roots = Roots::load(tmp.path()).unwrap();
        let edge = Edge {
            inputs: vec!["/src/a.cpp".into()],
            ..Default::default()
        };
        let warning = "/src/a.cpp:7:2: warning: unused value\n  7 | example();\n    | ^\n";
        let encoded = roots.encode_diagnostics(&edge, warning).unwrap();
        assert!(!encoded.contains("/src/"));
        assert_eq!(roots.decode_diagnostics(&edge, &encoded).unwrap(), warning);
        assert!(roots
            .encode_diagnostics(&edge, "/src/header.h:2: warning: value")
            .is_none());
        assert!(roots
            .encode_diagnostics(&edge, "/src/a.cpp:2: warning: /src/data")
            .is_none());
        assert!(roots
            .encode_diagnostics(&edge, "unstructured output")
            .is_none());
    }
}
