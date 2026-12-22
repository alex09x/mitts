/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts rustc`: a build of the selected target whose extra arguments go to that target alone,
//! not to the libraries it links (#408).

use super::build::handle_build_as;
use super::BuildArgs;
use crate::adapter::BuildMode;
use anstream::eprintln;

pub fn handle_rustc(args: &BuildArgs) -> i32 {
    if args.linker.is_some() {
        eprintln!("error: --linker=mitts applies to executables; use mitts build, run or test");
        return 101;
    }
    let mut args = args.clone();
    args.native = true;
    args.cargo = false;
    // What rustc prints goes to stdout (`-- --print cfg`, `-- -Zunpretty=expanded`).
    args.quiet = true;
    // `cargo rustc` takes some names for a way to compile, whatever the manifest says of them:
    // `cargo expand` runs it with `--profile check`.
    let mode = match args.profile.as_deref() {
        Some("check") => {
            args.profile = None;
            BuildMode::Check
        }
        Some(name @ ("test" | "bench")) => {
            eprintln!("error: `mitts rustc --profile {name}` is not supported; use `mitts {name} --no-run`");
            return 101;
        }
        _ => BuildMode::Build,
    };
    handle_build_as(&args, |opt| {
        opt.mode = mode;
        opt.for_one_target = true;
    })
}
