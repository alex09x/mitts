// Mitts Build — verify generated include paths after a fresh GCC pass.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{Edge, Probe, Roots, Sha256, Shared};
use std::io::Read;

// Some generators write an absolute #include or define the filename in
// a macro. Only abstract the spelling of a dependency GCC actually read.
// The normalized preprocessed program (including line markers), driver,
// flags, and all other input hashes remain part of the lookup.
pub(super) fn key(
    shared: &Shared<'_>,
    edge: &Edge,
    probe: &Probe,
    inputs: &[(String, String)],
) -> Option<String> {
    let roots = shared.roots.as_ref()?;
    let mut replacements = Vec::new();
    for (i, (path, hash)) in inputs.iter().enumerate() {
        if !path.starts_with(shared.build_dir.to_str()?)
            || !roots.name(path).starts_with("/mitts/build/")
        {
            continue;
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .ok()?
            .take(65537)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() > 65536 || Sha256::digest(&bytes) != *hash {
            return None;
        }
        if let Some(value) = normalized(roots, std::str::from_utf8(&bytes).ok()?, inputs) {
            replacements.push((i, value));
        }
    }
    if replacements.is_empty() {
        return None;
    }
    let mut adjusted = inputs.to_vec();
    for (i, hash) in replacements {
        adjusted[i].1 = hash;
    }
    let digest = roots.key(shared, probe, &adjusted, edge)?;
    Some(Sha256::digest(format!("generated-v1:{digest}").as_bytes()))
}

fn normalized(roots: &Roots, text: &str, inputs: &[(String, String)]) -> Option<String> {
    let mut edits = Vec::new();
    let mut start = 0;
    let mut retained = 0;
    for line in text.split_inclusive('\n') {
        let (body, _) = line.split_at(line.trim_end_matches(['\r', '\n']).len());
        let prefix = start;
        start += line.len();
        let (head, file) = if let Some(rest) = body.strip_prefix("#include <") {
            // Unity builds can use absolute angle includes. Do not treat
            // arbitrary comparisons or macro values as include directives.
            let file = rest.strip_suffix('>')?;
            if file.contains('>') {
                return None;
            }
            ("#include ", file)
        } else if let Some((head, rest)) = body.split_once('"') {
            (head, rest.strip_suffix('"')?)
        } else {
            continue;
        };
        if !file.starts_with('/') {
            continue;
        }
        if head != "#include " {
            let name = head.strip_prefix("#define ")?.strip_suffix(' ')?;
            if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return None;
            }
        }
        let label = roots.name(file);
        if label.starts_with("external:") {
            continue;
        }
        inputs
            .binary_search_by(|(p, _)| p.as_str().cmp(file))
            .ok()?;
        let from = prefix + head.len() + 1;
        edits.push((&text[retained..from], label));
        retained = from + file.len();
    }
    if edits.is_empty() {
        return None;
    }
    let encoded = serde_json::to_vec(&(edits, &text[retained..])).ok()?;
    Some(format!("generated:{}", Sha256::digest(&encoded)))
}
