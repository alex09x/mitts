/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Package ids as Cargo writes them.

use std::path::Path;

/// The `path+file://` URL of a local directory as Cargo writes it: forward slashes, a Windows
/// drive path behind a third slash (`path+file:///C:/w/app`) and without the `\\?\` prefix
/// `canonicalize` adds there, and `%23` for a `#`, which begins the fragment.
pub fn path_source_url(dir: &Path) -> String {
    let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    match url::Url::from_file_path(&dir) {
        Ok(url) => format!("path+{url}"),
        Err(()) => format!("path+file://{}", dir.display()),
    }
}

/// The source in a plan's package id, `name@version (source)`; none for a local package.
pub fn source(internal_id: &str) -> Option<String> {
    internal_id
        .split_once(" (")
        .and_then(|(_, source)| source.strip_suffix(')'))
        .map(str::to_string)
}

/// Cargo's id for a package of a plan: `<source>#<name>@<version>`, with the directory of the
/// `manifest` as the source of a local package.
pub fn of(internal_id: &str, name: &str, version: &str, manifest: &Path) -> String {
    let source = source(internal_id).unwrap_or_else(|| {
        let dir = manifest.parent().unwrap_or(Path::new("."));
        path_source_url(&dir.canonicalize().unwrap_or(dir.to_path_buf()))
    });
    // The commit of a git source is what the lock pins and no part of the id.
    let source = source.split('#').next().unwrap_or(&source);
    // The name is left out when the URL's last path segment already is the name
    // (`path+file:///w/app#0.3.0`).
    let url_path = source.split('?').next().unwrap_or(source);
    if url_path.trim_end_matches('/').rsplit('/').next() == Some(name) {
        format!("{source}#{version}")
    } else {
        format!("{source}#{name}@{version}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_commit_of_a_git_package_is_no_part_of_its_id() {
        let git = "git+https://example.com/x?branch=a%2Fb";
        for (name, end) in [("y", "y@0.2.0"), ("x", "0.2.0")] {
            let internal = format!("{name}@0.2.0 ({git}#abc123)");
            let id = of(&internal, name, "0.2.0", Path::new("Cargo.toml"));
            assert_eq!(id, format!("{git}#{end}"));
        }
    }
}
