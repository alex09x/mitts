/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use clap::Parser;
use mitts::cli::{
    handle_bench, handle_build, handle_check, handle_clean, handle_clippy, handle_coverage,
    handle_explain, handle_fetch, handle_fmt, handle_gc, handle_metadata, handle_package,
    handle_publish, handle_run, handle_rustc, handle_test, Cli, Commands,
};
use std::process::ExitCode;

fn main() -> ExitCode {
    // Started by rustc as the linker of a unit whose link time is measured.
    if let Some(code) = mitts::adapter::rust::link_timing::run_as_linker_if_requested() {
        return ExitCode::from(u8::try_from(code).unwrap_or(1));
    }
    // Started as `cargo` through `mitts shim`: version queries go to the real Cargo.
    let argv: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if let Some(code) = mitts::cli::cargo_shim::run_if_for_real_cargo(&argv) {
        return ExitCode::from(u8::try_from(code).unwrap_or(101));
    }
    // `mitts +nightly build`, like `cargo +nightly build`.
    let args = match mitts::adapter::rust::toolchain_select::split_toolchain_arg(argv) {
        Ok((toolchain, args)) => {
            if let Some(toolchain) = toolchain {
                if let Err(error) = mitts::adapter::rust::toolchain_select::select(&toolchain) {
                    eprintln!("error: {error}");
                    return ExitCode::from(101);
                }
            }
            args
        }
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(101);
        }
    };
    // `-C DIR` before the command: work as if started in DIR (config, manifest discovery).
    let args = match mitts::cli::argv_config::change_directory(args) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("error: {error:#}");
            return ExitCode::from(101);
        }
    };
    // `--config`, `[alias]`, `net.offline`, `term.quiet` / `term.verbose`, as Cargo does.
    let args = match mitts::cli::argv_config::apply(args) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("error: {error:#}");
            return ExitCode::from(101);
        }
    };
    let args = mitts::cli::cache_dir_arg::apply(args);
    // `mitts --list`, like `cargo --list`: built-in commands, aliases, cargo-NAME tools; it
    // may follow other global flags (`mitts -v --list`), but not a subcommand.
    if mitts::cli::external::wants_list(&args) {
        return ExitCode::from(mitts::cli::external::list() as u8);
    }
    let cli = Cli::parse_from(args);
    mitts::cli::color::apply(mitts::cli::color::ColorWhen::resolve(cli.color));
    mitts::cli::child_args::set_global(cli.color, &cli.unstable);
    mitts::core::verbosity::set(cli.command.verbose());
    // `--timings`, `--slow-units`, ...: options of the commands that compile.
    let flags = cli.command.build_flags().cloned().unwrap_or_default();
    if flags.mitts_fix_progress {
        mitts::cli::ui::download::relay_to_parent();
    }
    mitts::adapter::rust::rust_version::set_ignored(cli.command.ignore_rust_version());
    if std::env::var("MITTS_LINK_TIMING").as_deref() != Ok("0") {
        mitts::adapter::rust::link_timing::enable();
    }
    if let Err(error) = mitts::core::slow_units::configure(
        flags.slow_units.as_deref(),
        std::env::var("MITTS_SLOW_UNITS").ok().as_deref(),
    ) {
        eprintln!("error: {error:#}");
        return ExitCode::from(101);
    }
    if let Some(jobs) = cli.command.jobs() {
        mitts::core::jobs::set_flag_limit(jobs);
    }
    // Cargo's -Z flags select unstable Cargo features. Mitts supports `build-std` and
    // `build-std-features`, and takes the gates of the profile settings it supports
    // (`build_std::parse`); rustc's own -Z flags belong in RUSTFLAGS.
    match mitts::adapter::rust::build_std::parse(&cli.unstable) {
        Ok(Some(request)) => {
            if let Err(error) = mitts::adapter::rust::build_std::require_nightly() {
                eprintln!("error: {error:#}");
                return ExitCode::from(101);
            }
            mitts::adapter::rust::build_std::set(Some(request))
        }
        // `[unstable] build-std` in the Cargo configuration, as Cargo reads it.
        Ok(None) => match mitts::adapter::rust::build_std::from_config() {
            Ok(request) => mitts::adapter::rust::build_std::set(request),
            Err(error) => {
                eprintln!("error: {error:#}");
                return ExitCode::from(101);
            }
        },
        Err(flag) => {
            eprintln!(
                "error: unstable Cargo flag `-Z {flag}` is not supported by Mitts \
                 (supported: build-std, build-std-features, codegen-backend, \
                 panic-immediate-abort, profile-rustflags, trim-paths, unstable-options; \
                 pass rustc -Z flags through RUSTFLAGS)"
            );
            return ExitCode::from(101);
        }
    }
    if let Some(value) = &flags.timings {
        match mitts::core::unit_timings::parse_formats(value) {
            Ok(formats) => mitts::core::unit_timings::enable(formats),
            Err(error) => {
                eprintln!("error: {error:#}");
                return ExitCode::from(101);
            }
        }
    }
    let cache = cli.command.cache_use();
    if let Some(dir) = &cache {
        mitts::core::cache_retire::before_build(dir.as_deref());
    }
    let code = match cli.command {
        Commands::Build(ref args) => handle_build(args),
        Commands::Rustc(ref args) => handle_rustc(args),
        Commands::Check(ref args) => handle_check(args),
        Commands::Clippy(ref args) => handle_clippy(args),
        Commands::Fmt(ref args) => handle_fmt(args),
        Commands::Test(ref args) => handle_test(args),
        Commands::Bench(ref args) => handle_bench(args),
        Commands::Coverage(ref args) => handle_coverage(args),
        Commands::LlvmCov(ref args) => handle_coverage(args),
        Commands::Run(ref args) => handle_run(args),
        Commands::Explain(ref args) => handle_explain(args),
        Commands::Metadata(ref args) => handle_metadata(args),
        Commands::Fetch(ref args) => handle_fetch(args),
        Commands::Package(ref args) => handle_package(args),
        Commands::Publish(ref args) => handle_publish(args),
        Commands::Gc(ref args) => handle_gc(args),
        Commands::Clean(ref args) => handle_clean(args),
        Commands::Cmake(ref args) => mitts::cli::cmake::handle_cmake(args),
        Commands::New(ref args) => mitts::cli::project_new::handle_new(args),
        Commands::Init(ref args) => mitts::cli::project_new::handle_init(args),
        Commands::LocateProject(ref args) => mitts::cli::project_info::handle_locate_project(args),
        Commands::Pkgid(ref args) => mitts::cli::project_info::handle_pkgid(args),
        Commands::Version(ref args) => mitts::cli::project_info::handle_version(args),
        Commands::Shim(ref args) => mitts::cli::cargo_shim::handle_shim(args),
        Commands::GenerateLockfile(ref args) => {
            mitts::cli::lock_cmds::handle_generate_lockfile(args)
        }
        Commands::Update(ref args) => mitts::cli::lock_cmds::handle_update(args),
        Commands::Tree(ref args) => mitts::cli::tree::handle_tree(args),
        Commands::Add(ref args) => mitts::cli::manifest_edit::handle_add(args),
        Commands::Remove(ref args) => mitts::cli::manifest_edit::handle_remove(args),
        Commands::Doc(ref args) => mitts::cli::doc::handle_doc(args),
        Commands::Rustdoc(ref args) => mitts::cli::doc::handle_rustdoc(args),
        Commands::Fix(ref args) => mitts::cli::fix::handle_fix(args),
        Commands::Vendor(ref args) => mitts::cli::vendor::handle_vendor(args),
        Commands::Search(ref args) => mitts::cli::registry_cmds::handle_search(args),
        Commands::Info(ref args) => mitts::cli::registry_cmds::handle_info(args),
        Commands::Login(ref args) => mitts::cli::registry_cmds::handle_login(args),
        Commands::Logout(ref args) => mitts::cli::registry_cmds::handle_logout(args),
        Commands::Owner(ref args) => mitts::cli::registry_cmds::handle_owner(args),
        Commands::Yank(ref args) => mitts::cli::registry_cmds::handle_yank(args),
        Commands::Install(ref args) => mitts::cli::install::handle_install(args),
        Commands::Uninstall(ref args) => mitts::cli::install::handle_uninstall(args),
        Commands::Report(ref args) => mitts::cli::future_incompat::handle_report(args),
        Commands::External(ref args) => mitts::cli::external::run(args),
    };
    if cli.command.cache_use().is_some() {
        mitts::cli::future_incompat::report_after_build(flags.future_incompat_report);
    }

    mitts::adapter::rust::cargo_config_cli::cleanup();
    match mitts::core::unit_timings::finish_recorded() {
        Ok(files) => {
            for file in files {
                eprintln!("      Timing report saved to {}", file.display());
            }
        }
        Err(error) => eprintln!("warning: timing report not written: {error:#}"),
    }

    // After the command has released the cache: keep the cache under its size limit.
    if let Some(cache_dir) = cache {
        mitts::core::auto_gc::run_if_due(cache_dir.as_deref());
    }

    if code == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(code as u8)
    }
}
