/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::super::{depfile, ninja};
use super::{classify, Edge, Kind, Shared};
use std::path::Path;
use std::process::{Command, Stdio};

pub(super) fn read_depfile(dir: &Path, edge: &Edge) -> Result<Vec<String>, String> {
    if edge.depfile.is_empty() {
        return Ok(Vec::new());
    }
    let file = dir.join(&edge.depfile);
    let text = std::fs::read_to_string(&file)
        .map_err(|e| format!("depfile {} not readable: {e}", file.display()))?;
    let found = depfile::prerequisites(&text).map_err(|e| format!("{e:#}"))?;
    Ok(found.into_iter().map(|p| ninja::canonicalize(&p)).collect())
}

/// Runs the command in the build directory with stderr merged into stdout, as Ninja does.
pub(super) fn run(shared: &Shared<'_>, edge: &Edge) -> (bool, String) {
    let dir = shared.build_dir;
    let mut command = Command::new("/bin/sh");
    command.current_dir(dir).stdin(Stdio::null());
    let kind = classify::edge_kind(edge);
    if let Some(linker) = shared.linker.filter(|_| kind == Kind::Link) {
        if let Err(error) = linker.configure(&mut command) {
            return (false, format!("{error}\n"));
        }
    }
    // A compile, archive or link output may be a link to a read-only store object after a
    // restore: the tool must write a new file, never into the store.
    let replace = kind != Kind::Other;
    for output in &edge.outputs {
        let path = dir.join(output);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if replace && path.is_file() {
            shared.hasher.forget(&path);
            let _ = std::fs::remove_file(&path);
        }
    }
    if !edge.depfile.is_empty() {
        let _ = std::fs::remove_file(dir.join(&edge.depfile));
    }
    if !edge.rspfile.is_empty() {
        if let Err(e) = std::fs::write(dir.join(&edge.rspfile), &edge.rspfile_content) {
            return (false, format!("failed to write {}: {e}\n", edge.rspfile));
        }
    }
    let console = edge.pool == "console";
    if console || shared.console {
        command.arg("-c").arg(&edge.command);
        let status = command.status();
        let ok = status.as_ref().is_ok_and(|s| s.success());
        return (ok, failure(edge, ok, String::new(), status.err()));
    }
    command
        .arg("-c")
        .arg(format!("exec 2>&1\n{}", edge.command));
    let output = command.output();
    let (ok, text) = match &output {
        Ok(out) => (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        ),
        Err(_) => (false, String::new()),
    };
    if ok && !edge.rspfile.is_empty() {
        let _ = std::fs::remove_file(dir.join(&edge.rspfile));
    }
    (ok, failure(edge, ok, text, output.err()))
}

fn failure(edge: &Edge, ok: bool, text: String, error: Option<std::io::Error>) -> String {
    if ok {
        return text;
    }
    let mut report = format!("FAILED: {}\n{}\n", edge.outputs.join(" "), edge.command);
    if let Some(error) = error {
        report.push_str(&format!("could not start /bin/sh: {error}\n"));
    }
    report.push_str(&text);
    report
}
