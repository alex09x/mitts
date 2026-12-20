// Mitts Build — S3 remote cache
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

mod bound;
mod eligibility;
mod metadata_section;

pub(super) use bound::bound_hash;

use super::{dag_cache::ExecutionContext, split_dwarf_dir, types::PlannedCompilationUnit};
use crate::core::{
    action_cache::{ActionCacheEntry, CachedOutput},
    hash::Sha256,
    s3::{Failure, Store},
};
use anyhow::{ensure, Result};
use eligibility::{effective_rustflags, host_paths, host_specific, valid};

/// Largest action record read: one line per output, and a unit with split DWARF has one
/// `.dwo` file per codegen unit.
const RECORD_LIMIT: u64 = 256 * 1024;

pub(super) fn enabled() -> bool {
    matches!(
        std::env::var("MITTS_S3_MODE").as_deref(),
        Ok("read-only" | "write-only" | "read-write")
    )
}

/// The stable source root of a unit whose outputs may travel through the bucket: a library from
/// an immutable registry or git package. Its dependencies, build-script results, tracked
/// environment and flags are all in its key, so another machine computes the same key only for
/// the same inputs; one that differs misses. What the key cannot vouch for is refused where it
/// is known: host CPU flags and wrappers in [`store`], checkout-tied keys, and outputs that name
/// a path of this machine in [`publish`]. Unpacked DWARF names the cache's `.dwo` directory
/// through a root of fixed length that publication and import swap ([`split_dwarf_dir`]).
pub(super) fn portable_root(unit: &PlannedCompilationUnit) -> Option<String> {
    stable_source(unit).filter(|_| matches!(unit.kind.as_str(), "lib" | "rlib"))
}

/// The path rustc compiles an immutable package's library or proc macro under while S3 is on.
/// A proc macro stays local, but the libraries that use it are keyed by its bytes (it has no
/// `.rmeta` to bind, see `bind_interface_digest`): those must not name this machine either.
pub(super) fn stable_source(unit: &PlannedCompilationUnit) -> Option<String> {
    if !portable_dwarf(unit) || !matches!(unit.kind.as_str(), "lib" | "rlib" | "proc-macro") {
        return None;
    }
    Some(format!(
        "/mitts/registry/{}-{}",
        unit.package_name, unit.version
    ))
}

/// Whether a unit with unpacked DWARF keeps the cache out of its key and names its `.dwo`
/// directory through [`split_dwarf_dir`]: any unit of an immutable package while S3 is on.
/// Most never travel, but their keys are part of the keys of the libraries that use them.
pub(super) fn portable_dwarf(unit: &PlannedCompilationUnit) -> bool {
    enabled() && !unit.is_workspace && !super::unit_inputs::is_mutable_unit(unit)
}

/// A flag added to `CARGO_ENCODED_RUSTFLAGS` for the build script of an immutable package while
/// S3 is on. Scripts such as rustix's compile probes with rustc into `OUT_DIR`, and rustc
/// records its working directory (the package's sources in this cache) in the probe's hash;
/// with the sources' stable path the probe is the same in every cache, like the library.
pub(super) fn script_rustflag(unit: &PlannedCompilationUnit) -> Option<String> {
    let dir = unit
        .manifest_path
        .parent()
        .filter(|_| portable_dwarf(unit))?;
    Some(format!(
        "--remap-path-prefix={}=/mitts/registry/{}-{}",
        dir.display(),
        unit.package_name,
        unit.version
    ))
}

/// The paths of this machine that a build script's outputs may record, longest first: its
/// `OUT_DIR` (named by its key, which includes `CARGO_HOME`) and the cache root, under which
/// registry sources are unpacked. Empty while S3 is off: local keys keep the bytes as they are.
pub(super) fn cache_spellings(
    cas_root: Option<&std::path::Path>,
    out_dir: &std::path::Path,
) -> Vec<Vec<u8>> {
    let Some(cas) = cas_root.filter(|_| enabled()) else {
        return Vec::new();
    };
    let root = cas.parent().unwrap_or(cas);
    let mut out: Vec<Vec<u8>> = [root, out_dir]
        .into_iter()
        .flat_map(|p| [Some(p.to_path_buf()), p.canonicalize().ok()])
        .flatten()
        .map(|p| p.to_string_lossy().into_owned().into_bytes())
        .filter(|b| b.len() >= 3)
        .collect();
    out.sort_by_key(|b| std::cmp::Reverse(b.len()));
    out.dedup();
    out
}

/// `bytes` with every spelling of the cache root replaced by one marker, so a script that
/// compiles the same sources hashes its `OUT_DIR` alike in every cache. A script's outputs never
/// name its own `OUT_DIR` (that is impure), so the root is the only path that differs.
pub(super) fn cache_free<'a>(bytes: &'a [u8], roots: &[Vec<u8>]) -> std::borrow::Cow<'a, [u8]> {
    let mut out = std::borrow::Cow::Borrowed(bytes);
    for root in roots {
        if memchr::memmem::find(&out, root).is_none() {
            continue;
        }
        let next = {
            let mut next = Vec::with_capacity(out.len());
            let mut rest: &[u8] = &out;
            while let Some(i) = memchr::memmem::find(rest, root) {
                next.extend_from_slice(&rest[..i]);
                next.extend_from_slice(b"<mitts-cache>");
                rest = &rest[i + root.len()..];
            }
            next.extend_from_slice(rest);
            next
        };
        out = std::borrow::Cow::Owned(next);
    }
    out
}

fn unit_target<'a>(
    unit: &PlannedCompilationUnit,
    host: &'a str,
    explicit: Option<&'a str>,
) -> &'a str {
    if unit.for_host
        || matches!(
            unit.kind.as_str(),
            "proc-macro" | "custom-build" | "build-script"
        )
    {
        host
    } else {
        explicit.unwrap_or(host)
    }
}

fn store(
    ctx: &ExecutionContext<'_>,
    unit: &PlannedCompilationUnit,
    key: &str,
    write: bool,
) -> Result<Option<Store>> {
    if portable_root(unit).is_none()
        || !ctx.is_cache_enabled
        || ctx.opt.offline
        || ctx.opt.frozen
        || super::cargo_config_tools::offline()
        || ctx.opt.no_cache
        || key.contains(":unhashable:")
        || key.contains(":ws_leak:")
        || ["RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"]
            .iter()
            .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
    {
        return Ok(None);
    }
    let Some(host) = ctx.toolchain.target_triple.as_deref() else {
        return Ok(None);
    };
    let target = super::key_flags::resolve_explicit_target(ctx.opt);
    let triple = unit_target(unit, host, target.as_deref());
    let project = ctx
        .opt
        .manifest_path
        .as_deref()
        .and_then(std::path::Path::parent)
        .unwrap_or(std::path::Path::new("."));
    let start = super::cargo_config::resolve_config_start_dir_with_opt(
        project,
        ctx.opt.start_dir.as_deref(),
    );
    // Rust flags are part of every unit's key (`CONFIG_RUSTFLAG:`), so other flags only miss.
    // A flag that means "this machine's CPU" reads the same on every machine and is refused.
    let config = super::cargo_config::load_cargo_config_rustflags(&start, Some(triple))?;
    if effective_rustflags(config).iter().any(|f| host_specific(f))
        || ctx.opt.extra_args.iter().any(|s| s.contains("native"))
        || super::compiler_remap::is_coverage_build(&ctx.opt.extra_args)
        || triple.ends_with(".json")
        || host == "unknown"
    {
        return Ok(None);
    }
    let compiler = Sha256::digest(ctx.toolchain.version.as_bytes());
    Store::configured(triple, &compiler, write)
        .map_err(|_| Failure::Invalid("check S3 settings and credentials").into())
}

/// This cache's padded `.dwo` root, and the placeholder the bucket holds in its place.
fn dwarf_roots(ctx: &ExecutionContext<'_>) -> (Option<String>, String) {
    let cache = crate::core::cache_root::from_cas_root(ctx.cas.root());
    (
        split_dwarf_dir::padded_root(&cache),
        split_dwarf_dir::placeholder(),
    )
}

fn publish(
    ctx: &ExecutionContext<'_>,
    unit: &PlannedCompilationUnit,
    e: &ActionCacheEntry,
) -> Result<()> {
    if std::env::var_os("MITTS_S3_MODE").is_none() || !e.stderr.is_empty() || !valid(&e.outputs) {
        return Ok(());
    }
    let Some(remote) = store(ctx, unit, &e.action_key, true)? else {
        return Ok(());
    };
    let host = host_paths(ctx, unit);
    ensure!(unit.manifest_path.parent().is_some() && !host.is_empty());
    let (own, portable) = dwarf_roots(ctx);
    // Check every output before the first upload, so a refused unit leaves nothing behind.
    let mut blobs = Vec::with_capacity(e.outputs.len());
    for o in &e.outputs {
        let mut data = std::fs::read(ctx.cas.object_path(&o.cas_hash))?;
        ensure!(data.len() as u64 == o.file_size && Sha256::digest(&data) == o.cas_hash);
        // Unpacked DWARF names this cache's `.dwo` directory: the bucket gets the placeholder.
        if let Some(own) = &own {
            split_dwarf_dir::swap(&mut data, own.as_bytes(), portable.as_bytes());
        }
        if let Some(path) = host
            .iter()
            .find(|p| memchr::memmem::find(&data, p.as_bytes()).is_some())
        {
            if std::env::var_os("MITTS_LOG_KEYS").is_some() {
                eprintln!(
                    "[mitts::s3] kept {} local: {} names {path}",
                    unit.package_name,
                    o.relative_path.display()
                );
            }
            return Ok(());
        }
        let published = CachedOutput {
            cas_hash: Sha256::digest(&data),
            ..o.clone()
        };
        blobs.push((published, data));
    }
    for (o, data) in &blobs {
        remote.create("cas", &o.cas_hash, data)?;
    }
    let outputs: Vec<CachedOutput> = blobs.into_iter().map(|(o, _)| o).collect();
    let id = Sha256::digest(e.action_key.as_bytes());
    remote.create("actions", &id, &serde_json::to_vec(&(&id, &outputs))?)
}

fn restore(
    ctx: &ExecutionContext<'_>,
    unit: &PlannedCompilationUnit,
    key: &str,
) -> Result<Option<ActionCacheEntry>> {
    let Some(remote) = store(ctx, unit, key, false)? else {
        return Ok(None);
    };
    let id = Sha256::digest(key.as_bytes());
    let Some(record) = remote.get("actions", &id, RECORD_LIMIT)? else {
        return Ok(None);
    };
    let (stored, published): (String, Vec<CachedOutput>) =
        serde_json::from_slice(&record).map_err(|_| Failure::Invalid("invalid action record"))?;
    ensure!(
        stored == id && valid(&published),
        Failure::Invalid("invalid action outputs")
    );
    let (own, portable) = dwarf_roots(ctx);
    let mut outputs = Vec::with_capacity(published.len());
    for o in &published {
        let local = ctx.cas.object_path(&o.cas_hash);
        if local.is_file() && Sha256::digest_file(&local)? == o.cas_hash {
            outputs.push(o.clone());
            continue;
        }
        let mut data = remote
            .get("cas", &o.cas_hash, o.file_size)?
            .ok_or(Failure::Invalid("missing blob"))?;
        ensure!(
            data.len() as u64 == o.file_size && Sha256::digest(&data) == o.cas_hash,
            Failure::Invalid("blob length or SHA-256 mismatch")
        );
        // Point the objects at this cache's `.dwo` directory, the one the key selects here.
        if memchr::memmem::find(&data, portable.as_bytes()).is_some() {
            let own = own
                .as_ref()
                .ok_or(Failure::Invalid("cache path too long for split debug info"))?;
            split_dwarf_dir::swap(&mut data, portable.as_bytes(), own.as_bytes());
        }
        let (hash, _) = ctx.cas.store_bytes(&data)?;
        ensure!(Sha256::digest_file(&ctx.cas.object_path(&hash))? == hash);
        outputs.push(CachedOutput {
            cas_hash: hash,
            ..o.clone()
        });
    }
    let entry = ActionCacheEntry {
        action_key: key.into(),
        action_id: unit.unit_id(),
        created_at_secs: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs(),
        outputs,
        stdout: String::new(),
        stderr: String::new(),
        exit_code: 0,
        target_scopes: vec![],
    };
    ctx.ac.put(&entry)?;
    if std::env::var_os("MITTS_LOG_KEYS").is_some() {
        eprintln!("[mitts::s3] imported {}", unit.package_name)
    }
    Ok(Some(entry))
}

fn reason(error: &anyhow::Error) -> &Failure {
    error
        .downcast_ref()
        .unwrap_or(&Failure::Invalid("artifact validation or local I/O"))
}

#[test]
fn s3_cross_build_namespaces_follow_the_compiler_target() {
    let host = "x86_64-unknown-linux-gnu";
    let target = "riscv64gc-unknown-linux-gnu";
    for (kind, for_host, expected) in [
        ("lib", true, host),
        ("proc-macro", false, host),
        ("custom-build", false, host),
        ("lib", false, target),
        ("bin", false, target),
    ] {
        let unit = PlannedCompilationUnit {
            kind: kind.into(),
            for_host,
            ..Default::default()
        };
        assert_eq!(unit_target(&unit, host, Some(target)), expected);
        assert_eq!(unit_target(&unit, host, None), host);
    }
}

pub(super) fn upload(
    ctx: &ExecutionContext<'_>,
    unit: &PlannedCompilationUnit,
    e: &ActionCacheEntry,
) {
    if let Err(error) = publish(ctx, unit, e) {
        eprintln!(
            "mitts: S3 publication failed for {}, retaining local result ({})",
            unit.package_name,
            reason(&error)
        )
    }
}
pub(super) fn lookup(
    ctx: &ExecutionContext<'_>,
    unit: &PlannedCompilationUnit,
    key: &str,
) -> Option<ActionCacheEntry> {
    match restore(ctx, unit, key) {
        Ok(entry) => entry,
        Err(error) => {
            eprintln!(
                "mitts: S3 restore failed for {}, compiling locally ({})",
                unit.package_name,
                reason(&error)
            );
            None
        }
    }
}
