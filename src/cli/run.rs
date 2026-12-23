/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::adapter::rust::manifest::CargoToml;
use crate::adapter::rust::workspace_members::{default_members, members, Member};
use crate::adapter::{RustAdapter, RustBuildOptions};
use crate::cli::build::to_rust_options;
use crate::cli::terminal::TerminalGuard;
use crate::cli::ui::Ui;
use crate::cli::RunArgs;
use crate::core::ActionKind;
use anstream::eprintln;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

struct SelectedRunTarget {
    pkg_name: String,
    pkg_dir: PathBuf,
    bin_name: String,
    is_example: bool,
    is_library: bool,
}

fn resolve_run_target(
    opt: &RustBuildOptions,
    manifest_path: &Path,
) -> std::result::Result<SelectedRunTarget, i32> {
    let root_toml = match CargoToml::from_file(manifest_path) {
        Ok(t) => t,
        Err(err) => {
            Ui::report_error(&err);
            return Err(1);
        }
    };
    let root = match CargoToml::find_workspace_root(manifest_path, &root_toml) {
        Ok(Some((root, _))) => root,
        _ => manifest_path.to_path_buf(),
    };
    let is_wanted = |member: &Member| !opt.exclude.contains(&member.name);
    let selected = members(&root).and_then(|mut members| {
        let names: Vec<String> = match &opt.package {
            Some(spec) => {
                members.retain(|member| super::package_specs::is_named(member, spec));
                return Ok(members);
            }
            None => {
                let default = default_members(&root, &members)?;
                default.iter().map(|member| member.name.clone()).collect()
            }
        };
        members.retain(|member| is_wanted(member) && names.contains(&member.name));
        Ok(members)
    });
    let candidate_pkgs = match selected {
        Ok(selected) => selected,
        Err(err) => {
            Ui::report_error(&err);
            return Err(1);
        }
    };
    if let (true, Some(package)) = (candidate_pkgs.is_empty(), &opt.package) {
        eprintln!(
            "error: package(s) `{package}` not found in workspace `{}`",
            root.parent().unwrap_or(Path::new(".")).display()
        );
        return Err(101);
    }

    let mut all_bins: Vec<SelectedRunTarget> = Vec::new();
    for package in &candidate_pkgs {
        for t in package.manifest.discover_targets(&package.dir) {
            if matches!(t.kind.as_str(), "bin" | "example") {
                all_bins.push(SelectedRunTarget {
                    pkg_name: package.name.clone(),
                    pkg_dir: package.dir.clone(),
                    bin_name: t.name,
                    is_example: t.kind == "example",
                    is_library: t.crate_types != ["bin"],
                });
            }
        }
    }
    all_bins.sort_by(|a, b| {
        a.bin_name
            .cmp(&b.bin_name)
            .then_with(|| a.pkg_name.cmp(&b.pkg_name))
    });

    if !opt.example_targets.is_empty() {
        if !opt.bin_targets.is_empty() || opt.example_targets.len() > 1 {
            eprintln!("error: `mitts run` accepts one `--bin` or `--example` target");
            return Err(101);
        }
        let requested = &opt.example_targets[0];
        let matches: Vec<_> = all_bins
            .into_iter()
            .filter(|target| target.is_example && &target.bin_name == requested)
            .collect();
        return match matches.len() {
            1 if matches[0].is_library => {
                eprintln!(
                    "error: example target `{requested}` is a library and cannot be executed"
                );
                Err(101)
            }
            1 => Ok(matches.into_iter().next().unwrap()),
            0 => {
                eprintln!("error: no example target named `{requested}`");
                Err(101)
            }
            _ => {
                eprintln!("error: multiple packages define example `{requested}`; select a package with --package");
                Err(101)
            }
        };
    }

    all_bins.retain(|target| !target.is_example);
    if opt.bin_targets.len() > 1 {
        eprintln!("error: `mitts run` can run at most one executable at a time");
        return Err(101);
    }

    if let Some(req_bin) = opt.bin_targets.first() {
        let matches: Vec<SelectedRunTarget> = all_bins
            .into_iter()
            .filter(|b| &b.bin_name == req_bin)
            .collect();
        return match matches.len() {
            1 => Ok(matches.into_iter().next().unwrap()),
            0 => {
                eprintln!("error: no bin target named `{}`", req_bin);
                Err(101)
            }
            _ => {
                eprintln!(
                    "error: `mitts run` could not determine which binary to run; multiple packages define `{}`",
                    req_bin
                );
                Err(101)
            }
        };
    }

    // As in Cargo, it counts when one of the packages has it.
    let default_run = |member: &'_ Member| {
        let package = member.manifest.package.as_ref()?;
        Some((member.name.clone(), package.default_run.clone()?))
    };
    let default_runs: Vec<_> = candidate_pkgs.iter().filter_map(default_run).collect();
    if let [(package, target)] = default_runs.as_slice() {
        let is_it = |b: &SelectedRunTarget| b.bin_name == *target && b.pkg_name == *package;
        if let Some(found) = all_bins.into_iter().find(is_it) {
            return Ok(found);
        }
        eprintln!("error: default-run target `{target}` not found in package `{package}`");
        return Err(101);
    }

    match all_bins.len() {
        0 => {
            eprintln!("mitts error: a bin target must be available for `mitts run`");
            Err(1)
        }
        1 => Ok(all_bins.into_iter().next().unwrap()),
        _ => {
            let names: Vec<&str> = all_bins.iter().map(|b| b.bin_name.as_str()).collect();
            eprintln!(
                "error: `mitts run` could not determine which binary to run. Use the `--bin` option or `default-run` manifest key to specify a binary.\navailable binaries: {}",
                names.join(", ")
            );
            Err(101)
        }
    }
}

pub fn handle_run(args: &RunArgs) -> i32 {
    if args.build_args.packages.len() + usize::from(args.build_args.package.is_some()) > 1 {
        eprintln!("error: mitts run accepts only one package");
        return 1;
    }
    let mut specs = args
        .build_args
        .package
        .iter()
        .chain(&args.build_args.packages);
    if let Some(spec) = specs.find(|spec| super::package_specs::is_pattern(spec)) {
        eprintln!("error: `mitts run` does not support glob pattern `{spec}` on package selection");
        return 101;
    }
    if let Err(error) = crate::adapter::rust::cargo_config_cli::set(&args.build_args.config) {
        eprintln!("error: {error:#}");
        return 101;
    }
    // Like `cargo run`: one program runs, so whole-workspace and test selections do not apply.
    let b = &args.build_args;
    for (set, flag) in [
        (b.workspace, "--workspace"),
        (b.tests, "--tests"),
        (!b.test.is_empty(), "--test"),
        (b.all_targets, "--all-targets"),
    ] {
        if set {
            eprintln!("error: mitts run does not accept {flag}");
            return 1;
        }
    }

    let mut opt = to_rust_options(&args.build_args);
    if let Err(code) = super::build_flags::apply_linker(&mut opt, args.build_args.linker) {
        return code;
    }
    if let Some(code) =
        crate::cli::profile_flag::apply_or_exit(&mut opt, args.build_args.profile.as_deref())
    {
        return code;
    }
    // Trailing arguments after -- are for the binary execution, not rustc
    opt.extra_args.clear();

    let manifest_path = match RustAdapter::resolve_manifest(&opt) {
        Ok(p) => p,
        Err(err) => {
            Ui::report_error(&err);
            return 1;
        }
    };

    let selected = match resolve_run_target(&opt, &manifest_path) {
        Ok(s) => s,
        Err(code) => return code,
    };

    opt.package = Some(selected.pkg_name.clone());
    if selected.is_example {
        opt.example_targets = vec![selected.bin_name.clone()];
        opt.bin_targets.clear();
    } else {
        opt.bin_targets = vec![selected.bin_name.clone()];
        opt.example_targets.clear();
    }

    let profile = &crate::adapter::rust::profile::profile_name(opt.release);
    let msg_fmt = args.build_args.message_format;
    let quiet =
        args.build_args.quiet || msg_fmt != crate::cli::message_format::MessageFormat::Human;
    let term_guard = (!quiet).then(TerminalGuard::acquire);
    if !quiet {
        Ui::header(&format!("run [{}]", profile));
    }
    // Quiet: no bar, so no terminal progress report either.
    let progress = if quiet {
        indicatif::ProgressBar::hidden()
    } else {
        Ui::create_build_progress(profile)
    };

    if msg_fmt.is_json() {
        opt.progress = Some(crate::cli::message_format::json_progress_for(msg_fmt));
    } else if msg_fmt.is_short() {
        opt.progress = Some(crate::cli::message_format::short_progress());
    } else {
        opt.progress = Some(super::build_progress::callback(
            Some(progress.clone()),
            "Compiling...",
            "mitts::compile",
        ));
    }

    let _cache_lease = crate::core::gc::CacheLease::acquire(opt.cache_dir.as_deref());
    let build_res = RustAdapter::build(&opt);
    progress.finish_and_clear();
    drop(term_guard);

    match build_res {
        Ok((plan, result)) => {
            if msg_fmt.is_json() {
                crate::cli::message_format::emit_build_finished(result.success);
            }
            // The build has shown what failed.
            if !result.success {
                return result.exit_code;
            }

            let mut bin_path = None;
            let mut bin_env = HashMap::new();
            for action in &plan.actions {
                if action.kind == ActionKind::CompileBin {
                    for out in &action.outputs {
                        let matches_selected = out
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.trim_end_matches(".exe") == selected.bin_name);
                        if matches_selected || bin_path.is_none() {
                            bin_path = Some(out.clone());
                            bin_env = action.env.clone();
                            if matches_selected {
                                break;
                            }
                        }
                    }
                }
            }

            let Some(binary) = bin_path else {
                eprintln!("mitts error: no executable binary found in build plan");
                return 1;
            };

            let trailing = if !args.trailing_args.is_empty() {
                &args.trailing_args
            } else {
                &args.build_args.extra_args
            };
            let abs_pkg_dir = if selected.pkg_dir.is_absolute() {
                selected.pkg_dir.clone()
            } else {
                std::env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join(&selected.pkg_dir)
            };
            let config_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let mut cmd = match crate::adapter::rust::cargo_config_runner::command(
                &binary,
                &config_dir,
                opt.target_triple.as_deref(),
            ) {
                Ok(cmd) => cmd,
                Err(error) => {
                    eprintln!("error: {error:#}");
                    return 101;
                }
            };
            cmd.args(trailing);
            crate::adapter::rust::unit_env::apply_runtime_execution_env(
                &mut cmd,
                &abs_pkg_dir,
                &bin_env,
                &plan,
                opt.release,
            );
            let status = cmd.status();

            match status {
                Ok(st) => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::process::ExitStatusExt;
                        if let Some(code) = st.code() {
                            code
                        } else if let Some(sig) = st.signal() {
                            eprintln!("mitts: process terminated by signal {}", sig);
                            128 + sig
                        } else {
                            1
                        }
                    }
                    #[cfg(not(unix))]
                    {
                        let abnormal =
                            crate::adapter::rust::runtime_library_path::abnormal_exit(st.code());
                        if let Some(exit) = abnormal {
                            eprintln!("mitts: {} failed: {exit}", binary.display());
                        }
                        st.code().unwrap_or(1)
                    }
                }
                Err(err) => {
                    eprintln!("mitts error executing {}: {}", binary.display(), err);
                    1
                }
            }
        }
        Err(err) => {
            Ui::report_error(&err);
            1
        }
    }
}
