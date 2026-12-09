/*
 * Mitts Link — Native Apple Silicon Mach-O linking
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod archive;
mod commands;
mod compact_unwind;
mod dylib;
mod eh_frame;
mod export_trie;
mod image;
mod layout;
mod live;
mod object;
mod options;
mod relocate;
mod resolve;
mod tbd;

use std::ffi::OsString;
use std::path::Path;

use crate::bytes::Result;

pub(super) fn run(args: impl Iterator<Item = OsString>) -> Result<()> {
    let Some(options) = options::Options::parse(args)? else {
        return Ok(());
    };
    if !cfg!(target_os = "macos") {
        return Err("publishing an arm64 Mach-O executable requires codesign on macOS".into());
    }
    let inputs = resolve::Inputs::load(&options)?;
    let bytes = image::link(&options, &inputs)?;
    let identifier = format!("org.mitts.link.{}", blake3::hash(&bytes).to_hex());
    crate::publish_with(&options.output, &[&bytes], 0o755, true, |path| {
        sign(path, &identifier)
    })
    .map_err(|error| format!("{}: {error}", options.output.display()))
}

fn sign(path: &Path, identifier: &str) -> std::io::Result<()> {
    let result = std::process::Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-", "--timestamp=none"])
        .args(["--identifier", identifier])
        .arg("--")
        .arg(path)
        .output()?;
    if !result.status.success() {
        return Err(std::io::Error::other(format!(
            "ad-hoc codesign failed: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        )));
    }
    Ok(())
}
