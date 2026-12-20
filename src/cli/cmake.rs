/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts cmake build`: the experimental CMake adapter (Linux only for now).

use crate::adapter::cmake::{build, CmakeBuildOptions};
use clap::{Args, Subcommand};
use std::path::PathBuf;

#[derive(Args, Debug, Clone)]
pub struct CmakeArgs {
    #[command(subcommand)]
    pub command: CmakeCommand,
}

#[derive(Subcommand, Debug, Clone)]
pub enum CmakeCommand {
    /// Configure (once) and build a CMake project, with compiles and links from the cache
    #[command(
        after_help = "Experimental, Linux only. CMake configures with the Ninja generator; Mitts runs the build graph itself.\n\nExamples:\n  mitts cmake build\n  mitts cmake build -S . -B build -- -DCMAKE_BUILD_TYPE=Release\n  mitts cmake build -B build --target fmt -j 8"
    )]
    Build(CmakeBuildArgs),

    /// Ninja's command line, for CMake's make program when Ninja is not installed
    #[command(hide = true, disable_help_flag = true, disable_version_flag = true)]
    Ninja {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[derive(Args, Debug, Clone, Default)]
pub struct CmakeBuildArgs {
    /// Source directory (with the top-level CMakeLists.txt)
    #[arg(short = 'S', long = "source-dir", default_value = ".")]
    pub source_dir: PathBuf,

    /// Build directory
    #[arg(short = 'B', long = "build-dir", default_value = "build")]
    pub build_dir: PathBuf,

    /// Build only this target (a CMake target or an output path); repeatable
    #[arg(short = 't', long = "target")]
    pub targets: Vec<String>,

    /// Number of parallel jobs
    #[arg(short = 'j', long)]
    pub jobs: Option<u64>,

    /// Mitts cache root (default: MITTS_CACHE_DIR or the user cache directory)
    #[arg(long)]
    pub cache_dir: Option<PathBuf>,

    /// Build without reading or writing the shared cache
    #[arg(long)]
    pub no_cache: bool,

    /// Remap checkout paths and share eligible GCC objects across build trees
    #[arg(long)]
    pub portable: bool,

    /// Use compiler depfiles and exact cache hits without a separate preprocessing pass
    #[arg(long, conflicts_with_all = ["portable", "no_cache"])]
    pub single_pass: bool,

    /// Link C and C++ targets with Mitts Link on Linux
    #[arg(long, value_enum)]
    pub linker: Option<super::build_flags::Linker>,

    /// Print commands and why an edge ran uncached
    #[arg(short = 'v', long, action = clap::ArgAction::Count)]
    pub verbose: u8,

    /// Arguments for CMake's first configure, after `--`
    #[arg(last = true)]
    pub configure_args: Vec<String>,
}

pub fn handle_cmake(args: &CmakeArgs) -> i32 {
    match &args.command {
        CmakeCommand::Ninja { args } => match crate::adapter::cmake::ninja_mode::run(args) {
            Ok(code) => code,
            Err(error) => {
                eprintln!("ninja: error: {error:#}");
                1
            }
        },
        CmakeCommand::Build(build_args) => {
            let options = CmakeBuildOptions {
                source_dir: Some(build_args.source_dir.clone()),
                build_dir: Some(build_args.build_dir.clone()),
                targets: build_args.targets.clone(),
                cache_dir: build_args.cache_dir.clone(),
                no_cache: build_args.no_cache,
                portable: build_args.portable,
                single_pass: build_args.single_pass,
                mitts_link: build_args.linker.is_some(),
                verbose: build_args.verbose,
                configure_args: build_args.configure_args.clone(),
            };
            match build(&options) {
                Ok(code) => code,
                Err(error) => {
                    eprintln!("error: {error:#}");
                    101
                }
            }
        }
    }
}
