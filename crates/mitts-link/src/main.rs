/*
 * Mitts Link — Native linker for Mitts Build
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod archive;
mod bytes;
mod coff;
mod elf;
mod gc;
mod got;
mod groups;
mod image;
mod imports;
mod incremental;
mod input;
mod input_file;
mod link;
mod macho;
mod object;
mod options;
mod pe;
mod pie;
mod response;
mod shared;
mod startup;
mod symbol_name;
mod tls;
mod unwind;
mod workers;

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use bytes::Result;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mitts-link: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|flag| flag == "--macho-arm64") {
        let _ = args.next();
        return macho::run(args);
    }
    if args.peek().is_some_and(|flag| flag == "--coff-x64") {
        let _ = args.next();
        return pe::run(args);
    }
    if cfg!(windows)
        && !args
            .peek()
            .is_some_and(|flag| flag == "--version" || flag == "-V")
    {
        return pe::run(args);
    }
    match options::Options::parse(args)? {
        options::Command::Help => println!("{}", options::HELP),
        options::Command::Version => println!("mitts-link {}", env!("CARGO_PKG_VERSION")),
        options::Command::Link(options) => return link_output(&options),
    }
    Ok(())
}

fn link_output(options: &options::Options) -> Result<()> {
    let path = options.incremental_state.as_deref();
    let write_image = |image: &[u8]| {
        publish(&options.output, &[image], 0o755, true)
            .map_err(|error| format!("{}: {error}", options.output.display()))
    };
    if options.inputs.machine != elf::Machine::X86_64 {
        let image = link::link_target_elf(options)?;
        return write_image(&image);
    }
    if let Some(path) = path {
        incremental::validate_path(options, path)?;
    }
    let cache = path.and_then(|path| {
        incremental::Cache::open(path, &options.output, options.incremental_history)
    });
    let frames = cache
        .as_ref()
        .map_or([None, None], incremental::Cache::frames);
    let state_len = frames
        .iter()
        .flatten()
        .map(incremental::Frame::len)
        .max()
        .unwrap_or(0);
    incremental::prefetch_identity(state_len, || {
        if let Some(image) = incremental::try_reuse(options, frames) {
            write_image(&image)?;
            if std::env::var_os("MITTS_LINK_TRACE").is_some_and(|value| value == "1") {
                let _ = writeln!(
                    std::io::stdout().lock(),
                    "mitts-link: reused incremental layout"
                );
            }
            return Ok(());
        }

        let frozen = cache.is_some() && incremental::freeze(options);
        let mut layout = None;
        let image = link::link(
            &options.inputs,
            options.entry.as_bytes(),
            options.gc_sections,
            options.interpreter.as_deref(),
            options.shared.as_deref(),
            options.reserve_section_space,
            frozen.then_some(&mut layout),
        )?;
        write_image(&image)?;
        if let Some(cache) = cache {
            if let Some(header) =
                layout.and_then(|layout| incremental::record(options, layout, &image))
            {
                cache.save(&header, &image);
            }
        }
        Ok(())
    })
}

fn publish(path: &Path, parts: &[&[u8]], _mode: u32, replace: bool) -> std::io::Result<()> {
    publish_with(path, parts, _mode, replace, |_| Ok(()))
}

fn publish_with(
    path: &Path,
    parts: &[&[u8]],
    _mode: u32,
    replace: bool,
    finish: impl FnOnce(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(_mode);
    }
    for n in 0..100u32 {
        let tmp = path.with_file_name(format!(".mitts-link-{}-{n}.tmp", std::process::id()));
        let mut f = match options.open(&tmp) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let written = parts.iter().try_for_each(|part| f.write_all(part));
        drop(f);
        let result = written
            .and_then(|()| finish(&tmp))
            .and_then(|()| commit_staged(&tmp, path, replace));
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        return result;
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not stage output",
    ))
}

fn commit_staged(temporary: &Path, path: &Path, replace: bool) -> std::io::Result<()> {
    if replace {
        fs::rename(temporary, path)
    } else {
        fs::hard_link(temporary, path)?;
        let _ = fs::remove_file(temporary);
        Ok(())
    }
}
