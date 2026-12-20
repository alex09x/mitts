// Mitts Build — validate local C/C++ objects after header edits.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::classify;
use super::hasher::Stamp;
use super::ninja::Edge;
use super::state::{outputs_intact, EdgeRecord};
use super::{cache, depfile, freshness, ninja};
use crate::core::hash::Sha256;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::SystemTime;

pub(super) mod clock;
mod options;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Proof {
    #[serde(default)]
    pub(super) local_clock: Option<clock::LocalClock>,
    pub(super) text: String,
    pub(super) object: String,
    #[serde(default)]
    pub(super) diagnostics: bool,
}

pub struct Probe {
    pub(super) clock_only: bool,
    pub(super) observations: Option<super::trace::Observations>,
    pub(super) portable: Option<super::portable::Candidate>,
    pub(super) text: String,
    pub(super) paths: Vec<String>,
    pub(super) started: i128,
}

// Accept only ordinary object builds. In particular, debug information,
// plugins, PCH, assembler inputs and extra outputs can depend on more than
// the preprocessed stream. Never run a reconstructed shell command.
pub(super) fn arguments(edge: &Edge) -> Option<Vec<String>> {
    let [output] = edge.outputs.as_slice() else {
        return None;
    };
    let source = edge.inputs.first()?;
    if !matches!(
        Path::new(source).extension()?.to_str()?,
        "c" | "cc" | "cpp" | "cxx" | "C"
    ) || !output.ends_with(".o")
        || !edge.rspfile.is_empty()
    {
        return None;
    }
    let words = classify::split(&edge.command)?;
    let mut args = words.into_iter();
    let mut result = vec![args.next()?];
    let (mut compile, mut input, mut out, mut dep) = (false, false, false, false);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-c" if !compile => compile = true,
            "-o" if !out && args.next()? == *output => out = true,
            "-MF" if !dep && args.next()? == edge.depfile => dep = true,
            "-MT" | "-MQ" => {
                args.next()?;
            }
            "-isystem" | "-I" | "-D" | "-U" | "-iquote" => {
                result.push(arg);
                result.push(args.next()?);
            }
            "-MD" | "-MP" => {}
            "-fPIC"
            | "-fpic"
            | "-fpie"
            | "-fPIE"
            | "-pthread"
            | "-fvisibility-inlines-hidden"
            | "-fno-exceptions"
            | "-fexceptions"
            | "-fno-rtti"
            | "-pedantic"
            | "-pedantic-errors"
            | "-fstrict-aliasing"
            | "-fno-strict-aliasing"
            | "-fsigned-char"
            | "-faligned-new"
            | "-msse4.2"
            | "-O"
            | "-O0"
            | "-O1"
            | "-O2"
            | "-O3"
            | "-Os"
            | "-Ofast"
            | "-Og"
            | "-g0"
            // Line tables and DWARF come from the line markers in the text and
            // the build directory, both of which the key covers. -g3 also
            // records macros, which -E drops, and -gsplit-dwarf writes a .dwo.
            | "-g"
            | "-g1"
            | "-g2"
            | "-ggdb"
            | "-ggdb1"
            | "-ggdb2"
            | "-gdwarf"
            | "-gdwarf-4"
            | "-gdwarf-5"
            | "-w"
            | "-Wall"
            | "-Wextra"
            | "-Weffc++"
            | "-Werror" => result.push(arg),
            _ if options::codegen(&arg)
                || warning_flag(&arg)
                || arg.starts_with("-ffile-prefix-map=") =>
            {
                result.push(arg)
            }
            _ if &arg == source && !input => {
                input = true;
                result.push(arg);
            }
            _ if [
                "-I",
                "-D",
                "-U",
                "-std=",
                "-fvisibility=",
                "-march=",
                "-mtune=",
            ]
            .iter()
            .any(|prefix| arg.starts_with(prefix)) =>
            {
                result.push(arg)
            }
            _ => return None,
        }
    }
    (compile && input && out && dep).then_some(result)
}

// An assembler `.incbin` reads a file the depfile never names. The directive
// takes its operand after whitespace; a bare ".incbin" string (an assembler's
// own table of directives) is ordinary data.
fn includes_binary(text: &[u8]) -> bool {
    memchr::memmem::find_iter(text, b".incbin").any(|at| {
        text.get(at + 7)
            .is_some_and(|&next| matches!(next, b' ' | b'\t'))
    })
}

// Keep warnings in both invocations and in the ordered key. Never pass
// driver forwarding options (-Wp,..., -Wa,... or -Wl,...) through this rule.
fn warning_flag(arg: &str) -> bool {
    let Some(name) = arg.strip_prefix("-W") else {
        return false;
    };
    let value = name
        .strip_prefix("error=")
        .or_else(|| name.strip_prefix("no-error="))
        .unwrap_or(name);
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-'))
}

pub(super) fn probe(
    edge: &Edge,
    shared: &super::job::Shared<'_>,
    previous: Option<&EdgeRecord>,
) -> Option<Probe> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let roots = shared.roots.as_ref();
    let dir = shared.build_dir;
    let mut args = if let Some(roots) = roots {
        roots.arguments(edge)?
    } else {
        arguments(edge)?
    };
    let program = Path::new(&args[0]).canonicalize().ok()?;
    let name = program.file_name()?.to_str()?;
    let name = name
        .rsplit_once('-')
        .filter(|(_, v)| v.parse::<u32>().is_ok())
        .map_or(name, |(base, _)| base);
    if program.parent()? != Path::new("/usr/bin")
        || !matches!(name.rsplit('-').next(), Some("gcc" | "g++"))
    {
        return None;
    }
    let started = freshness::nanos(SystemTime::now());
    let flags = roots.map(|roots| roots.flags()).unwrap_or_default();
    args.extend(flags);
    // Keep line markers, including their filenames. Put dependencies in a
    // separate pipe so a failed check never touches the actual .o or .d.
    let mut cmd = Command::new(&args[0]);
    // The actual compile and the action key keep -w. Only the probe needs
    // warnings enabled to detect __TIME__ and reject nonrepeatable inputs.
    cmd.args(options::probe_args(&args[1..]))
        .args([
            "-E",
            "-fpch-preprocess",
            "-Werror=date-time",
            "-MD",
            "-MT",
            "mitts_probe",
            "-MF",
            "/dev/stderr",
            "-o",
            "-",
        ])
        .current_dir(dir)
        .stdin(Stdio::null());
    // In adaptive mode let GCC resolve the full current search without tracing
    // every syscall. This is only a scheduling hint, never evidence for a hit.
    // On a cold build or a repeat with stable inputs, collect the search proof
    // so subsequent checkouts can bypass preprocessing entirely.
    let defer = roots.is_some()
        && std::env::var_os("MITTS_CMAKE_TRACE").is_some_and(|v| v == "adaptive")
        && previous.is_some_and(|old| {
            old.preprocessed.is_some()
                && !cache::still_matches(old.discovered.iter(), dir, shared.hasher)
        });
    let (output, observations, clock_only) = clock::inspect(cmd, roots.is_some(), defer)?;
    if !output.status.success()
        || output.stdout.is_empty()
        || memchr::memmem::find(&output.stdout, b"pch_preprocess").is_some()
        || includes_binary(&output.stdout)
    {
        return None;
    }
    // Identical -E bytes can hide a change to a macro's spelling and
    // hence the column observed by std::source_location. Just as for clock
    // macros, never publish or restore by text in this case.
    let clock_only = clock_only
        || memchr::memmem::find(&output.stdout, b"__builtin_source_location").is_some()
        || memchr::memmem::find(&output.stdout, b"__builtin_COLUMN").is_some();
    let deps = std::str::from_utf8(&output.stderr).ok()?;
    if !deps.starts_with("mitts_probe:") || deps.trim_end().replace("\\\n", "").contains('\n') {
        return None;
    }
    let mut paths: Vec<_> = depfile::prerequisites(deps)
        .ok()?
        .iter()
        .map(|p| ninja::canonicalize(p))
        .collect();
    paths.sort();
    paths.dedup();
    if paths.is_empty() {
        return None;
    }
    let portable = roots
        .filter(|_| !clock_only)
        .and_then(|r| r.candidate(edge, &output.stdout, deps));
    Some(Probe {
        clock_only,
        observations,
        text: portable
            .as_ref()
            .map(|p| p.digest.clone())
            .unwrap_or_else(|| Sha256::digest(&output.stdout)),
        portable,
        paths,
        started,
    })
}

impl Probe {
    pub(super) fn stable(&self, dir: &Path, inputs: &[(String, String)]) -> bool {
        self.paths.len() == inputs.len()
            && self.paths.iter().zip(inputs).all(|(path, (name, _))| {
                path == name
                    && Stamp::of(&dir.join(path))
                        .is_some_and(|s| s.mtime_ns < self.started && s.ctime_ns < self.started)
            })
    }

    pub fn remember(&self, dir: &Path, edge: &Edge, inputs: &[(String, String)]) -> Option<Proof> {
        if !self.stable(dir, inputs) {
            return None;
        }
        Some(Proof {
            local_clock: None,
            diagnostics: false,
            text: self.text.clone(),
            object: Sha256::digest_file(&dir.join(&edge.outputs[0])).ok()?,
        })
    }

    pub fn reuse(
        &self,
        previous: &EdgeRecord,
        edge: &Edge,
        base: &str,
        shared: &super::job::Shared<'_>,
    ) -> Option<(EdgeRecord, String)> {
        let dir = shared.build_dir;
        let proof = previous.preprocessed.as_ref()?;
        if self.clock_only
            || proof.local_clock.is_some()
            || self.text != proof.text
            || !outputs_intact(dir, &previous.outputs, &edge.outputs)
            || previous.key.as_deref()? != cache::key_from_refs(base, previous.discovered.iter())
            || Sha256::digest_file(&dir.join(&edge.outputs[0])).ok()? != proof.object
        {
            return None;
        }
        let log = super::diagnostics::replay(shared, edge, self, previous)?;
        let (key, discovered) = cache::result_key(base, &self.paths, dir, shared.hasher)?;
        if !self.stable(dir, &previous.discovered) {
            return None;
        }
        let record = EdgeRecord {
            key: Some(key),
            discovered: discovered.into(),
            ..previous.clone()
        };
        Some((record, log))
    }
}

#[cfg(test)]
mod tests;
