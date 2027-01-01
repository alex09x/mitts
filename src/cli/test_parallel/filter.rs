/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Test selection contributed by juliandzzz in Mitts PR #464
 * Copyright (c) 2026 Alexander Panasenko (original runner)
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::TestArgs;

pub(super) fn takes_value(option: &str) -> bool {
    matches!(
        option,
        "--test-threads" | "--color" | "--format" | "--logfile" | "--shuffle-seed" | "-Z"
    )
}

fn set_once(flag: &mut bool, arg: &str) -> Result<(), String> {
    if *flag {
        return Err(format!("{arg} given more than once"));
    }
    *flag = true;
    Ok(())
}

/// Test-selection filters parsed from `mitts test` options and trailing `-- <TEST_ARGS>...`.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ParallelFilter {
    /// Positive test-name filters (OR'd, matching libtest); empty selects every test.
    pub filters: Vec<String>,
    /// Negative filters from `--skip <PAT>` / `--skip=<PAT>` (any match excludes the test).
    pub skips: Vec<String>,
    /// Require exact test-name matches (`--exact` before or after `--`).
    pub exact: bool,
    /// Run only `#[ignore]` tests (`--ignored` before or after `--`).
    pub ignored_only: bool,
    /// Run both normal and `#[ignore]` tests (`--include-ignored` after `--`).
    pub include_ignored: bool,
}

impl ParallelFilter {
    /// Combines CLI flags (`TESTNAME`, `--exact`, `--ignored`) with libtest arguments after `--`.
    pub fn from_args(args: &TestArgs) -> Result<Self, String> {
        let mut parsed = Self {
            filters: args.filter.iter().cloned().collect(),
            skips: Vec::new(),
            exact: false,
            ignored_only: false,
            include_ignored: false,
        };
        let mut iter = args.test_args.iter();
        let mut positional_only = false;
        while let Some(arg) = iter.next() {
            if positional_only {
                parsed.filters.push(arg.clone());
                continue;
            }
            match arg.as_str() {
                "--" => positional_only = true,
                "--exact" => set_once(&mut parsed.exact, arg)?,
                "--ignored" => set_once(&mut parsed.ignored_only, arg)?,
                "--include-ignored" => set_once(&mut parsed.include_ignored, arg)?,
                "--skip" => parsed
                    .skips
                    .push(iter.next().ok_or("--skip requires a pattern")?.clone()),
                option if takes_value(option) => {
                    iter.next()
                        .ok_or_else(|| format!("{arg} requires a value"))?;
                }
                other => {
                    if let Some(pattern) = other.strip_prefix("--skip=") {
                        parsed.skips.push(pattern.to_owned());
                    } else if matches!(
                        other.split_once('='),
                        Some(("--ignored" | "--include-ignored" | "--exact", _))
                    ) {
                        return Err(format!("{other} does not take a value"));
                    } else if !other.starts_with('-') {
                        parsed.filters.push(other.to_owned());
                    }
                }
            }
        }
        // The serial runner sends a flag supplied on both sides of -- only once.
        parsed.exact |= args.exact;
        parsed.ignored_only |= args.ignored;
        if parsed.ignored_only && parsed.include_ignored {
            return Err("--include-ignored and --ignored are mutually exclusive".into());
        }
        Ok(parsed)
    }

    /// Whether `name` passes the positive filters and is not excluded by `--skip`.
    pub fn matches(&self, name: &str) -> bool {
        let matches_pattern = |pattern: &str| super::selected(name, Some(pattern), self.exact);
        let included = self.filters.is_empty() || self.filters.iter().any(|f| matches_pattern(f));
        let skipped = self.skips.iter().any(|s| matches_pattern(s));
        included && !skipped
    }
}
