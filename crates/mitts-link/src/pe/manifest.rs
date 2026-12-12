/*
 * Mitts Link — Native linker for Mitts Build
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;
use std::{
    ffi::OsString,
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn merge(inputs: &[PathBuf], dll: bool) -> Result<Vec<u8>> {
    let trust = if dll {
        ""
    } else {
        "<trustInfo><security><requestedPrivileges><requestedExecutionLevel level=\"asInvoker\" uiAccess=\"false\"/></requestedPrivileges></security></trustInfo>"
    };
    let default = format!("<?xml version=\"1.0\" standalone=\"yes\"?><assembly xmlns=\"urn:schemas-microsoft-com:asm.v1\" manifestVersion=\"1.0\">{trust}</assembly>");
    if inputs.is_empty() {
        return Ok(default.into_bytes());
    }
    let temp = temporary()?;
    let base = temp.0.join("default.manifest");
    let output = temp.0.join("merged.manifest");
    fs::write(&base, default).map_err(|e| format!("{}: {e}", base.display()))?;
    let tool = if cfg!(windows) { "mt.exe" } else { "llvm-mt" };
    let mut cmd = Command::new(tool);
    cmd.arg("/manifest").arg(&base);
    for input in inputs {
        cmd.arg("/manifest").arg(input);
    }
    let mut out = OsString::from("/out:");
    out.push(&output);
    let result = cmd
        .arg("/nologo")
        .arg(out)
        .output()
        .map_err(|e| format!("cannot run manifest tool {tool}: {e}"))?;
    if !result.status.success() {
        return Err(format!(
            "manifest tool failed: {}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    fs::read(&output).map_err(|e| format!("{}: {e}", output.display()))
}

fn temporary() -> Result<Temporary> {
    for _ in 0..128 {
        let path = std::env::temp_dir().join(format!(
            "mitts-manifest-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(Temporary(path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    Err("cannot create unique manifest staging directory".into())
}
