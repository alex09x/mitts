/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts clippy --fix`: the `mitts fix` loop with Clippy as the linter, as
//! `cargo clippy --fix` runs `cargo fix` with clippy-driver. Clippy already lints only
//! the selected packages, so the `--no-deps` that `--fix` implies holds without more work.

use super::ClippyArgs;
use crate::cli::fix::{handle_fix, FixArgs};
use crate::cli::message_format::MessageFormat;

pub(super) fn run(args: &ClippyArgs) -> i32 {
    handle_fix(&fix_args(args))
}

fn fix_args(args: &ClippyArgs) -> FixArgs {
    let mut packages = args.package.iter().cloned().collect::<Vec<_>>();
    packages.extend(args.packages.iter().cloned());
    FixArgs {
        broken_code: args.broken_code,
        flags: args.flags.clone(),
        allow_no_vcs: args.allow_no_vcs,
        allow_dirty: args.allow_dirty,
        allow_staged: args.allow_staged,
        packages,
        workspace: args.workspace,
        exclude: args.exclude.clone(),
        lib: args.lib,
        bin: args.bin.clone(),
        bins: args.bins,
        example: args.example.clone(),
        examples: args.examples,
        test: args.test.clone(),
        tests: args.tests,
        bench: args.bench.clone(),
        benches: args.benches,
        all_targets: args.all_targets,
        features: args.features.clone(),
        all_features: args.all_features,
        no_default_features: args.no_default_features,
        target: args.target.clone(),
        release: args.release,
        profile: args.profile.clone(),
        target_dir: args.target_dir.clone(),
        jobs: args.jobs,
        manifest_path: args.manifest_path.clone(),
        no_cache: args.no_cache,
        cache_dir: args.cache_dir.clone(),
        locked: args.locked,
        offline: args.offline,
        frozen: args.frozen,
        quiet: args.quiet,
        verbose: args.verbose,
        keep_going: args.keep_going,
        message_format: (args.message_format != MessageFormat::Human)
            .then(|| args.message_format.to_string()),
        clippy: Some(args.extra_args.clone()),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clippy_fix_keeps_the_selection_and_the_driver_arguments() {
        let args = ClippyArgs {
            fix: true,
            allow_no_vcs: true,
            packages: vec!["a".into(), "b".into()],
            release: true,
            extra_args: vec!["-W".into(), "clippy::pedantic".into()],
            ..Default::default()
        };
        let fix = fix_args(&args);
        assert_eq!(fix.packages, ["a", "b"]);
        assert!(fix.allow_no_vcs && fix.release && !fix.allow_dirty);
        assert_eq!(fix.clippy.as_deref(), Some(&args.extra_args[..]));
        assert_eq!(fix.message_format, None);
    }
}
