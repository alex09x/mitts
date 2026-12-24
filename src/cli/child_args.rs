/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a Mitts process that this one starts has to be told. `mitts fix`, `mitts install` and
//! `mitts package` build in another process, and the options given to them hold there as well.

use super::color::ColorWhen;
use std::sync::RwLock;

static GLOBAL: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// Notes the options that belong to `mitts` and not to one of its commands.
pub fn set_global(color: Option<ColorWhen>, unstable: &[String]) {
    let color = color.into_iter().flat_map(|when| ["--color", when.name()]);
    let unstable = unstable.iter().flat_map(|flag| ["-Z", flag.as_str()]);
    let args = color.chain(unstable).map(str::to_string).collect();
    *GLOBAL.write().unwrap_or_else(|e| e.into_inner()) = args;
}

/// Those options, every `--config` value, and `--ignore-rust-version` when it was given.
pub fn child_args() -> Vec<String> {
    let mut args = GLOBAL.read().unwrap_or_else(|e| e.into_inner()).clone();
    args.extend(crate::adapter::rust::cargo_config_cli::child_args());
    args
}
