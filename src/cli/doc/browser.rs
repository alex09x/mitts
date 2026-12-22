/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `--open`.

use std::path::Path;
use std::process::Command;

/// Opens a page like Cargo: `doc.browser`, `BROWSER`, else the system opener.
pub(super) fn open(path: &Path, quiet: bool) {
    if !quiet {
        super::status("Opening", &path.display().to_string());
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let configured = crate::adapter::rust::cargo_config_value::get(&cwd, "doc.browser")
        .ok()
        .flatten()
        .and_then(|v| v.as_string_list().ok())
        .filter(|l| !l.is_empty());
    let browser = configured.or_else(|| {
        std::env::var("BROWSER")
            .ok()
            .filter(|b| !b.is_empty())
            .map(|b| vec![b])
    });
    let result = match browser {
        Some(b) => Command::new(&b[0]).args(&b[1..]).arg(path).status(),
        None if cfg!(target_os = "macos") => Command::new("open").arg(path).status(),
        None if cfg!(windows) => Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(path)
            .status(),
        None => Command::new("xdg-open").arg(path).status(),
    };
    if !result.is_ok_and(|s| s.success()) {
        eprintln!("warning: could not open {} in a browser", path.display());
    }
}
