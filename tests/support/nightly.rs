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

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Nightly {
    pub toolchain: String,
    pub host: String,
    bin: PathBuf,
}

impl Nightly {
    /// `PATH` with the programs of the toolchain in front. A test runs with those of the toolchain
    /// that compiled it, and on Windows they come before the ones of rustup, which would heed
    /// `RUSTUP_TOOLCHAIN`.
    pub fn path(&self) -> OsString {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs = std::env::split_paths(&path);
        let dirs = std::iter::once(self.bin.clone()).chain(dirs);
        std::env::join_paths(dirs).unwrap()
    }
}

/// `BUILD_STD_TEST_TOOLCHAIN` (no `MITTS_` prefix: `scripts/run_tests_isolated.sh` drops those
/// variables), otherwise `nightly`, when its rustc takes `option`. Without such a toolchain the
/// test is skipped, but one that was named, as CI does, has to do.
pub fn nightly(option: &str) -> Option<Nightly> {
    let named = std::env::var("BUILD_STD_TEST_TOOLCHAIN").ok();
    let toolchain = named.clone().unwrap_or_else(|| "nightly".to_string());
    match find(&toolchain, option) {
        Ok((host, bin)) => Some(Nightly {
            toolchain,
            host,
            bin,
        }),
        Err(missing) => {
            assert!(named.is_none(), "{toolchain}: {missing}");
            eprintln!("skipped: {toolchain}: {missing}");
            None
        }
    }
}

fn find(toolchain: &str, option: &str) -> Result<(String, PathBuf), String> {
    let run = |program: &Path, args: &[&str]| {
        let out = Command::new(program).args(args).output();
        let out = out.map_err(|e| format!("{}: {e}", program.display()))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let which = ["which", "rustc", "--toolchain", toolchain];
    let compiler = run(Path::new("rustup"), &which)?;
    let compiler = PathBuf::from(compiler.trim());
    let bin = compiler.parent().unwrap_or(Path::new("")).to_path_buf();
    let rustc = |args: &[&str]| run(&compiler, args);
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
    let host = host.ok_or("rustc names no host")?;
    Ok((host.to_string(), bin))
}
