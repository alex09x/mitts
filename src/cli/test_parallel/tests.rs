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

use super::*;

#[test]
fn listing_flags_used_as_values_do_not_change_the_runner() {
    let query =
        |args: &[&str]| wants_report(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert!(query(&["--list", "--skip", "slow"]));
    assert!(query(&["--color", "never", "--help"]));
    assert!(!query(&["--skip", "--list"]));
    assert!(!query(&["--logfile", "-h"]));
    assert!(!query(&["--", "--help"]));
}

#[test]
fn all_the_cores_by_default_and_the_requested_number_otherwise() {
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    assert_eq!(jobs_for(0), cores);
    assert!(jobs_for(0) >= 1);
    assert_eq!(jobs_for(7), 7);
    assert_eq!(jobs_for(1), 1);
}

#[test]
fn a_list_gives_the_tests_and_not_the_benchmarks_or_the_summary() {
    let names = parse_list(
        "alpha::one: test\nalpha::two: test\nspeed: benchmark\n\n3 tests, 1 benchmarks\n",
    );
    assert_eq!(
        names.into_iter().collect::<Vec<_>>(),
        ["alpha::one", "alpha::two"]
    );
}

#[test]
fn the_filter_matches_a_part_of_the_name_unless_exact() {
    assert!(selected("a::b::c", None, false));
    assert!(selected("a::b::c", Some("b::"), false));
    assert!(!selected("a::b::c", Some("x"), false));
    assert!(selected("a::b::c", Some("a::b::c"), true));
    assert!(!selected("a::b::c", Some("b"), true));
}

#[test]
fn parallel_filter_honors_skip_exact_multiple_filters_and_ignored_after_separator() {
    let args = TestArgs {
        filter: Some("integration::".into()),
        test_args: vec![
            "--skip".into(),
            "slow_case".into(),
            "--skip=flaky".into(),
            "--test-threads".into(),
            "1".into(),
            "--color".into(),
            "never".into(),
            "--include-ignored".into(),
        ],
        ..Default::default()
    };
    let filter = ParallelFilter::from_args(&args).unwrap();
    assert_eq!(filter.filters, ["integration::"]);
    assert_eq!(filter.skips, ["slow_case", "flaky"]);
    assert!(filter.include_ignored);
    assert!(filter.matches("integration::fast"));
    assert!(!filter.matches("integration::slow_case"));
    assert!(!filter.matches("integration::flaky_net"));
    assert!(!filter.matches("unit::fast"));

    let exact_args = TestArgs {
        test_args: vec![
            "--exact".into(),
            "a::one".into(),
            "a::two".into(),
            "--skip".into(),
            "a::two".into(),
        ],
        ..Default::default()
    };
    let exact = ParallelFilter::from_args(&exact_args).unwrap();
    assert!(exact.exact);
    assert!(exact.matches("a::one"));
    assert!(!exact.matches("a::one_extra"));
    assert!(!exact.matches("a::two"));
}
