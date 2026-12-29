/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Cargo's build.warnings is a policy on compiler diagnostics, including replayed
//! diagnostics. It does not change the crate's lint levels or cargo:warning messages.

use super::diagnostic_dedupe::strip_ansi;
use anyhow::{bail, Result};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub(super) const DENIED: &str = "warnings are denied by `build.warnings` configuration";

#[derive(Clone, Debug, Default)]
pub enum Policy {
    #[default]
    Warn,
    Allow,
    Deny(Arc<AtomicBool>),
}

pub(super) fn load(dir: &Path) -> Result<Policy> {
    let Some(setting) = super::cargo_config_value::get(dir, "build.warnings")? else {
        return Ok(Policy::Warn);
    };
    match setting.as_str()? {
        "warn" => Ok(Policy::Warn),
        "allow" => Ok(Policy::Allow),
        "deny" => Ok(Policy::Deny(Arc::default())),
        other => bail!("invalid build.warnings value {other:?}, expected warn, allow or deny"),
    }
}

pub(super) fn warning(line: &str) -> bool {
    if line.starts_with('{') {
        return serde_json::from_str::<serde_json::Value>(line).is_ok_and(|v| {
            v["level"] == "warning" && v["message"].is_string() && v["spans"].is_array()
        });
    }
    let line = strip_ansi(line);
    if line.starts_with("warning:") || line.starts_with("warning[") {
        return true;
    }
    // Short output has a file, line and column before the level. A line of
    // source code quoted in another diagnostic must not count as a warning.
    line.split_once(": warning")
        .is_some_and(|(location, rest)| {
            (rest.starts_with(':') || rest.starts_with('['))
                && location
                    .rsplit(':')
                    .take(2)
                    .filter(|n| n.parse::<u32>().is_ok())
                    .count()
                    == 2
        })
}

impl Policy {
    pub(super) fn denied(&self) -> bool {
        matches!(self, Self::Deny(seen) if seen.load(Ordering::Relaxed))
    }

    pub(super) fn apply(&self, text: String) -> String {
        match self {
            Self::Warn => text,
            Self::Deny(seen) => {
                if text.lines().any(warning) {
                    seen.store(true, Ordering::Relaxed);
                }
                text
            }
            Self::Allow => {
                let mut hide = false;
                text.split_inclusive('\n')
                    .filter(|line| {
                        if !line.starts_with(char::is_whitespace) {
                            hide = warning(line);
                        }
                        !hide
                    })
                    .collect()
            }
        }
    }
}
