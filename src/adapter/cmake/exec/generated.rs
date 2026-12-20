// Mitts Build — estimate work in short C++ sources with generated includes.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::super::classify::{edge_kind, Kind};
use super::Shared;
use std::collections::HashSet;
use std::io::Read;
use std::path::{Component, Path};

// This affects the order of already-ready jobs only. It never changes
// dependency discovery, freshness or the flags passed to the compiler.
pub(super) fn bonus(shared: &Shared<'_>, index: usize) -> u64 {
    let edge = &shared.manifest.edges[index];
    if edge_kind(edge) != Kind::Compile || shared.previous.contains_key(&edge.outputs[0]) {
        return 0;
    }
    let Some(source) = edge.inputs.first() else {
        return 0;
    };
    let path = shared.build_dir.join(source);
    let limit = 64 * 1024;
    if !path
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= limit)
    {
        return 0;
    }
    let mut bytes = Vec::new();
    let Ok(file) = std::fs::File::open(path) else {
        return 0;
    };
    if file.take(limit).read_to_end(&mut bytes).is_err() {
        return 0;
    }

    // Table generators may have finished since the critical paths were
    // calculated. Only stat outputs in this graph, never a source-supplied path.
    let mut total = 0u64;
    for include in includes(&bytes) {
        let mut outputs = shared
            .producers
            .keys()
            .filter(|out| out.ends_with(include) && Path::new(out).ends_with(include));
        let Some(out) = outputs.next() else {
            continue;
        };
        if outputs.next().is_some() {
            continue;
        }
        if let Ok(meta) = shared.build_dir.join(out).metadata() {
            total = total.saturating_add(meta.len());
        }
    }
    // Give expanded tables a quarter of the weight of handwritten code,
    // capped to avoid starving unrelated generator chains.
    total.min(1024 * 1024) * 10
}

fn includes(bytes: &[u8]) -> HashSet<&str> {
    if memchr::memmem::find(bytes, b".inc").is_none() {
        return HashSet::new();
    }
    let mut names = HashSet::new();
    for line in bytes.split(|b| *b == b'\n') {
        let Ok(line) = std::str::from_utf8(line) else {
            continue;
        };
        let Some(arg) = line.trim_start().strip_prefix("#include") else {
            continue;
        };
        let arg = arg.trim_start();
        let pair = arg
            .strip_prefix('"')
            .and_then(|s| s.split_once('"'))
            .or_else(|| arg.strip_prefix('<').and_then(|s| s.split_once('>')));
        if let Some((name, _)) = pair {
            if name.ends_with(".inc")
                && Path::new(name)
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
            {
                names.insert(name);
            }
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_count_distinct_relative_literal_includes() {
        let text = b"#include \"a/b.inc\"\n#include <a/b.inc>\n#include OTHER\n\
                     #include \"/other.inc\"\n#include \"../out.inc\"\n// #include \"x.inc\"";
        assert_eq!(includes(text), HashSet::from(["a/b.inc"]));
    }
}
