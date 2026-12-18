/*
 * Mitts Link — GNU linker command-line options
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

mod libraries;
mod script;
mod version_script;

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use self::libraries::LibraryPaths;
pub use self::version_script::ExportScript;
use crate::bytes::Result;
use crate::elf::Machine;
use crate::input::InputPlan;

pub const HELP: &str =
    "Usage: mitts-link [-o OUTPUT] [-e ENTRY] [--gc-sections] [--strip-all] [--reserve-section-space] [--incremental-state DIR [--incremental-history]] \
[-pie --dynamic-linker PATH | -shared [--soname NAME] [--version-script FILE]] [-rpath PATH] \
[-L DIR] [-l NAME] [OBJECT | ARCHIVE]...\n\
Links x86-64 ELF objects and GNU archives into a Linux executable or shared library.\n\
Use -m elf64lriscv or -m aarch64linux for their Linux ELF targets.\n\
Use mitts-link --macho-arm64 --help for the macOS linker.";

pub enum Command {
    Help,
    Version,
    Link(Options),
}

pub struct Options {
    pub output: PathBuf,
    pub entry: String,
    pub gc_sections: bool,
    pub interpreter: Option<Vec<u8>>,
    pub shared: Option<Box<SharedOptions>>,
    pub inputs: InputPlan,
    pub incremental_state: Option<PathBuf>,
    pub incremental_history: bool,
    pub reserve_section_space: bool,
    pub fix_a53_843419: bool,
}

pub struct SharedOptions {
    pub soname: Option<Vec<u8>>,
    pub exports: ExportScript,
    pub require_defined: bool,
    pub require_version_definitions: bool,
}

#[derive(Clone, Copy, Default)]
pub struct LibraryMode {
    pub as_needed: bool,
    pub static_only: bool,
}

enum InputName {
    Path(PathBuf),
    Library(OsString),
}

impl Options {
    pub fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Command> {
        let mut output = PathBuf::from("a.out");
        let mut entry = None;
        let mut inputs = Vec::new();
        let mut library_paths = LibraryPaths::default();
        let mut mode = LibraryMode::default();
        let mut saved_modes = Vec::new();
        let mut flags = true;
        let mut machine = Machine::default();
        let mut no_relax = false;
        let mut fix_a53_843419 = false;
        let mut gc_sections = false;
        let mut pie = false;
        let mut shared = false;
        let mut soname = None;
        let mut runtime_paths = Vec::new();
        let mut new_dtags = true;
        let mut export_script = None;
        let mut require_defined = false;
        let mut require_version_definitions = false;
        let mut relro = false;
        let mut interpreter = None;
        let mut hash_style = OsString::from("sysv");
        let mut build_id = OsString::from("none");
        let mut incremental_state = None;
        let mut incremental_history = false;
        let mut reserve_section_space = false;
        let mut export_dynamic = false;
        while let Some(arg) = args.next() {
            if !flags {
                inputs.push((InputName::Path(arg.into()), mode));
                continue;
            }
            match arg.to_str() {
                Some("-h" | "--help") => return Ok(Command::Help),
                Some("-V" | "--version") => return Ok(Command::Version),
                Some("-o") => output = value(&mut args, "-o")?.into(),
                Some("-e" | "--entry") => {
                    entry = Some(
                        value(&mut args, "--entry")?
                            .into_string()
                            .map_err(|_| "entry must be UTF-8")?,
                    );
                }
                Some("-L" | "--library-path") => {
                    library_paths.add(value(&mut args, "-L")?)?;
                }
                Some("-l" | "--library") => {
                    inputs.push((InputName::Library(value(&mut args, "-l")?), mode));
                }
                Some("-Bstatic" | "-static" | "-dn" | "-non_shared") => mode.static_only = true,
                Some("-Bdynamic" | "-dy" | "-call_shared") => mode.static_only = false,
                Some("--as-needed") => mode.as_needed = true,
                Some("--no-as-needed") => mode.as_needed = false,
                Some("--no-add-needed" | "--no-copy-dt-needed-entries") => {}
                Some("--push-state") => saved_modes.push(mode),
                Some("--pop-state") => {
                    mode = saved_modes
                        .pop()
                        .ok_or("--pop-state without --push-state")?;
                }
                Some("--gc-sections" | "--no-gc-sections") => gc_sections = arg == "--gc-sections",
                Some("-pie" | "--pie" | "-no-pie" | "--no-pie") => {
                    pie = arg == "-pie" || arg == "--pie";
                }
                Some("-shared" | "--shared") => shared = true,
                Some("--enable-new-dtags") => new_dtags = true,
                Some("--disable-new-dtags") => new_dtags = false,
                Some("-rpath" | "--rpath") => {
                    runtime_paths.push(value(&mut args, "-rpath")?.into_encoded_bytes());
                }
                Some("-soname" | "--soname") => {
                    soname = Some(value(&mut args, "--soname")?.into_encoded_bytes());
                }
                Some("--version-script") => {
                    export_script = Some(PathBuf::from(value(&mut args, "--version-script")?));
                }
                // `g++ -rdynamic` passes `-export-dynamic`; GNU ld also takes `-E`.
                Some("-E" | "-export-dynamic" | "--export-dynamic") => export_dynamic = true,
                Some("--no-export-dynamic" | "-no-export-dynamic") => export_dynamic = false,
                Some("--no-undefined") => require_defined = true,
                Some("--no-undefined-version") => require_version_definitions = true,
                Some("-dynamic-linker" | "--dynamic-linker") => {
                    interpreter = Some(value(&mut args, "--dynamic-linker")?.into_encoded_bytes());
                }
                Some("-m") => machine = Machine::from_emulation(&value(&mut args, "-m")?)?,
                Some("--no-relax") => no_relax = true,
                Some("--fix-cortex-a53-843419") => fix_a53_843419 = true,
                Some("--no-fix-cortex-a53-843419") => fix_a53_843419 = false,
                Some("-z") => match value(&mut args, "-z")?.to_str() {
                    Some("relro") => relro = true,
                    Some("defs") => require_defined = true,
                    Some("undefs") => require_defined = false,
                    Some("now" | "noexecstack") => {}
                    _ => return Err("unsupported -z option".into()),
                },
                // The output already omits static symbols and debug sections.
                Some("--strip-all" | "-s" | "--strip-debug" | "-S" | "-X") => {}
                Some("--eh-frame-hdr" | "-O0" | "-O1" | "-O2" | "-EL") => {}
                Some("--hash-style") => hash_style = value(&mut args, "--hash-style")?,
                Some("--build-id") => build_id = "default".into(),
                Some("--incremental-state") => {
                    incremental_state =
                        Some(PathBuf::from(value(&mut args, "--incremental-state")?));
                }
                Some("--incremental-history") => incremental_history = true,
                Some("--reserve-section-space") => reserve_section_space = true,
                Some("--") => flags = false,
                _ if arg.as_encoded_bytes().starts_with(b"-") => {
                    if let Some(path) = suffix(&arg, "--dynamic-linker=") {
                        interpreter = Some(path.into_encoded_bytes());
                    } else if let Some(style) = suffix(&arg, "--hash-style=") {
                        hash_style = style;
                    } else if let Some(style) = suffix(&arg, "--build-id=") {
                        build_id = style;
                    } else if let Some(path) =
                        suffix(&arg, "--rpath=").or_else(|| suffix(&arg, "-rpath="))
                    {
                        runtime_paths.push(path.into_encoded_bytes());
                    } else if let Some(name) = suffix(&arg, "--soname=") {
                        soname = Some(name.into_encoded_bytes());
                    } else if let Some(path) = suffix(&arg, "--version-script=") {
                        export_script = Some(PathBuf::from(path));
                    } else if let Some(path) = suffix(&arg, "--incremental-state=") {
                        incremental_state = Some(PathBuf::from(path));
                    } else if let Some(emulation) = suffix(&arg, "-m") {
                        machine = Machine::from_emulation(&emulation)?;
                    } else if let Some(path) =
                        suffix(&arg, "--library-path=").or_else(|| suffix(&arg, "-L"))
                    {
                        library_paths.add(path)?;
                    } else if let Some(name) =
                        suffix(&arg, "--library=").or_else(|| suffix(&arg, "-l"))
                    {
                        inputs.push((InputName::Library(name), mode));
                    } else {
                        return Err(format!("unsupported option {}", arg.to_string_lossy()));
                    }
                }
                _ => inputs.push((InputName::Path(arg.into()), mode)),
            }
        }
        if inputs.is_empty() {
            return Err("no input objects (see --help)".into());
        }
        if no_relax && machine != Machine::RiscV64 {
            return Err("--no-relax requires RISC-V ELF emulation".into());
        }
        if fix_a53_843419 && machine != Machine::AArch64 {
            return Err("--fix-cortex-a53-843419 requires AArch64 ELF emulation".into());
        }
        if machine != Machine::X86_64 && (incremental_state.is_some() || reserve_section_space) {
            return Err(format!(
                "{} ELF currently does not support incremental state",
                machine.name()
            ));
        }
        if incremental_history && incremental_state.is_none() {
            return Err("--incremental-history requires --incremental-state".into());
        }
        if entry.as_ref().is_some_and(String::is_empty) {
            return Err("entry symbol is empty".into());
        }
        if hash_style != "sysv" {
            return Err("only --hash-style=sysv is supported".into());
        }
        if build_id != "none" {
            return Err("only --build-id=none is supported".into());
        }
        if relro && !pie && !shared {
            return Err("-z relro requires -pie or -shared".into());
        }
        if shared && (pie || interpreter.is_some() || entry.is_some()) {
            return Err("-shared cannot be combined with -pie, --dynamic-linker or -e".into());
        }
        if !shared && (soname.is_some() || export_script.is_some() || require_version_definitions) {
            return Err("--soname and version script options require -shared".into());
        }
        match (pie, interpreter.as_deref()) {
            (true, Some(path)) if path.starts_with(b"/") => {}
            (true, _) => return Err("-pie requires an absolute --dynamic-linker path".into()),
            (false, Some(_)) => return Err("--dynamic-linker requires -pie".into()),
            (false, None) => {}
        }
        if soname
            .as_ref()
            .is_some_and(|name| name.is_empty() || name.contains(&0))
        {
            return Err("invalid shared-library SONAME".into());
        }
        let shared = if shared {
            Some(Box::new(SharedOptions {
                soname,
                exports: export_script
                    .as_deref()
                    .map(ExportScript::load)
                    .transpose()?
                    .unwrap_or_default(),
                require_defined,
                require_version_definitions,
            }))
        } else {
            None
        };
        library_paths.machine = machine;
        let mut plan = InputPlan {
            machine,
            runtime_path: (!runtime_paths.is_empty())
                .then(|| (new_dtags, runtime_paths.join(&b':'))),
            // A static executable has no dynamic symbol table to export into; GNU ld
            // ignores the option there too.
            export_dynamic: export_dynamic && shared.is_none() && interpreter.is_some(),
            ..InputPlan::default()
        };
        for (name, mut mode) in inputs {
            mode.static_only |= machine != Machine::X86_64 && !pie && shared.is_none();
            let path = match name {
                InputName::Path(path) => path,
                InputName::Library(name) => library_paths.find(&name, mode.static_only)?,
            };
            library_paths.expand(
                path,
                mode,
                &mut plan.files,
                &mut plan.entries,
                &mut Vec::new(),
            )?;
        }
        Ok(Command::Link(Self {
            output,
            entry: entry.unwrap_or_else(|| "_start".into()),
            gc_sections,
            interpreter,
            shared,
            inputs: plan,
            incremental_state,
            incremental_history,
            reserve_section_space,
            fix_a53_843419,
        }))
    }
}

fn value(args: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<OsString> {
    args.next()
        .ok_or_else(|| format!("{flag} requires a value"))
}

#[cfg(unix)]
fn suffix(arg: &OsStr, prefix: &str) -> Option<OsString> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    Some(OsString::from_vec(
        arg.as_bytes().strip_prefix(prefix.as_bytes())?.to_vec(),
    ))
}

#[cfg(not(unix))]
fn suffix(arg: &OsStr, prefix: &str) -> Option<OsString> {
    Some(arg.to_str()?.strip_prefix(prefix)?.into())
}
