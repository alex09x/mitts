// Mitts Build — mirror CMake action results to the configured S3 cache.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::classify::{self, Kind};
use super::job::Shared;
use super::ninja::Edge;
use super::toolchain;
use crate::core::action_cache::ActionCacheEntry;
use crate::core::hash::Sha256;
use crate::core::s3;
use anyhow::{ensure, Context, Result};
use blobs::Blob;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;

mod blobs;
mod lookup;
pub(super) use lookup::restore_exact;

const FORMAT: &str = "cmake-v1";
const RECORD_LIMIT: u64 = 16 << 20;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: String,
    action: String,
    layout: String,
    outputs: Vec<Blob>,
    diagnostics: String,
}

// No remote path is ever joined to a local directory. The current graph
// defines every output name. A portable alias carries just the object.
fn paths(edge: &Edge, portable: bool) -> Vec<PathBuf> {
    if portable {
        return vec![PathBuf::from(&edge.outputs[0])];
    }
    let mut files: Vec<_> = edge.outputs.iter().map(PathBuf::from).collect();
    if !edge.depfile.is_empty() {
        files.push(PathBuf::from(&edge.depfile));
    }
    files
}

fn layout(names: &[PathBuf], portable: bool) -> Result<String> {
    Ok(Sha256::digest(&serde_json::to_vec(&(portable, names))?))
}

pub(super) fn writing() -> bool {
    matches!(
        std::env::var("MITTS_S3_MODE").as_deref(),
        Ok("read-write" | "write-only")
    )
}

// Turning on writes or changing the destination must pass through the
// action cache once, even if a previous local build is still up to date.
pub(super) fn destination() -> String {
    if !writing() {
        return String::new();
    }
    let settings = [
        "MITTS_S3_BUCKET",
        "MITTS_S3_PREFIX",
        "MITTS_S3_ENDPOINT",
        "MITTS_S3_REGION",
        "AWS_REGION",
        "AWS_DEFAULT_REGION",
    ]
    .map(std::env::var_os);
    Sha256::digest(format!("{FORMAT} {settings:?}").as_bytes())
}

#[derive(Default)]
pub(super) struct Mirror {
    sent: Mutex<HashMap<(String, String), Blob>>,
    failed: AtomicBool,
    down: AtomicBool,
    imported: AtomicUsize,
    exported: AtomicUsize,
}

impl Mirror {
    pub(super) fn reads(&self) -> bool {
        !self.down.load(Relaxed)
            && matches!(
                std::env::var("MITTS_S3_MODE").as_deref(),
                Ok("read-only" | "read-write")
            )
    }

    fn failure(&self, e: anyhow::Error) {
        let reason = e.downcast_ref::<s3::Failure>();
        if matches!(
            reason,
            Some(s3::Failure::Transport | s3::Failure::Http(401 | 403 | 429 | 503))
        ) {
            self.down.store(true, Relaxed);
        }
        if !self.failed.swap(true, Relaxed) {
            let message = reason
                .map(ToString::to_string)
                .unwrap_or_else(|| "check the cache configuration or object integrity".into());
            eprintln!("warning: CMake S3 cache unavailable ({message}), continuing locally");
        }
    }

    pub(super) fn finished(&self, verbose: u8) -> bool {
        let (get, put) = (self.imported.load(Relaxed), self.exported.load(Relaxed));
        if verbose > 0 && (get > 0 || put > 0) {
            eprintln!("      CMake S3: {get} actions imported, {put} published");
        }
        !self.failed.load(Relaxed)
    }
}

fn scope(shared: &Shared<'_>, edge: &Edge) -> Option<(String, String)> {
    let plan = classify::classify(edge, shared.build_dir).ok()?;
    let mut target = format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS);
    if let Some(driver) = &plan.driver {
        if let Some(triple) = shared
            .hasher
            .probes
            .once(format!("machine:{driver:?}"), || {
                toolchain::output_of(driver, &["-dumpmachine"])
            })
        {
            target = triple;
        }
    }
    let mut tools = Vec::new();
    for tool in &plan.programs {
        tools.push(toolchain::tool_identity(tool, shared.hasher)?);
    }
    if edge.command.contains("=native") {
        tools.push(shared.hasher.probes.once("cmake:cpu".into(), || {
            let info = std::fs::read_to_string("/proc/cpuinfo").ok()?;
            let features: Vec<_> = info
                .lines()
                .filter(|s| {
                    s.starts_with("flags")
                        || s.starts_with("Features")
                        || s.starts_with("model name")
                })
                .collect();
            (!features.is_empty()).then(|| Sha256::digest(features.join("\n").as_bytes()))
        })?);
    }
    Some((
        format!("{FORMAT}-{target}"),
        Sha256::digest(tools.join("\n").as_bytes()),
    ))
}

pub(super) fn publish(shared: &Shared<'_>, edge: &Edge, entry: &ActionCacheEntry, portable: bool) {
    let Some(store) = shared.store else { return };
    if !writing() || store.mirror.down.load(Relaxed) {
        return;
    }
    if let Err(e) = upload(shared, edge, entry, portable) {
        store.mirror.failure(e);
    }
}

fn upload(
    shared: &Shared<'_>,
    edge: &Edge,
    entry: &ActionCacheEntry,
    portable: bool,
) -> Result<()> {
    let store = shared.store.context("disabled")?;
    let mirror = &store.mirror;
    let (target, tools) = scope(shared, edge).context("tool identity")?;
    let remote = s3::Store::configured(&target, &tools, true)?.context("disabled")?;
    let names = paths(edge, portable);
    ensure!(
        entry.exit_code == 0
            && blobs::valid(&entry.action_key)
            && entry.outputs.iter().map(|o| &o.relative_path).eq(&names),
        "wrong output set"
    );
    let mut outputs = Vec::new();
    for item in &entry.outputs {
        let id = (format!("{target}/{tools}"), item.cas_hash.clone());
        let known = mirror.sent.lock().unwrap().get(&id).cloned();
        let blob = if let Some(blob) = known {
            blob.for_output(item.executable)
        } else {
            let blob = Blob::upload(&remote, &store.cas, item)?;
            mirror.sent.lock().unwrap().insert(id, blob.clone());
            blob
        };
        outputs.push(blob);
    }
    let record = Record {
        version: FORMAT.into(),
        action: entry.action_key.clone(),
        layout: layout(&names, portable)?,
        outputs,
        diagnostics: entry.stdout.clone(),
    };
    let data = serde_json::to_vec(&record)?;
    ensure!(data.len() as u64 <= RECORD_LIMIT, "oversize record");
    remote.create("actions", &entry.action_key, &data)?;
    mirror.exported.fetch_add(1, Relaxed);
    Ok(())
}

pub(super) fn get(
    shared: &Shared<'_>,
    edge: &Edge,
    key: &str,
    portable: bool,
) -> Option<ActionCacheEntry> {
    let store = shared.store?;
    if let Some(entry) = store.ac.get(key).ok().flatten() {
        if entry.action_key == key
            && entry
                .outputs
                .iter()
                .all(|o| store.cas.has_object(&o.cas_hash))
        {
            publish(shared, edge, &entry, portable);
            return Some(entry);
        }
    }
    fetch(shared, edge, key, portable)
}

pub(super) fn fetch(
    shared: &Shared<'_>,
    edge: &Edge,
    key: &str,
    portable: bool,
) -> Option<ActionCacheEntry> {
    let mirror = &shared.store?.mirror;
    if !mirror.reads() {
        return None;
    }
    download(shared, edge, key, portable).unwrap_or_else(|e| {
        mirror.failure(e);
        None
    })
}

fn download(
    shared: &Shared<'_>,
    edge: &Edge,
    key: &str,
    portable: bool,
) -> Result<Option<ActionCacheEntry>> {
    let store = shared.store.context("disabled")?;
    let (target, tools) = scope(shared, edge).context("tool identity")?;
    let remote = s3::Store::configured(&target, &tools, false)?.context("disabled")?;
    let Some(data) = remote.get("actions", key, RECORD_LIMIT)? else {
        return Ok(None);
    };
    let names = paths(edge, portable);
    let record: Record = serde_json::from_slice(&data)?;
    ensure!(
        record.version == FORMAT
            && record.action == key
            && record.layout == layout(&names, portable)?
            && record.outputs.len() == names.len(),
        "invalid action"
    );
    let mut outputs = Vec::new();
    for (blob, name) in record.outputs.into_iter().zip(names) {
        outputs.push(blob.fetch(&remote, &store.cas, name)?);
    }
    if classify::edge_kind(edge) == Kind::Compile {
        ensure!(outputs.iter().all(|o| !o.executable), "executable object");
    }
    let entry = ActionCacheEntry {
        action_key: key.to_owned(),
        action_id: format!("cmake:{}", edge.outputs[0]),
        created_at_secs: std::time::UNIX_EPOCH.elapsed()?.as_secs(),
        outputs,
        stdout: record.diagnostics,
        stderr: String::new(),
        exit_code: 0,
        target_scopes: Vec::new(),
    };
    store.ac.put(&entry)?;
    store.mirror.imported.fetch_add(1, Relaxed);
    Ok(Some(entry))
}
