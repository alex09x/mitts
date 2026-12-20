// Mitts Build — local freshness for objects with clock macros or nonportable output.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::super::job::Shared;
use super::super::trace::{self, Access, Observations};
use super::super::{direct, portable, state};
use super::{cache, Edge, EdgeRecord, Probe, Proof, Sha256, Stamp};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::{Command, Output};

// Like an incremental compiler, leave an existing output alone if none
// of the inputs changed. Never use this record to restore an object.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(in crate::adapter::cmake) struct LocalClock {
    index: String,
    files: Vec<(String, Stamp)>,
    missing: Vec<String>,
    directories: Vec<String>,
    epoch: Option<String>,
}

impl LocalClock {
    /// The files GCC read with their stamps, the paths it found absent and
    /// the directories it listed: everything this proof's freshness rests on.
    pub(in crate::adapter::cmake) fn parts(&self) -> (&[(String, Stamp)], &[String], &[String]) {
        (&self.files, &self.missing, &self.directories)
    }
}

pub(super) fn inspect(
    mut cmd: Command,
    portable: bool,
    defer: bool,
) -> Option<(Output, Option<Observations>, bool)> {
    let traced = if portable && !defer {
        trace::run(&cmd)
    } else {
        None
    };
    let (out, observations) = match traced {
        Some(pair) => pair,
        None => (cmd.output().ok()?, None),
    };
    if out.status.success() {
        return Some((out, observations, false));
    }
    if !portable
        || !std::str::from_utf8(&out.stderr)
            .ok()?
            .contains("[-Werror=date-time]")
    {
        return None;
    }
    // Only this private trace pass suppresses the warning. The real
    // compilation runs the unmodified command and produces its own messages.
    let (out, observations) = trace::run(cmd.arg("-Wno-date-time"))?;
    Some((out, Some(observations?), true))
}

fn epoch() -> Option<Option<String>> {
    std::env::var_os("SOURCE_DATE_EPOCH").map_or(Some(None), |s| s.into_string().ok().map(Some))
}

pub(in crate::adapter::cmake) fn remember(
    shared: &Shared<'_>,
    edge: &Edge,
    probe: &Probe,
    log: &str,
    inputs: &[(String, String)],
) -> Option<Proof> {
    let dir = shared.build_dir;
    if !probe.clock_only {
        if let Some(proof) = portable::publish(shared, edge, probe, None, log, inputs) {
            return Some(proof);
        }
        // A full trace can still justify keeping a local output that cannot
        // move to another tree: its diagnostics or its bytes name this
        // checkout (a test data directory compiled into a string, say).
        if probe.observations.is_none() {
            return probe.remember(dir, edge, inputs);
        }
    }
    let mut proof = probe.remember(dir, edge, inputs)?;
    let mut clock = LocalClock {
        index: direct::index(shared, edge)?,
        files: Vec::new(),
        missing: Vec::new(),
        directories: Vec::new(),
        epoch: epoch()?,
    };
    for (name, access) in probe.observations.as_ref()? {
        match access {
            Access::Missing => clock.missing.push(name.clone()),
            Access::Directory => clock.directories.push(name.clone()),
            Access::File => {
                let stamp = Stamp::of(Path::new(name))?;
                if stamp.ctime_ns >= probe.started || stamp.mtime_ns >= probe.started {
                    return None;
                }
                clock.files.push((name.clone(), stamp));
            }
        }
    }
    proof.local_clock = Some(clock);
    Some(proof)
}

pub(in crate::adapter::cmake) fn intact(
    shared: &Shared<'_>,
    edge: &Edge,
    previous: Option<&EdgeRecord>,
    base: &str,
    command: &str,
) -> Option<()> {
    let record = previous?;
    let proof = record.preprocessed.as_ref()?;
    let clock = proof.local_clock.as_ref()?;
    let dir = shared.build_dir;
    if !trace::enabled()
        || shared.store.is_none()
        || record.command != command
        || clock.epoch != epoch()?
        || direct::index(shared, edge)? != clock.index
        || cache::key_from_refs(base, record.discovered.iter()) != *record.key.as_ref()?
        || !state::outputs_intact(dir, &record.outputs, &edge.outputs)
        || !cache::still_matches(record.discovered.iter(), dir, shared.hasher)
    {
        return None;
    }
    for (name, stamp) in &clock.files {
        if Stamp::of(Path::new(name))? != *stamp {
            return None;
        }
    }
    for name in &clock.missing {
        if !std::fs::metadata(name).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            return None;
        }
    }
    if clock.directories.iter().any(|d| !Path::new(d).is_dir()) {
        return None;
    }
    (Sha256::digest_file(&dir.join(edge.outputs.first()?)).ok()? == proof.object).then_some(())
}
