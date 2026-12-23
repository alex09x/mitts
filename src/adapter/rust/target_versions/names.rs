/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the names in `deps` and `examples` say of the versions of a file.

/// `name` up to its first dot when it ends in a `-<16 hex digits>` key: `librand-<key>` for
/// `librand-<key>.rlib`, `.d`, `.rmeta` or `.dSYM`.
pub(super) fn versioned_stem(name: &str) -> Option<&str> {
    let stem = name.split('.').next()?;
    let (head, key) = stem.rsplit_once('-')?;
    (!head.is_empty() && key.len() == 16 && key.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some(stem)
}

/// Whether a file with this name is one version of an output.
pub(crate) fn is_version(name: &str) -> bool {
    versioned_stem(name).is_some()
}

pub(super) fn head(stem: &str) -> &str {
    stem.rsplit_once('-').map_or(stem, |(head, _)| head)
}

pub(super) fn key(stem: &str) -> &str {
    stem.rsplit_once('-').map_or("", |(_, key)| key)
}

/// What a name is a version of, and which version: (`librand`, `<key>`) for
/// `librand-<key>.rlib`. The object files rustc leaves in `deps` for debug info
/// (`app.<codegen unit>.<session>.rcgu.o` on macOS, `.rcgu.dwo` with split DWARF) are told
/// apart by the compile they come from, whose name is their last part: a program's carry no
/// key, and a library's (`app-<key>.<codegen unit>...`) one that an edit does not change.
pub(super) fn version_of(name: &str) -> Option<(String, String)> {
    let stem = versioned_stem(name);
    let compile = name
        .strip_suffix(".rcgu.o")
        .or_else(|| name.strip_suffix(".rcgu.dwo"))
        .and_then(crate_and_session);
    match (compile, stem) {
        (Some((_, session)), Some(stem)) => Some((
            format!("{}-.rcgu", head(stem)),
            format!("{}.{session}", key(stem)),
        )),
        (Some((krate, session)), None) => Some((format!("{krate}.rcgu"), session.to_string())),
        (None, Some(stem)) => Some((head(stem).to_string(), key(stem).to_string())),
        (None, None) => None,
    }
}

/// Whether the name of an object says which compile it comes from.
pub(crate) fn names_its_compile(object: &str) -> bool {
    let name = object.strip_suffix(".rcgu.o");
    name.is_some_and(|name| crate_and_session(name).is_some())
}

/// `<crate>.<codegen unit>.<session>`, the name of an object without its extensions.
fn crate_and_session(object: &str) -> Option<(&str, &str)> {
    let mut parts = object.split('.');
    let (krate, cgu, session) = (parts.next()?, parts.next()?, parts.next()?);
    let whole = parts.next().is_none() && [krate, cgu, session].iter().all(|p| !p.is_empty());
    whole.then_some((krate, session))
}
