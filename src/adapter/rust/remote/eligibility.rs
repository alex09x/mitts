// Mitts Build — what may travel through the S3 remote cache
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::super::{dag_cache::ExecutionContext, types::PlannedCompilationUnit};
use crate::core::action_cache::CachedOutput;

const LIMIT: u64 = 64 * 1024 * 1024;

/// The Rust flags target units get, in the precedence the key reads them
/// (`CARGO_ENCODED_RUSTFLAGS`, then `RUSTFLAGS`, then configuration).
pub(super) fn effective_rustflags(config: Vec<String>) -> Vec<String> {
    if let Ok(encoded) = std::env::var("CARGO_ENCODED_RUSTFLAGS") {
        encoded
            .split('\x1f')
            .filter(|f| !f.is_empty())
            .map(str::to_string)
            .collect()
    } else if let Ok(flags) = std::env::var("RUSTFLAGS") {
        flags.split_whitespace().map(str::to_string).collect()
    } else {
        config
    }
}

/// A flag whose effect depends on the building machine although its spelling does not:
/// `-C target-cpu=native` (and `target-feature` lists that name `native`).
pub(super) fn host_specific(flag: &str) -> bool {
    let value = flag
        .trim_start_matches("-C")
        .trim_start_matches("--codegen");
    let value = value.trim_start_matches(['=', ' ']);
    matches!(
        value.split_once('='),
        Some(("target-cpu" | "target-feature", v)) if v.split(',').any(|p| p.trim_start_matches(['+', '-']) == "native")
    )
}

/// Spellings of this machine's paths that must not appear in published bytes: the package's
/// source directory and the directory holding it (every registry or git source), and the
/// target and cache directories. An output naming one would point the reader at a file of the
/// writer, so it stays local. The home directory is not one of them: rustc records the
/// toolchain's own `rust-src` path, which names the same standard library on every machine
/// with that toolchain.
pub(super) fn host_paths(ctx: &ExecutionContext<'_>, unit: &PlannedCompilationUnit) -> Vec<String> {
    let mut paths: Vec<std::path::PathBuf> = Vec::new();
    if let Some(dir) = unit.manifest_path.parent() {
        paths.push(dir.to_path_buf());
        if let Some(sources) = dir.parent() {
            paths.push(sources.to_path_buf());
        }
    }
    paths.push(ctx.target_dir.to_path_buf());
    paths.push(crate::core::cache_root::resolve(
        ctx.opt.cache_dir.as_deref(),
    ));
    paths.push(crate::core::cache_root::from_cas_root(ctx.cas.root()));
    let mut spellings: Vec<String> = paths
        .iter()
        .flat_map(|p| [Some(p.clone()), p.canonicalize().ok()])
        .flatten()
        .map(|p| {
            p.to_string_lossy()
                .trim_end_matches(['/', '\\'])
                .to_string()
        })
        .filter(|s| s.len() > 1)
        .collect();
    spellings.sort();
    spellings.dedup();
    spellings
}

/// An entry the bucket may carry: one rlib, at most one rmeta, and the unit's unpacked
/// DWARF (`.dwo` files under the debug-info prefix), each a plain file name of bounded size.
pub(super) fn valid(outputs: &[CachedOutput]) -> bool {
    let mut lib = false;
    let mut meta = false;
    let debuginfo = super::super::split_debuginfo::PREFIX;
    for o in outputs {
        let Some(path) = o.relative_path.to_str() else {
            return false;
        };
        let (dwo, name) = match path
            .strip_prefix(debuginfo)
            .and_then(|r| r.strip_prefix('/'))
        {
            Some(name) => (true, name),
            None => (false, path),
        };
        if o.executable
            || o.file_size == 0
            || o.file_size > LIMIT
            || o.cas_hash.len() != 64
            || !o.cas_hash.bytes().all(|b| b.is_ascii_hexdigit())
            || name.starts_with('.')
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        {
            return false;
        }
        match (dwo, name.rsplit_once('.').map(|(_, e)| e)) {
            (true, Some("dwo")) => {}
            (false, Some("rlib")) if !lib && name.starts_with("lib") => lib = true,
            (false, Some("rmeta")) if !meta && name.starts_with("lib") => meta = true,
            _ => return false,
        }
    }
    lib
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_flags_that_name_the_host_cpu_keep_the_bucket_away() {
        for flag in [
            "-Ctarget-cpu=native",
            "target-cpu=native",
            "-C target-cpu=native",
            "--codegen=target-cpu=native",
            "-Ctarget-feature=+avx2,+native",
        ] {
            assert!(host_specific(flag), "{flag}");
        }
        for flag in [
            "-Csymbol-mangling-version=v0",
            "--cfg",
            "tokio_unstable",
            "-Ctarget-cpu=x86-64-v3",
            "-Lnative=/usr/lib",
            "-lnative_lib",
        ] {
            assert!(!host_specific(flag), "{flag}");
        }
    }

    fn output(path: &str) -> CachedOutput {
        CachedOutput {
            relative_path: path.into(),
            cas_hash: "a".repeat(64),
            file_size: 1,
            executable: false,
        }
    }

    #[test]
    fn a_library_travels_with_its_metadata_and_split_dwarf_and_nothing_else() {
        let ok = |paths: &[&str]| valid(&paths.iter().map(|p| output(p)).collect::<Vec<_>>());
        assert!(ok(&["libserde-1a.rlib"]));
        assert!(ok(&[
            "libserde-1a.rlib",
            "libserde-1a.rmeta",
            "debuginfo-out/serde-1a.serde.2b-cgu.00.rcgu.dwo",
            "debuginfo-out/serde-1a.serde.2b-cgu.01.rcgu.dwo",
        ]));
        for bad in [
            &["libserde-1a.rmeta"][..],
            &["libserde-1a.rlib", "libother-2b.rlib"],
            &["libserde-1a.rlib", "serde-1a.serde.2b-cgu.00.rcgu.dwo"],
            &["libserde-1a.rlib", "debuginfo-out/serde.o"],
            &["libserde-1a.rlib", "debuginfo-out/sub/x.dwo"],
            &["libserde-1a.rlib", "debuginfo-out/../x.dwo"],
            &["libserde-1a.rlib", "debuginfo-out/.x.dwo"],
            &["libserde-1a.rlib", "debuginfo-out/libx.rlib"],
            &["serde-1a.rlib"],
        ] {
            assert!(!ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn build_script_outputs_hash_alike_in_caches_at_different_paths() {
        let free = |data: &[u8], root: &str| {
            super::super::cache_free(data, &[root.as_bytes().to_vec()]).into_owned()
        };
        let a = free(
            b"\0/w/cache/sources/ring-0.17.14/x.c\0/w/cache/sources\0",
            "/w/cache",
        );
        let b = free(
            b"\0/r/c2/sources/ring-0.17.14/x.c\0/r/c2/sources\0",
            "/r/c2",
        );
        assert_eq!(a, b);
        assert_eq!(&a[..14], b"\0<mitts-cache>");
        assert_ne!(
            a,
            free(
                b"\0/r/c2/sources/ring-0.17.15/x.c\0/r/c2/sources\0",
                "/r/c2"
            )
        );
        assert!(matches!(
            super::super::cache_free(b"no path", &[b"/w/cache".to_vec()]),
            std::borrow::Cow::Borrowed(_)
        ));
    }
}
