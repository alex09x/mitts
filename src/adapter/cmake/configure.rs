/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! CMake's configure step with the Ninja generator. When Ninja is not installed, CMake's
//! make program is a small `ninja` script that runs `mitts cmake ninja`, which answers
//! `--version` and `-t` and builds configure's test projects (`try_compile`).

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The Ninja version Mitts' Ninja mode reports: new enough for every CMake feature it reads.
pub const NINJA_VERSION: &str = "1.12.1";

pub fn cmake_program() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("MITTS_CMAKE") {
        return Ok(PathBuf::from(path));
    }
    super::toolchain::which("cmake").context("`cmake` not found in PATH (or set MITTS_CMAKE)")
}

/// Configures `source` into `build` unless `build/build.ninja` already exists.
pub fn ensure_configured(source: &Path, build: &Path, extra: &[String], verbose: u8) -> Result<()> {
    if build.join("build.ninja").is_file() {
        if !extra.is_empty() {
            eprintln!(
                "warning: {} is already configured; configure arguments are ignored \
                 (remove the directory to configure again)",
                build.display()
            );
        }
        return Ok(());
    }
    std::fs::create_dir_all(build)?;
    let cmake = cmake_program()?;
    let mut command = Command::new(&cmake);
    command
        .arg("-S")
        .arg(source)
        .arg("-B")
        .arg(build)
        .arg("-G")
        .arg("Ninja");
    let ninja_given = extra.iter().any(|a| a.starts_with("-DCMAKE_MAKE_PROGRAM"));
    if !ninja_given && super::toolchain::which("ninja").is_none() {
        let stub = write_stub(build)?;
        command.arg(format!("-DCMAKE_MAKE_PROGRAM={}", stub.display()));
    }
    command.args(extra);
    if verbose > 0 {
        eprintln!("      Running {command:?}");
    }
    eprintln!(
        "  Configuring {} with {}",
        source.display(),
        cmake.display()
    );
    let status = command
        .status()
        .with_context(|| format!("failed to run {}", cmake.display()))?;
    if !status.success() {
        bail!("CMake configure failed ({status})");
    }
    if !build.join("build.ninja").is_file() {
        bail!(
            "CMake did not write {}",
            build.join("build.ninja").display()
        );
    }
    Ok(())
}

fn write_stub(build: &Path) -> Result<PathBuf> {
    let dir = build.join(".mitts").join("bin");
    std::fs::create_dir_all(&dir)?;
    let stub = dir.join("ninja");
    let mitts = crate::core::process::own_executable()?;
    let quoted = super::ninja::shell_escape(&mitts.to_string_lossy());
    let script = format!(
        "#!/bin/sh\n\
         # Written by `mitts cmake build`: CMake's make program is Mitts' Ninja mode.\n\
         exec {quoted} cmake ninja \"$@\"\n"
    );
    std::fs::write(&stub, script)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(stub)
}
