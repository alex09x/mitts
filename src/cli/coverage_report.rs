/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The report of a coverage run: from the run itself or, later, from its saved profiles.

use crate::adapter::{RustAdapter, RustBuildOptions};
use crate::cli::coverage_types::CoverageArgs;
use crate::cli::ui::Ui;
use anstream::{eprint, eprintln, println};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn coverage_exclusions(args: &CoverageArgs, ws_root: &Path) -> String {
    let cache = crate::core::cache_root::resolve(args.cache_dir.as_deref());
    let cache = if cache.is_absolute() {
        cache
    } else {
        ws_root.join(cache)
    };
    // A path through a symlink (macOS's /var is /private/var) is recorded in a profile as it was
    // given to the compiler, so the cache is excluded under both spellings.
    let canonical_cache = fs::canonicalize(&cache).unwrap_or_else(|_| cache.clone());
    let mut cache_spellings = vec![canonical_cache];
    if !cache_spellings.contains(&cache) {
        cache_spellings.push(cache);
    }
    // A path separator in a profile is `/` or, on Windows, `\`: every separator in these
    // patterns matches either. A canonical Windows path's verbatim prefix (`\\?\C:\…`) is
    // not in the names the compiler recorded, so it is dropped.
    const SEP: &str = r"[/\\]";
    let escape = |path: &Path| {
        let text = path.to_string_lossy();
        let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
        let mut out = String::new();
        for c in text.chars() {
            if c == '/' || c == '\\' {
                out.push_str(SEP);
            } else if ".+*?()|[]{}^$".contains(c) {
                out.push('\\');
                out.push(c);
            } else {
                out.push(c);
            }
        }
        out
    };
    let mut patterns: Vec<String> = [
        ".cargo", "rustc",
        // Standard library sources of a rustup toolchain, for example on macOS.
        "rustlib", "target",
    ]
    .iter()
    .map(|dir| {
        let dir = dir.replace('.', r"\.");
        match dir.as_str() {
            "rustlib" => format!("{SEP}rustlib{SEP}src{SEP}"),
            _ => format!("{SEP}{dir}{SEP}"),
        }
    })
    .collect();
    patterns.push(format!(r"\.mitts{SEP}"));
    for cache in &cache_spellings {
        for dir in ["sources", "git"] {
            patterns.push(format!("{}{SEP}", escape(&cache.join(dir))));
        }
    }
    if let Some(pattern) = &args.ignore_filename_regex {
        patterns.push(format!("({pattern})"));
    }
    format!("--ignore-filename-regex=({})", patterns.join("|"))
}

/// What a coverage run leaves beside `mitts.profdata`, for `mitts llvm-cov report`.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct SavedRun {
    /// Written by `--no-report` and not reported yet: the next such run adds to it.
    pub(super) collecting: bool,
    pub(super) objects: Vec<PathBuf>,
}

impl SavedRun {
    pub(super) fn load(profdata_dir: &Path) -> Option<Self> {
        let text = fs::read(profdata_dir.join("mitts-objects.json")).ok()?;
        serde_json::from_slice(&text).ok()
    }

    pub(super) fn store(&self, profdata_dir: &Path) -> std::io::Result<()> {
        fs::write(
            profdata_dir.join("mitts-objects.json"),
            serde_json::to_vec(self)?,
        )
    }
}

/// `mitts llvm-cov report`: a report of the last run's profiles; no test runs (#382).
pub fn report_saved(
    args: &CoverageArgs,
    llvm_cov: &Path,
    manifest_path: &Path,
    opt: &RustBuildOptions,
    start: std::time::Instant,
) -> i32 {
    let profdata_dir = match RustAdapter::resolve_target_dir(manifest_path, opt) {
        Ok(target) => target.join("coverage"),
        Err(err) => {
            Ui::report_error(&err);
            return 1;
        }
    };
    let ws_root = crate::adapter::rust::compiler_resolve::find_workspace_root(manifest_path);
    let merged = profdata_dir.join("mitts.profdata");
    let run = SavedRun::load(&profdata_dir).filter(|_| merged.is_file());
    let Some(mut run) = run else {
        eprintln!(
            "error: no coverage data in {}; run `mitts llvm-cov --no-report` first",
            profdata_dir.display()
        );
        return 1;
    };
    if let Some(gone) = run.objects.iter().find(|object| !object.is_file()) {
        eprintln!(
            "error: {} of the last coverage run is gone; run `mitts llvm-cov --no-report` again",
            gone.display()
        );
        return 1;
    }
    let profdata = profdata_dir.join(format!("mitts-{}.profdata", std::process::id()));
    run.collecting = false;
    if let Err(error) = fs::copy(&merged, &profdata).and_then(|_| run.store(&profdata_dir)) {
        eprintln!("mitts coverage error: cannot read the saved profiles: {error}");
        return 1;
    }
    report_coverage(
        args,
        llvm_cov,
        profdata,
        &run.objects,
        &profdata_dir,
        &ws_root,
        start,
    )
}

/// Runs `llvm-cov` for the asked format and checks the threshold; removes `pid_profdata`.
pub(super) fn report_coverage(
    args: &CoverageArgs,
    llvm_cov: &Path,
    pid_profdata: PathBuf,
    objects: &[PathBuf],
    profdata_dir: &Path,
    ws_root: &Path,
    start: std::time::Instant,
) -> i32 {
    if objects.is_empty() {
        let _ = fs::remove_file(&pid_profdata);
        eprintln!("mitts coverage error: the coverage run has no test executables");
        return 1;
    }
    let mut cov_cmd = Command::new(llvm_cov);
    cov_cmd.current_dir(ws_root);
    let out_dir = args
        .output_dir
        .clone()
        .unwrap_or_else(|| profdata_dir.join("report"));

    // A single-file report (--output-path, or LCOV's lcov.info) is captured and written to a file
    // instead of reaching stdout.
    let report_file: Option<PathBuf> = match (&args.output_path, args.lcov) {
        (Some(path), _) => Some(path.clone()),
        (None, true) => Some(out_dir.join("lcov.info")),
        (None, false) => None,
    };
    if args.html {
        let _ = fs::create_dir_all(&out_dir);
        cov_cmd.arg("show");
        cov_cmd.arg(format!("--instr-profile={}", pid_profdata.display()));
        cov_cmd.arg(format!("--output-dir={}", out_dir.display()));
        cov_cmd.arg("--format=html");
        cov_cmd.arg("--show-line-counts-or-regions");
    } else if args.lcov {
        cov_cmd.arg("export");
        cov_cmd.arg(format!("--instr-profile={}", pid_profdata.display()));
        cov_cmd.arg("--format=lcov");
    } else if args.json {
        cov_cmd.arg("export");
        cov_cmd.arg(format!("--instr-profile={}", pid_profdata.display()));
        if args.summary_only {
            cov_cmd.arg("--summary-only");
        }
    } else {
        cov_cmd.arg("report");
        cov_cmd.arg(format!("--instr-profile={}", pid_profdata.display()));
        // `--color`, `NO_COLOR` and a pipe decide, as for the rest of the output (#383).
        let choice = anstream::AutoStream::choice(&std::io::stdout());
        let colored = report_file.is_none() && choice != anstream::ColorChoice::Never;
        cov_cmd.arg(format!("--use-color={colored}"));
    }

    cov_cmd.arg(&objects[0]);
    for extra_bin in &objects[1..] {
        cov_cmd.arg(format!("--object={}", extra_bin.display()));
    }
    let exclusions = coverage_exclusions(args, ws_root);
    cov_cmd.arg(&exclusions);

    let cov_status = if let Some(path) = &report_file {
        match cov_cmd.output() {
            Ok(out) => {
                if out.status.success() {
                    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                        let _ = fs::create_dir_all(parent);
                    }
                    if let Err(err) = fs::write(path, &out.stdout) {
                        let _ = fs::remove_file(&pid_profdata);
                        eprintln!(
                            "mitts coverage error: cannot write report to {}: {err}",
                            path.display()
                        );
                        return 1;
                    }
                } else {
                    eprint!("{}", String::from_utf8_lossy(&out.stderr));
                }
                out.status
            }
            Err(err) => {
                let _ = fs::remove_file(&pid_profdata);
                eprintln!("mitts coverage error: failed to run llvm-cov: {}", err);
                return 1;
            }
        }
    } else {
        if !args.json_report_on_stdout() && !args.quiet {
            println!();
        }
        match cov_cmd.status() {
            Ok(s) => s,
            Err(err) => {
                let _ = fs::remove_file(&pid_profdata);
                eprintln!("mitts coverage error: failed to run llvm-cov: {}", err);
                return 1;
            }
        }
    };

    if !cov_status.success() {
        let _ = fs::remove_file(&pid_profdata);
        eprintln!("mitts coverage error: llvm-cov report failed");
        return cov_status.code().unwrap_or(1);
    }

    if let Some(threshold) = args.fail_under_lines {
        let mut check_cmd = Command::new(llvm_cov);
        check_cmd.current_dir(ws_root);
        check_cmd.arg("export").arg("--summary-only");
        check_cmd.arg(format!("--instr-profile={}", pid_profdata.display()));
        check_cmd.arg(&objects[0]);
        for extra_bin in &objects[1..] {
            check_cmd.arg(format!("--object={}", extra_bin.display()));
        }
        check_cmd.arg(&exclusions);
        let percent = check_cmd
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| serde_json::from_slice::<serde_json::Value>(&output.stdout).ok())
            .and_then(|v| {
                v.get("data")
                    .and_then(|d| d.get(0))
                    .and_then(|d0| d0.get("totals"))
                    .and_then(|tot| tot.get("lines"))
                    .and_then(|lines| lines.get("percent"))
                    .and_then(|p| p.as_f64())
            });
        if let Some(pct) = percent {
            if pct < threshold {
                let _ = fs::remove_file(&pid_profdata);
                eprintln!(
                    "mitts coverage error: line coverage {:.2}% is below threshold {:.2}%",
                    pct, threshold
                );
                return 1;
            }
            let message = format!(
                "mitts coverage: line coverage {:.2}% meets threshold {:.2}%",
                pct, threshold
            );
            if args.json_report_on_stdout() {
                eprintln!("{message}");
            } else {
                println!("{message}");
            }
        } else {
            let _ = fs::remove_file(&pid_profdata);
            eprintln!("mitts coverage error: unable to calculate line coverage threshold");
            return 1;
        }
    }

    let _ = fs::remove_file(&pid_profdata);
    let dur = format!("{:.2}s", start.elapsed().as_secs_f64());
    if !args.quiet {
        if let (Some(path), Some(_)) = (&report_file, &args.output_path) {
            Ui::stage_item(
                true,
                &Ui::badge_cached(),
                &format!("Report saved to {}", path.display()),
            );
        }
        if args.html {
            Ui::stage_item(
                true,
                &Ui::badge_cached(),
                &format!("HTML report saved to {}", out_dir.display()),
            );
        }
    }
    if args.html && args.open {
        let index = out_dir.join("index.html");
        let _ = Command::new("open").arg(&index).status();
    }
    if !args.json_report_on_stdout() && !args.quiet {
        Ui::finish("coverage", &dur, "Coverage report completed");
    }

    0
}
