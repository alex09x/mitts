// Mitts Build — derive remote cache keys entirely from local CMake inputs.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::super::cache;
use super::super::classify::{self, Kind};
use super::super::job::{command_digest, Shared};
use super::super::ninja::{self, Edge};
use super::super::preprocess::Probe;
use super::super::state::{output_stamps, EdgeRecord};
use std::process::{Command, Stdio};

/// Never ask a peer which local files to open. If there is no fresh
/// preprocessing result (including --single-pass), request just the
/// compiler's dependency list. Do not run shell text or touch the real
/// depfile or object. An unsupported scan is an ordinary miss.
fn dependencies(shared: &Shared<'_>, edge: &Edge) -> Option<Vec<String>> {
    let words = classify::split(&edge.command)?;
    let (driver, args) = words.split_first()?;
    let mut cmd = Command::new(driver);
    let mut args = args.iter();
    let mut source = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-o" | "-MF" | "-MT" | "-MQ" => {
                args.next()?;
            }
            "-MD" | "-MP" | "-c" => {}
            x if x.starts_with("-save-temps")
                || x.starts_with("-fplugin")
                || x.starts_with("-Wp,")
                || x.starts_with("-X")
                || x.starts_with("-o")
                || x.starts_with("-MF")
                || x == "&&" =>
            {
                return None
            }
            _ => {
                source |= edge.inputs.first() == Some(arg);
                cmd.arg(arg);
            }
        }
    }
    if !source {
        return None;
    }
    let result = cmd
        .current_dir(shared.build_dir)
        .stdin(Stdio::null())
        .args(["-M", "-MT", "mitts_scan", "-MF", "-", "-Werror=date-time"])
        .output()
        .ok()?;
    let text = std::str::from_utf8(&result.stdout).ok()?;
    if !result.status.success() || !text.starts_with("mitts_scan:") {
        return None;
    }
    let inputs = super::super::depfile::prerequisites(text).ok()?;
    (!inputs.is_empty()).then(|| inputs.iter().map(|p| ninja::canonicalize(p)).collect())
}

pub(in crate::adapter::cmake) fn restore_exact(
    shared: &Shared<'_>,
    edge: &Edge,
    kind: Kind,
    base: &str,
    probe: Option<&Probe>,
) -> Option<(EdgeRecord, String)> {
    let store = shared.store?;
    if !store.mirror.reads() {
        return None;
    }
    let dir = shared.build_dir;
    let (key, inputs) = if kind == Kind::Compile {
        let scan;
        let paths = match probe {
            Some(p) if p.clock_only => return None,
            Some(p) => &p.paths,
            None => {
                scan = dependencies(shared, edge)?;
                &scan
            }
        };
        cache::result_key(base, paths, dir, shared.hasher)?
    } else {
        (base.to_owned(), Vec::new())
    };
    if probe.is_some_and(|p| !p.stable(dir, &inputs)) {
        return None;
    }
    let entry = super::fetch(shared, edge, &key, false)?;
    if !cache::still_matches(&inputs, dir, shared.hasher)
        || probe.is_some_and(|p| !p.stable(dir, &inputs))
    {
        return None;
    }
    cache::restore(store, &entry, dir, shared.hasher).ok()?;
    if kind == Kind::Compile {
        let _ = store.ac.record_manifest_entry(base, inputs.clone(), &key);
    }
    let record = EdgeRecord {
        command: command_digest(edge),
        key: Some(key),
        discovered: inputs.into(),
        outputs: output_stamps(dir, &edge.outputs)?,
        ..Default::default()
    };
    Some((record, entry.stdout))
}
