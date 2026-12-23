/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use mitts::core::build_logger::BuildLogger;
use std::fs;
use std::time::Duration;

#[test]
fn test_m8_build_logger_lifecycle_and_file_output() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let log_file = temp_dir.path().join("build.log");

    let mut logger = BuildLogger::new(Some(log_file.clone()));

    // Record phase directly
    logger.record_phase("planning", Duration::from_millis(15), "planned 4 units");

    // Measure closure
    let answer = logger.measure("compilation", "compiled 4 units", || {
        std::thread::sleep(Duration::from_millis(10));
        42
    });
    assert_eq!(answer, 42);

    // Start phase timer
    let timer = logger.start_phase("caching");
    timer.finish_with_details("cached 4 objects");

    assert!(logger.total_elapsed() >= Duration::from_millis(10));
    assert_eq!(logger.phases().len(), 3);

    // Write log to file
    logger
        .write_trace("dev", 0, "success")
        .expect("write build log to file");
    assert!(log_file.is_file());

    let content = fs::read_to_string(&log_file).unwrap();
    assert!(content.contains("planning"));
    assert!(content.contains("compilation"));
    assert!(content.contains("caching"));
    assert!(content.contains("compiled 4 units"));
}
