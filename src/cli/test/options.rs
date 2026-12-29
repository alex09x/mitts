// Mitts Build — Rust test target selection and build options
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::TestArgs;
use crate::adapter::{BuildMode, RustBuildOptions};

pub(super) fn for_test(args: &TestArgs) -> RustBuildOptions {
    let mut extra_args = Vec::new();
    if args.workspace {
        extra_args.push("--workspace".to_string());
    }

    let all_examples = args.examples || args.all_targets;
    RustBuildOptions {
        build_warnings: Default::default(),
        manifest_path: crate::cli::manifest_discovery::discover_manifest(&args.manifest_path),
        package: args
            .package
            .clone()
            .or_else(|| args.packages.first().cloned()),
        packages: args
            .packages
            .iter()
            .skip(usize::from(args.package.is_none()))
            .cloned()
            .collect(),
        package_versions: Vec::new(),
        release: args.release,
        profile: None,
        target_dir: args.target_dir.clone(),
        features: args.features.clone(),
        no_default_features: args.no_default_features,
        all_features: args.all_features,
        extra_args,
        no_cache: args.no_cache,
        cache_dir: args.cache_dir.clone(),
        target_triple: args.target.clone(),
        locked: args.locked,
        offline: args.offline,
        frozen: args.frozen,
        fast_lock: None,
        native: true,
        cargo: false,
        verbose: args.verbose,
        mode: BuildMode::Test,
        progress: None,
        start_dir: None,
        test_targets: args.test.clone(),
        all_tests: args.tests || args.all_targets,
        all_benches: args.benches || args.all_targets,
        bench_targets: args.bench_names.clone(),
        all_examples,
        bin_targets: args.bin.clone(),
        all_bins: args.bins || args.all_targets,
        lib_only: args.lib || args.all_targets,
        doc_only: args.doc,
        doctest_plan: false,
        exclude: args.exclude.clone(),
        example_targets: args.example.clone(),
        test_all_examples: all_examples,
        inspect_only: false,
        keep_going: args.keep_going,
        for_one_target: false,
        crate_types: Vec::new(),
        quiet: args.quiet,
        json_diagnostics: args.message_format.is_json(),
        diagnostic_format: args.message_format.diagnostic_format(),
        share_workspace_crates: false,
        native_linker: None,
    }
}
