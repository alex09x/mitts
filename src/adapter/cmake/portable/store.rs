// Mitts Build — publish and restore portable CMake objects.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::*;

pub fn publish(
    shared: &Shared<'_>,
    edge: &Edge,
    probe: &Probe,
    previous: Option<&Proof>,
    log: &str,
    inputs: &[(String, String)],
) -> Option<Proof> {
    let roots = shared.roots.as_ref()?;
    let store = shared.store?;
    if !probe.stable(shared.build_dir, inputs) {
        return None;
    }
    let key = roots.key(shared, probe, inputs, edge)?;
    let stdout = roots.encode_output(edge, log, inputs)?;
    // Keep the raw object shareable across worktrees on CoW filesystems.
    let path = shared.build_dir.join(&edge.outputs[0]);
    let before = super::super::hasher::Stamp::of(&path)?;
    let mut scan = packed::PathScan::default();
    let (cas_hash, file_size) = store
        .cas
        .store_inspecting(&path, |chunk| scan.push(chunk, &roots.roots))
        .ok()?;
    if scan.found
        || previous.is_some_and(|p| p.object != cas_hash)
        || super::super::hasher::Stamp::of(&path)? != before
    {
        return None;
    }
    let proof = Proof {
        local_clock: None,
        text: probe.text.clone(),
        object: cas_hash.clone(),
        diagnostics: !log.is_empty(),
    };
    let entry = ActionCacheEntry {
        action_key: key,
        action_id: format!("cmake:{}", edge.outputs[0]),
        created_at_secs: std::time::UNIX_EPOCH.elapsed().ok()?.as_secs(),
        outputs: vec![CachedOutput {
            relative_path: edge.outputs[0].clone().into(),
            cas_hash,
            file_size,
            executable: false,
        }],
        stdout,
        stderr: String::new(),
        exit_code: 0,
        target_scopes: Vec::new(),
    };
    store.ac.put(&entry).ok()?;
    super::super::remote::publish(shared, edge, &entry, true);
    super::super::direct::record(shared, edge, probe, inputs, &entry.action_key);
    if log.is_empty() {
        if let Some(alias) = generated::key(shared, edge, probe, inputs) {
            let mut entry = entry;
            entry.action_key = alias;
            if store.ac.put(&entry).is_ok() {
                super::super::remote::publish(shared, edge, &entry, true);
            }
        }
    }
    Some(proof)
}

type CheckedInputs = (String, Vec<(String, String)>);

pub fn restore(
    shared: &Shared<'_>,
    edge: &Edge,
    probe: &Probe,
    base: &str,
    verified: Option<CheckedInputs>,
) -> Option<(EdgeRecord, String)> {
    let candidate = probe.portable.as_ref()?;
    let roots = shared.roots.as_ref()?;
    let store = shared.store?;
    let dir = shared.build_dir;
    let fresh = verified.is_none();
    let (key, portable, discovered) = match verified {
        Some((id, inputs)) => (cache::key_from(base, &inputs), id, inputs),
        None => {
            let (local, inputs) = cache::result_key(base, &probe.paths, dir, shared.hasher)?;
            (local, roots.key(shared, probe, &inputs, edge)?, inputs)
        }
    };
    if !probe.stable(dir, &discovered) {
        return None;
    }
    let (mut entry, expected) = match super::super::remote::get(shared, edge, &portable, true) {
        Some(entry) => (entry, portable.clone()),
        None if fresh => {
            let id = generated::key(shared, edge, probe, &discovered)?;
            (super::super::remote::get(shared, edge, &id, true)?, id)
        }
        None => return None,
    };
    let [obj] = entry.outputs.as_slice() else {
        return None;
    };
    if entry.action_key != expected
        || (expected != portable && !entry.stdout.is_empty())
        || obj.relative_path != Path::new(&edge.outputs[0])
        || obj.cas_hash.len() != 64
        || !obj.cas_hash.bytes().all(|c| c.is_ascii_hexdigit())
        || obj.executable
    {
        return None;
    }
    let log = roots.decode_output(edge, &entry.stdout, &discovered)?;
    let dest = dir.join(&obj.relative_path);
    shared.hasher.forget(&dest);
    packed::restore_verified(&store.cas, &obj.cas_hash, &dest)?;
    // Use only this checkout's depfile, never write through a restored link.
    let file = dir.join(&edge.depfile);
    std::fs::create_dir_all(file.parent()?).ok()?;
    match std::fs::remove_file(&file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return None,
        _ => {}
    }
    std::fs::write(file, &candidate.depfile).ok()?;
    if !probe.stable(dir, &discovered) {
        return None;
    }
    let proof = Proof {
        local_clock: None,
        text: probe.text.clone(),
        object: obj.cas_hash.clone(),
        diagnostics: !log.is_empty(),
    };
    if expected != portable {
        entry.action_key = portable;
        if store.ac.put(&entry).is_ok() {
            super::super::remote::publish(shared, edge, &entry, true);
        }
    }
    let record = EdgeRecord {
        command: command_digest(edge),
        key: Some(key),
        outputs: output_stamps(dir, &edge.outputs)?,
        preprocessed: Some(proof),
        discovered: discovered.into(),
        ..Default::default()
    };
    Some((record, log))
}
