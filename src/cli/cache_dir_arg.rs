/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A relative cache directory (`--cache-dir ../cache`, `MITTS_CACHE_DIR=.cache`) is one place
//! for the whole build. rustc, build scripts and the jobserver get paths below it and run in
//! other directories: a vendored proc macro was not found, and rustc lost the jobserver.

use crate::core::cache_root::CACHE_DIR_VAR;
use std::ffi::OsString;
use std::path::Path;

fn absolute(path: &Path) -> OsString {
    std::path::absolute(path).map_or_else(|_| path.into(), Into::into)
}

/// Makes the cache directory of the environment and of the arguments absolute. What follows
/// `--` belongs to the program or the test executable. Call it before any thread starts.
pub fn apply(mut args: Vec<OsString>) -> Vec<OsString> {
    if let Some(dir) = std::env::var_os(CACHE_DIR_VAR).filter(|d| !d.is_empty()) {
        if Path::new(&dir).is_relative() {
            std::env::set_var(CACHE_DIR_VAR, absolute(Path::new(&dir)));
        }
    }
    let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
    for i in 1..end {
        if args[i - 1] == "--cache-dir" {
            args[i] = absolute(Path::new(&args[i]));
        } else if let Some(dir) = args[i]
            .to_str()
            .and_then(|a| a.strip_prefix("--cache-dir="))
        {
            let mut arg = OsString::from("--cache-dir=");
            arg.push(absolute(Path::new(dir)));
            args[i] = arg;
        }
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_mitts_own_cache_directory_becomes_absolute() {
        let here = std::env::current_dir().unwrap();
        let args = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
        let mut expected = args(&["mitts", "run", "--cache-dir"]);
        expected.push(here.join("c").into());
        expected.extend(args(&["--", "--cache-dir", "c"]));
        let given = args(&["mitts", "run", "--cache-dir", "c", "--", "--cache-dir", "c"]);
        assert_eq!(apply(given), expected);
        let joined = apply(args(&["mitts", "gc", "--cache-dir=c"]));
        assert_eq!(
            joined[2].to_str().unwrap(),
            format!("--cache-dir={}", here.join("c").display())
        );
    }
}
