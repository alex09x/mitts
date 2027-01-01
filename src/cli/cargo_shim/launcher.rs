/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2027 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Standalone Windows cargo.exe. Built once by build.rs and embedded in mitts.exe.

mod dispatch;
#[path = "../../core/file_id.rs"]
mod file_id;
mod location;

use std::io;
use std::process::Command;

fn run() -> io::Result<i32> {
    let argv: Vec<_> = std::env::args_os().collect();
    if let Some(code) = dispatch::run_if_for_real_cargo(&argv) {
        return Ok(code);
    }
    let own = std::env::current_exe()?;
    let target = location::target(&own)?;
    if location::is_launcher(&target) || dispatch::is_self(&target, &own) {
        return Err(io::Error::other("Mitts path points to a launcher"));
    }
    let status = Command::new(&target).args(&argv[1..]).status()
        .map_err(|e| io::Error::new(e.kind(), format!("cannot run {}: {e}", target.display())))?;
    Ok(status.code().unwrap_or(101))
}

fn main() {
    let code = run().unwrap_or_else(|error| {
        eprintln!("error: {error}. Run the installed mitts.exe shim again to update the path.");
        101
    });
    std::process::exit(code);
}
