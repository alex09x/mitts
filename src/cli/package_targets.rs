/*
 * Mitts Build — targets of a published package
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Cargo leaves out of the published manifest every `[lib]`, `[[bin]]`, `[[example]]`,
//! `[[test]]` and `[[bench]]` whose source file the package does not contain: a manifest
//! that names a missing target cannot be built from the registry (docs.rs refuses it).

/// (manifest key, the word Cargo's warning uses, default directory for a named target)
const KINDS: [(&str, &str, &str); 5] = [
    ("lib", "library", ""),
    ("bin", "binary", "src/bin"),
    ("example", "example", "examples"),
    ("test", "test", "tests"),
    ("bench", "benchmark", "benches"),
];

fn clean(path: &str) -> String {
    let path = path.replace('\\', "/");
    path.trim_start_matches("./").to_owned()
}

/// The files a target may be read from: its `path`, or where Cargo looks for its name.
fn candidates(kind: &str, dir: &str, target: &toml::Table, package: &str) -> Vec<String> {
    if let Some(path) = target.get("path").and_then(toml::Value::as_str) {
        return vec![clean(path)];
    }
    let name = target.get("name").and_then(toml::Value::as_str);
    match (kind, name) {
        ("lib", _) => vec!["src/lib.rs".into()],
        (_, None) => Vec::new(),
        (_, Some(name)) => {
            let mut paths = Vec::new();
            if kind == "bin" && name == package {
                paths.push("src/main.rs".into());
            }
            paths.push(format!("{dir}/{name}.rs"));
            paths.push(format!("{dir}/{name}/main.rs"));
            paths
        }
    }
}

/// Whether a target stays: one of its files is in the package. A warning when it does not.
fn keep(
    word: &str,
    kind: &str,
    dir: &str,
    target: &toml::Table,
    package: &str,
    included: &dyn Fn(&str) -> bool,
) -> Result<(), String> {
    let paths = candidates(kind, dir, target, package);
    if paths.is_empty() || paths.iter().any(|path| included(path)) {
        return Ok(());
    }
    let name = target
        .get("name")
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| package.replace('-', "_"));
    Err(format!(
        "ignoring {word} `{name}` as `{}` is not included in the published package",
        paths[0]
    ))
}

/// Drops the targets whose files are not `included`; returns a warning for each.
pub fn prune(
    table: &mut toml::Table,
    package: &str,
    included: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let mut warnings = Vec::new();
    for (kind, word, dir) in KINDS {
        let Some(value) = table.get_mut(kind) else {
            continue;
        };
        if let Some(target) = value.as_table() {
            if let Err(warning) = keep(word, kind, dir, target, package, included) {
                warnings.push(warning);
                table.remove(kind);
            }
        } else if let Some(targets) = value.as_array_mut() {
            targets.retain(|target| {
                let Some(target) = target.as_table() else {
                    return true;
                };
                keep(word, kind, dir, target, package, included)
                    .map_err(|warning| warnings.push(warning))
                    .is_ok()
            });
            if targets.is_empty() {
                table.remove(kind);
            }
        }
    }
    warnings
}
