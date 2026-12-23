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
use std::process::Command;

#[derive(clap::Args, Debug, Clone)]
pub struct RustcArgs {
    #[command(flatten)]
    pub build_args: BuildArgs,

    /// Build nothing and print what rustc says about the target with the flags of a build (`cfg`, `target-spec-json`, ...)
    #[arg(long, value_name = "INFO")]
    pub print: Option<String>,
}

pub fn handle_rustc(args: &RustcArgs) -> i32 {
    if args.build_args.linker.is_some() {
        eprintln!("error: --linker=mitts applies to executables; use mitts build, run or test");
        return 101;
    }
    let mut specs = args
        .build_args
        .package
        .iter()
        .chain(&args.build_args.packages);
    if specs.any(|spec| super::package_specs::is_pattern(spec)) {
        eprintln!("error: glob patterns on package selection are not supported.");
        return 101;
    }
    if let Some(info) = &args.print {
        return print(info, &args.build_args);
    }
    let mut args = args.build_args.clone();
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

/// `rustc --print INFO` as rustc would answer in a build: for its target and with its
/// `RUSTFLAGS`. rust-analyzer asks for the `cfg`s of the target this way.
fn print(info: &str, args: &BuildArgs) -> i32 {
    use crate::adapter::rust::{build_script_tool_env, compiler_resolve, key_flags};
    if let Err(error) = crate::adapter::rust::cargo_config_cli::set(&args.config) {
        eprintln!("error: {error:#}");
        return 101;
    }
    let opt = super::build::to_rust_options(args);
    let target = key_flags::resolve_explicit_target(&opt);
    let dir = opt.manifest_path.as_deref().and_then(|m| m.parent());
    let dir = dir.unwrap_or(std::path::Path::new("."));
    let mut rustc = Command::new(compiler_resolve::resolve_rustc());
    rustc.arg(format!("--print={info}"));
    if let Some(target) = &target {
        rustc.args(["--target", target]);
    }
    rustc.args(build_script_tool_env::rustflags(dir, target.as_deref()));
    rustc.args(&args.extra_args);
    match rustc.status() {
        Ok(status) => status.code().unwrap_or(101),
        Err(error) => {
            eprintln!("error: failed to run rustc: {error}");
            101
        }
    }
}
