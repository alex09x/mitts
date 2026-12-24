/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The nightly toolchain with `rust-src` that tests of unstable features need.

use std::path::Path;
use std::process::Command;

pub struct Nightly {
    pub toolchain: String,
    pub host: String,
}

/// `BUILD_STD_TEST_TOOLCHAIN` (no `MITTS_` prefix: `scripts/run_tests_isolated.sh` drops those
/// variables), otherwise `nightly`, when its rustc takes `option`. Without such a toolchain the
/// test is skipped, but one that was named, as CI does, has to do.
pub fn nightly(option: &str) -> Option<Nightly> {
    let named = std::env::var("BUILD_STD_TEST_TOOLCHAIN").ok();
    let toolchain = named.clone().unwrap_or_else(|| "nightly".to_string());
    match host_of(&toolchain, option) {
        Ok(host) => Some(Nightly { toolchain, host }),
        Err(missing) => {
            assert!(named.is_none(), "{toolchain}: {missing}");
            eprintln!("skipped: {toolchain}: {missing}");
            None
        }
    }
}

fn host_of(toolchain: &str, option: &str) -> Result<String, String> {
    let rustc = |args: &[&str]| {
        let out = Command::new("rustc")
            .env("RUSTUP_TOOLCHAIN", toolchain)
            .args(args)
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let version = rustc(&["-vV"])?;
    if !version.contains("-nightly") && !version.contains("-dev") {
        return Err("not a nightly".into());
    }
    let sysroot = rustc(&["--print", "sysroot"])?;
    let library = Path::new(sysroot.trim()).join("lib/rustlib/src/rust/library");
    if !library.join("Cargo.lock").is_file() {
        return Err("no rust-src".into());
    }
    if !rustc(&["--help", "-v"])?.contains(option) {
        return Err(format!("rustc has no {option}"));
    }
    let host = version.lines().find_map(|l| l.strip_prefix("host: "));
    host.map(str::to_string)
        .ok_or_else(|| "rustc names no host".into())
}
