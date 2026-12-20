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
        // CMake lists a generated file both relative to the build tree and
        // as an absolute implicit output. Count that file just once.
        let path = shared.build_dir.join(out);
        if outputs.any(|alias| shared.build_dir.join(alias) != path) {
            continue;
        }
        if let Ok(meta) = path.metadata() {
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
    use super::super::{cost, critical_paths, EdgeRecord, HashMap};
    use super::*;

    #[test]
    fn a_small_source_can_have_a_large_generated_body() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        std::fs::write(path.join("tiny.cc"), "#include \"table.inc\"\n").unwrap();
        std::fs::write(path.join("normal.cc"), vec![b' '; 4096]).unwrap();
        let manifest = super::super::super::ninja::parse_str(
            "rule CXX_COMPILER__demo\n  command = c++ -c $in -o $out\n\
             rule gen\n  command = gen $out\n\
             build table.inc: gen\n\
             build tiny.o: CXX_COMPILER__demo tiny.cc || table.inc\n\
             build normal.o: CXX_COMPILER__demo normal.cc\n\
             build all: phony tiny.o normal.o\n",
        )
        .unwrap();
        let producers = super::super::super::graph::producers(&manifest).unwrap();
        let plan =
            super::super::super::graph::plan(&manifest, &producers, &["all".into()], path).unwrap();
        let shared = Shared {
            roots: None,
            linker: None,
            manifest: &manifest,
            producers: &producers,
            build_dir: path,
            store: None,
            pool: None,
            hasher: &Default::default(),
            previous: &HashMap::new(),
            console: false,
            trusted: &Default::default(),
        };
        let paths = critical_paths(&shared, &plan);
        let tiny = producers["tiny.o"];
        let normal = producers["normal.o"];
        assert!(paths[&tiny].path < paths[&normal].path);
        assert_eq!(bonus(&shared, tiny), 0);
        std::fs::write(path.join("table.inc"), vec![b' '; 150_000]).unwrap();
        assert!(paths[&tiny].path + bonus(&shared, tiny) > paths[&normal].path);
        let mut aliases = producers.clone();
        let absolute = path.join("table.inc").display().to_string();
        aliases.insert(absolute, producers["table.inc"]);
        let aliased = Shared {
            roots: None,
            producers: &aliases,
            ..shared
        };
        assert_eq!(bonus(&aliased, tiny), bonus(&shared, tiny));
        let measured = HashMap::from([(
            "tiny.o".to_string(),
            EdgeRecord {
                compile_us: Some(123),
                ..Default::default()
            },
        )]);
        let known = Shared {
            previous: &measured,
            ..shared
        };
        assert_eq!(bonus(&known, tiny), 0);
        assert_eq!(cost(&known, tiny), 123);
    }

    #[test]
    fn only_count_distinct_relative_literal_includes() {
        let text = b"#include \"a/b.inc\"\n#include <a/b.inc>\n#include OTHER\n\
                     #include \"/other.inc\"\n#include \"../out.inc\"\n// #include \"x.inc\"";
        assert_eq!(includes(text), HashSet::from(["a/b.inc"]));
    }
}
