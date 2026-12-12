/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts cmake ninja ARGS`: the Ninja command line CMake uses for its make program —
//! `--version`, `-C DIR`, `-t TOOL`, `-j N`, `-v`, `-k N` and targets — so configure's
//! `try_compile` and `cmake --build` work without Ninja installed.

use super::{build_directory, configure::NINJA_VERSION, CmakeBuildOptions};
use anyhow::{bail, Context, Result};
use std::path::PathBuf;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Request {
    pub version: bool,
    pub tool: Option<String>,
    pub dir: Option<PathBuf>,
    pub jobs: Option<usize>,
    pub verbose: u8,
    pub targets: Vec<String>,
}

pub fn parse(args: &[String]) -> Result<Request> {
    let mut request = Request::default();
    let mut i = 0;
    let value = |i: &mut usize, flag: &str| -> Result<String> {
        *i += 1;
        args.get(*i)
            .cloned()
            .with_context(|| format!("`{flag}` needs a value"))
    };
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--version" => request.version = true,
            "-C" => request.dir = Some(PathBuf::from(value(&mut i, arg)?)),
            "-t" => {
                request.tool = Some(value(&mut i, arg)?);
                break;
            }
            "-j" => request.jobs = Some(value(&mut i, arg)?.parse()?),
            "-v" | "--verbose" => request.verbose += 1,
            // Keep-going, debug and warning flags change nothing Mitts does.
            "-k" | "-d" | "-w" => {
                value(&mut i, arg)?;
            }
            "-f" => {
                let file = value(&mut i, arg)?;
                if file != "build.ninja" {
                    bail!("only build.ninja is supported, not `{file}`");
                }
            }
            _ if arg.starts_with("-j") => request.jobs = Some(arg[2..].parse()?),
            _ if arg.starts_with("-C") => request.dir = Some(PathBuf::from(&arg[2..])),
            _ if arg.starts_with('-') => bail!("unsupported Ninja option `{arg}`"),
            _ => request.targets.push(arg.to_string()),
        }
        i += 1;
    }
    Ok(request)
}

pub fn run(args: &[String]) -> Result<i32> {
    let request = parse(args)?;
    if request.version {
        println!("{NINJA_VERSION}");
        return Ok(0);
    }
    // recompact, restat, cleandead: bookkeeping of Ninja's own logs, which Mitts has not.
    if request.tool.is_some() {
        return Ok(0);
    }
    if let Some(jobs) = request.jobs {
        crate::core::jobs::set_flag_limit(jobs);
    }
    let dir = std::env::current_dir()?.join(request.dir.unwrap_or_else(|| ".".into()));
    let dir = dir.canonicalize()?;
    // Configure's scratch projects (CMakeFiles/CMakeTmp, CMakeScratch) are not worth caching.
    let scratch = dir.components().any(|c| c.as_os_str() == "CMakeFiles");
    let options = CmakeBuildOptions {
        targets: request.targets,
        no_cache: scratch,
        verbose: request.verbose,
        ..CmakeBuildOptions::default()
    };
    build_directory(&dir, &options)
}

#[cfg(test)]
mod tests {
    use super::parse;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn cmake_invocations_parse() {
        let r = parse(&args(&["-C", "/b/CMakeFiles/CMakeTmp", "cmTC_1a2b"])).unwrap();
        assert_eq!(
            r.dir.as_deref(),
            Some(std::path::Path::new("/b/CMakeFiles/CMakeTmp"))
        );
        assert_eq!(r.targets, ["cmTC_1a2b"]);
        let r = parse(&args(&["-C", "x", "-t", "restat", "build.ninja"])).unwrap();
        assert_eq!(r.tool.as_deref(), Some("restat"));
        let r = parse(&args(&["-j8", "-v", "all"])).unwrap();
        assert_eq!((r.jobs, r.verbose), (Some(8), 1));
        assert!(parse(&args(&["--version"])).unwrap().version);
        assert!(parse(&args(&["-n"])).is_err());
    }
}
