// Mitts Build — rebase GCC include and inlining context on exact cache hits.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{Edge, Roots};

// A chain can refer to headers whose source excerpts changed even if the
// preprocessed program stayed identical. Only exact input keys use this codec.
const TAG: &str = "@mitts-gcc-chain-v1@\n";

pub(super) fn encode(
    roots: &Roots,
    edge: &Edge,
    log: &str,
    inputs: &[(String, String)],
) -> Option<String> {
    let source = edge.inputs.first()?;
    if !log.starts_with("In file included from ")
        || log.contains(['\x1b', '\u{fffd}', '\r'])
        || !log.contains(": warning: ")
    {
        return None;
    }
    let mut saw_source = false;
    let mut lines = Vec::new();
    for line in log.split_inclusive('\n') {
        let text = line.trim_start();
        let location = if let Some(rest) = line.strip_prefix("In file included from ") {
            rest
        } else if let Some(rest) = text.strip_prefix("from ") {
            rest
        } else if text.starts_with("inlined from ") {
            line.rsplit_once(" at ")?.1
        } else if line.starts_with('/') {
            line
        } else if line.starts_with("In function ")
            || text.starts_with('|')
            || text
                .split_once('|')
                .is_some_and(|(n, _)| n.trim().parse::<u32>().is_ok())
        {
            lines.push((line, String::new(), ""));
            continue;
        } else {
            return None;
        };
        let (path, rest) = location.split_once(':')?;
        if !path.starts_with('/') || !rest.as_bytes().first()?.is_ascii_digit() {
            return None;
        }
        inputs
            .binary_search_by(|(p, _)| p.as_str().cmp(path))
            .ok()?;
        saw_source |= path == source;
        let prefix = &line[..line.len() - location.len()];
        lines.push((prefix, roots.name(path), rest));
    }
    if !saw_source {
        return None;
    }
    for (prefix, _, suffix) in &lines {
        for (root, _) in &roots.roots {
            let dir = root.trim_end_matches('/');
            if prefix.contains(dir) || suffix.contains(dir) {
                return None;
            }
        }
    }
    Some(format!("{TAG}{}", serde_json::to_string(&lines).ok()?))
}

pub(super) fn decode(
    roots: &Roots,
    edge: &Edge,
    encoded: &str,
    inputs: &[(String, String)],
) -> Option<String> {
    let lines: Vec<(String, String, String)> =
        serde_json::from_str(encoded.strip_prefix(TAG)?).ok()?;
    let mut log = String::new();
    for (prefix, name, suffix) in lines {
        log.push_str(&prefix);
        if !name.is_empty() {
            log.push_str(&super::super::direct::expand(roots, &name)?);
            log.push(':');
        }
        log.push_str(&suffix);
    }
    (encode(roots, edge, &log, inputs)? == encoded).then_some(log)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebase_only_known_locations_and_require_tracked_headers() {
        let log = "In file included from /usr/include/x.h:8,\n\
                   from /old/a.cpp:1:\n\
                   In function 'void f()':\n\
                   inlined from 'void g()' at /old/a.cpp:4:5:\n\
                   /usr/include/x.h:8:2: warning: test\n";
        let tmp = tempfile::tempdir().unwrap();
        let case = |dir: &str| {
            std::fs::write(
                tmp.path().join("CMakeCache.txt"),
                format!("CMAKE_HOME_DIRECTORY:INTERNAL={dir}\n"),
            )
            .unwrap();
            let edge = Edge {
                inputs: vec![format!("{dir}/a.cpp")],
                ..Default::default()
            };
            let inputs = vec![
                (edge.inputs[0].clone(), "a".into()),
                ("/usr/include/x.h".into(), "b".into()),
            ];
            (Roots::load(tmp.path()).unwrap(), edge, inputs)
        };
        let (old, edge, inputs) = case("/old");
        let encoded = encode(&old, &edge, log, &inputs).unwrap();
        assert!(!encoded.contains("/old/"));
        assert!(encode(&old, &edge, log, &inputs[..1]).is_none());
        assert!(encode(&old, &edge, &log.replace("test", "/old/leak"), &inputs).is_none());
        let (new, edge, inputs) = case("/new");
        assert_eq!(
            decode(&new, &edge, &encoded, &inputs).unwrap(),
            log.replace("/old/", "/new/")
        );
        assert!(decode(&new, &edge, &encoded, &inputs[..1]).is_none());
    }
}
