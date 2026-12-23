/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Whether `mitts test` and `mitts build` compile a unit alike (#407).
//!
//! They mostly do: the `test` profile has the settings of `dev`, and only the tests themselves
//! get `--test`. Each had keys of its own for the project's crates all the same, so a test run
//! after a build compiled the whole workspace once more, and each command took the other's
//! files out of `target/`. Where a setting does differ, the keys and the incremental sessions
//! stay apart.

use super::profile::{resolve_unit_profile_for, UnitProfileSettings};
use super::types::PlannedCompilationUnit;
use std::path::Path;

/// Sets `tested_otherwise` on the project's units of a `test` plan.
pub(crate) fn assign(
    units: &mut [PlannedCompilationUnit],
    release: bool,
    ws_root: &Path,
) -> anyhow::Result<()> {
    for unit in units.iter_mut().filter(|unit| unit.is_workspace) {
        let settings = |test: bool| {
            resolve_unit_profile_for(
                &unit.manifest_path,
                &unit.package_name,
                unit.is_workspace,
                unit.for_host,
                release,
                test,
                unit.workspace_root.as_deref().or(Some(ws_root)),
            )
        };
        unit.tested_otherwise = differs(unit, &settings(false)?, &settings(true)?);
    }
    Ok(())
}

fn differs(
    unit: &PlannedCompilationUnit,
    build: &UnitProfileSettings,
    test: &UnitProfileSettings,
) -> bool {
    // `panic` is left out when tests are built: the test harness needs unwinding.
    let without_panic = build.panic.is_some()
        && !unit.for_host
        && !matches!(unit.kind.as_str(), "proc-macro" | "test" | "custom-test");
    build != test || without_panic
}
