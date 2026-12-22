/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::cli::coverage_report::{report_coverage, SavedRun};
use crate::cli::coverage_types::CoverageArgs;
use crate::cli::ui::Ui;
use anstream::eprintln;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Resolves standard LLVM tools (llvm-profdata, llvm-cov) from the rustlib sysroot or PATH.
pub fn resolve_llvm_tool(tool_name: &str) -> Option<PathBuf> {
    let env_var = match tool_name {
        "llvm-profdata" => "MITTS_LLVM_PROFDATA",
        "llvm-cov" => "MITTS_LLVM_COV",
        _ => "",
    };
    if !env_var.is_empty() {
        if let Ok(val) = std::env::var(env_var) {
            if val == "missing" || val == "disabled" || val == "none" {
                return None;
            }
            if !val.is_empty() {
                let p = PathBuf::from(val);
                if p.is_file() {
                    return Some(p);
                }
                return None;
            }
        }
    }
    if let Ok(output) = Command::new("rustc").arg("--print").arg("sysroot").output() {
        if output.status.success() {
            let sysroot = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if let Ok(host_out) = Command::new("rustc").arg("-vV").output() {
                let host_str = String::from_utf8_lossy(&host_out.stdout);
                for line in host_str.lines() {
                    if let Some(host) = line.strip_prefix("host: ") {
                        let tool_path = PathBuf::from(&sysroot)
                            .join("lib")
                            .join("rustlib")
                            .join(host.trim())
                            .join("bin")
                            .join(format!("{tool_name}{}", std::env::consts::EXE_SUFFIX));
                        if tool_path.is_file() {
                            return Some(tool_path);
                        }
                    }
                }
            }
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for path in std::env::split_paths(&paths) {
            let candidate = path.join(tool_name);
            if candidate.is_file() {
                return Some(candidate);
            }
            #[cfg(windows)]
            {
                let candidate_exe = path.join(format!("{}.exe", tool_name));
                if candidate_exe.is_file() {
                    return Some(candidate_exe);
                }
            }
        }
    }
    None
}

fn collect_object_binaries(
    test_binaries: &[(String, PathBuf, HashMap<String, String>)],
    cli_binaries: &HashMap<String, PathBuf>,
) -> Vec<PathBuf> {
    let mut objects = Vec::new();
    let mut seen = HashSet::new();
    for (_, path, _) in test_binaries {
        let key = fs::canonicalize(path).unwrap_or_else(|_| path.clone());
        if seen.insert(key) {
            objects.push(path.clone());
        }
    }
    let mut cli_keys: Vec<_> = cli_binaries.keys().collect();
    cli_keys.sort();
    for k in cli_keys {
        let path = &cli_binaries[k];
        if path.is_file() {
            let key = fs::canonicalize(path).unwrap_or_else(|_| path.clone());
            if seen.insert(key) {
                objects.push(path.clone());
            }
        }
    }
    objects
}

#[allow(clippy::too_many_arguments)]
pub fn merge_and_report_coverage(
    args: &CoverageArgs,
    llvm_profdata: &Path,
    llvm_cov: &Path,
    profdata_dir: &Path,
    profraw_dir: &Path,
    ws_root: &Path,
    test_binaries: &[(String, PathBuf, HashMap<String, String>)],
    cli_binaries: &HashMap<String, PathBuf>,
    start: std::time::Instant,
) -> i32 {
    let pid_profdata = profdata_dir.join(format!("mitts-{}.profdata", std::process::id()));
    let merged_profdata = profdata_dir.join("mitts.profdata");
    let mut merge_cmd = Command::new(llvm_profdata);
    merge_cmd.arg("merge").arg("-sparse");
    // `--no-report` runs add up until a report is made of them.
    let earlier = SavedRun::load(profdata_dir).filter(|run| args.no_report && run.collecting);
    if earlier.is_some() && merged_profdata.is_file() {
        merge_cmd.arg(&merged_profdata);
    }

    let mut raw_count = 0;
    if let Ok(entries) = fs::read_dir(profraw_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("profraw") {
                merge_cmd.arg(&p);
                raw_count += 1;
            }
        }
    }

    if raw_count == 0 {
        let _ = fs::remove_dir_all(profraw_dir);
        eprintln!("mitts coverage error: no .profraw profile files generated during test run");
        return 1;
    }

    merge_cmd.arg("-o").arg(&pid_profdata);
    let merge_status = merge_cmd.status();
    let _ = fs::remove_dir_all(profraw_dir);
    if !merge_status.map(|s| s.success()).unwrap_or(false) {
        let _ = fs::remove_file(&pid_profdata);
        eprintln!("mitts coverage error: failed to merge raw profiles with llvm-profdata");
        return 1;
    }
    let mut objects = collect_object_binaries(test_binaries, cli_binaries);
    for object in earlier.into_iter().flat_map(|run| run.objects) {
        if !objects.contains(&object) {
            objects.push(object);
        }
    }
    let saved = SavedRun {
        collecting: args.no_report,
        objects,
    };
    let stored = fs::copy(&pid_profdata, &merged_profdata).and_then(|_| saved.store(profdata_dir));
    if args.no_report {
        let _ = fs::remove_file(&pid_profdata);
        if let Err(error) = stored {
            eprintln!("mitts coverage error: cannot save the profiles: {error}");
            return 1;
        }
        if !args.quiet {
            let dur = format!("{:.2}s", start.elapsed().as_secs_f64());
            Ui::finish("coverage", &dur, "Profiles saved for `llvm-cov report`");
        }
        return 0;
    }
    report_coverage(
        args,
        llvm_cov,
        pid_profdata,
        &saved.objects,
        profdata_dir,
        ws_root,
        start,
    )
}

/// A duplicate of this process's stderr, usable as a child's stdout.
pub(super) fn stderr_as_stdio() -> Option<std::process::Stdio> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        std::io::stderr()
            .as_fd()
            .try_clone_to_owned()
            .ok()
            .map(std::process::Stdio::from)
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        std::io::stderr()
            .as_handle()
            .try_clone_to_owned()
            .ok()
            .map(std::process::Stdio::from)
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}
