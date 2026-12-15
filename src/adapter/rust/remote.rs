// Mitts Build — S3 remote cache
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{dag_cache::ExecutionContext, types::PlannedCompilationUnit};
use crate::core::{
    action_cache::{ActionCacheEntry, CachedOutput},
    hash::Sha256,
    s3::Store,
};
use anyhow::{ensure, Result};

const LIMIT: u64 = 64 * 1024 * 1024;

pub(super) fn enabled() -> bool {
    matches!(
        std::env::var("MITTS_S3_MODE").as_deref(),
        Ok("read-only" | "write-only" | "read-write")
    )
}

pub(super) fn portable_root(unit: &PlannedCompilationUnit) -> Option<String> {
    if !enabled()
        || unit.is_workspace
        || !unit.dependencies.is_empty()
        || !matches!(unit.kind.as_str(), "lib" | "rlib")
        || !unit.env_vars.is_empty()
        || super::unit_inputs::is_mutable_unit(unit)
        || super::unit_env::unit_has_build_script(unit)
    {
        return None;
    }
    Some(format!(
        "/mitts/registry/{}-{}",
        unit.package_name, unit.version
    ))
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
        || [
            "RUSTC_WRAPPER",
            "RUSTC_WORKSPACE_WRAPPER",
            "RUSTFLAGS",
            "CARGO_ENCODED_RUSTFLAGS",
        ]
        .iter()
        .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
    {
        return Ok(None);
    }
    let Some(host) = ctx.toolchain.target_triple.as_deref() else {
        return Ok(None);
    };
    let target = if unit.for_host {
        None
    } else {
        super::key_flags::resolve_explicit_target(ctx.opt)
    };
    let triple = target.as_deref().unwrap_or(host);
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
    if !super::cargo_config::load_cargo_config_rustflags(&start, Some(triple))?.is_empty()
        || ctx.opt.extra_args.iter().any(|s| s.contains("native"))
        || super::compiler_remap::is_coverage_build(&ctx.opt.extra_args)
        || triple.ends_with(".json")
        || host == "unknown"
    {
        return Ok(None);
    }
    let compiler = Sha256::digest(ctx.toolchain.version.as_bytes());
    Store::configured(triple, &compiler, write)
}

fn valid(outputs: &[CachedOutput]) -> bool {
    let mut lib = false;
    let mut meta = false;
    for o in outputs {
        let Some(name) = o.relative_path.to_str() else {
            return false;
        };
        if o.executable
            || o.file_size == 0
            || o.file_size > LIMIT
            || o.cas_hash.len() != 64
            || !o.cas_hash.bytes().all(|b| b.is_ascii_hexdigit())
            || !name.starts_with("lib")
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        {
            return false;
        }
        match o.relative_path.extension().and_then(|s| s.to_str()) {
            Some("rlib") if !lib => lib = true,
            Some("rmeta") if !meta => meta = true,
            _ => return false,
        }
    }
    lib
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
    for o in &e.outputs {
        let data = std::fs::read(ctx.cas.object_path(&o.cas_hash))?;
        ensure!(data.len() as u64 == o.file_size && Sha256::digest(&data) == o.cas_hash);
        if let Some(dir) = unit.manifest_path.parent() {
            let spelling = dir.to_string_lossy();
            ensure!(
                !spelling.is_empty() && memchr::memmem::find(&data, spelling.as_bytes()).is_none()
            );
        }
        remote.create(&format!("cas/{}", o.cas_hash), &data)?;
    }
    let id = Sha256::digest(e.action_key.as_bytes());
    remote.create(
        &format!("actions/{id}"),
        &serde_json::to_vec(&(&id, &e.outputs))?,
    )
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
    let Some(record) = remote.get(&format!("actions/{id}"), 16384)? else {
        return Ok(None);
    };
    let (stored, outputs): (String, Vec<CachedOutput>) = serde_json::from_slice(&record)?;
    ensure!(stored == id && valid(&outputs));
    for o in &outputs {
        if ctx.cas.object_path(&o.cas_hash).is_file()
            && Sha256::digest_file(&ctx.cas.object_path(&o.cas_hash))? == o.cas_hash
        {
            continue;
        }
        let Some(data) = remote.get(&format!("cas/{}", o.cas_hash), o.file_size)? else {
            return Ok(None);
        };
        ensure!(data.len() as u64 == o.file_size && Sha256::digest(&data) == o.cas_hash);
        ctx.cas.store_bytes(&data)?;
        ensure!(Sha256::digest_file(&ctx.cas.object_path(&o.cas_hash))? == o.cas_hash);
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

pub(super) fn upload(
    ctx: &ExecutionContext<'_>,
    unit: &PlannedCompilationUnit,
    e: &ActionCacheEntry,
) {
    if publish(ctx, unit, e).is_err() {
        eprintln!(
            "mitts: S3 publication failed for {}, retaining local result",
            unit.package_name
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
        Err(_) => {
            eprintln!(
                "mitts: S3 restore failed for {}, compiling locally",
                unit.package_name
            );
            None
        }
    }
}
