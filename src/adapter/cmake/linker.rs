// Mitts Build — select Mitts Link for CMake's C and C++ driver invocations.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::classify::{self, Kind};
use super::graph::Plan;
use super::ninja::{Edge, Manifest};
use super::toolchain;
use crate::adapter::rust::native_linker::NativeLinker;
use crate::core::hash::Sha256;
use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

pub struct Selection {
    key: String,
    tool: OnceLock<Result<NativeLinker, String>>,
    pub commands: HashMap<usize, Edge>,
}

impl Selection {
    pub fn prepare(
        manifest: &Manifest,
        plan: &Plan,
        verbose: u8,
        hasher: &super::hasher::Hasher,
    ) -> anyhow::Result<Option<Self>> {
        let kind = |i: usize| classify::edge_kind(&manifest.edges[i]);
        if !plan.edges.iter().any(|&i| kind(i) == Kind::Link) {
            return Ok(None);
        }
        // The normal file memo only accelerates planning. A real link still
        // hashes the private snapshot from scratch before it can execute.
        let key = NativeLinker::planned_key(|path| {
            hasher
                .hash(&path.canonicalize()?)
                .ok_or_else(|| anyhow::anyhow!("cannot hash linker input {}", path.display()))
        })?;
        let mut commands = HashMap::new();
        for &i in &plan.edges {
            let edge = &manifest.edges[i];
            let changed = match kind(i) {
                Kind::Link if exports_dynamic(edge) => {
                    if verbose > 0 {
                        eprintln!(
                            "      {}: -rdynamic keeps the project's linker",
                            edge.outputs[0]
                        );
                    }
                    continue;
                }
                Kind::Link => route(edge, &key).map(Some),
                Kind::Compile if cfg!(target_arch = "x86_64") => position_independent(edge),
                _ => continue,
            };
            match changed {
                Ok(Some(command)) => {
                    commands.insert(i, command);
                }
                Ok(None) => {}
                Err(e) => anyhow::bail!("--linker=mitts: {}: {e}", edge.outputs[0]),
            }
        }
        if verbose > 0 {
            eprintln!("      linker: Mitts Link");
        }
        Ok(Some(Self {
            key,
            tool: OnceLock::new(),
            commands,
        }))
    }

    pub fn configure(&self, command: &mut std::process::Command) -> Result<(), String> {
        let staged = self.tool.get_or_init(|| {
            let tool = NativeLinker::prepare().map_err(|e| format!("{e:#}"))?;
            if tool.key() != self.key {
                return Err("Mitts Link changed since planning. Re-run the build.".into());
            }
            Ok(tool)
        });
        let tool = staged.as_ref().map_err(String::clone)?;
        command.env("MITTS_CMAKE_LD_DIR", tool.directory());
        Ok(())
    }
}

// A PIE can still address imported data (stderr, C++ typeinfo) directly.
// Use GOT references because Mitts Link does not emit ELF copy relocations.
fn position_independent(edge: &Edge) -> Result<Option<Edge>, &'static str> {
    let unsupported = "use a direct C/C++ compile or ccache with -fPIC";
    let args = classify::split(&edge.command).ok_or(unsupported)?;
    let driver = match args.as_slice() {
        [launcher, compiler, ..]
            if Path::new(launcher)
                .file_name()
                .is_some_and(|n| n == "ccache") =>
        {
            compiler
        }
        [compiler, ..] => compiler,
        _ => return Err(unsupported),
    };
    if args.iter().any(|s| {
        matches!(
            s.as_str(),
            "-fno-pic" | "-fno-PIC" | "-fno-PIE" | "-fno-pie"
        )
    }) {
        return Err("explicit non-PIC compilation is incompatible with Mitts Link");
    }
    if args
        .iter()
        .any(|s| s == "&&" || s == "--" || s.starts_with('@'))
        || !toolchain::is_compiler_driver(Path::new(driver))
    {
        return Err(unsupported);
    }
    let mode = args
        .iter()
        .rev()
        .find(|s| matches!(s.as_str(), "-fPIC" | "-fpic" | "-fPIE" | "-fpie"));
    if mode.is_some_and(|s| matches!(s.as_str(), "-fPIC" | "-fpic")) {
        return Ok(None);
    }
    let mut pic = edge.clone();
    pic.command.push_str(" -fPIC");
    Ok(Some(pic))
}

/// Mitts Link does not build an executable's dynamic symbol table, which
/// `-rdynamic` (`-export-dynamic`) asks for. Such links keep the system linker.
fn exports_dynamic(edge: &Edge) -> bool {
    classify::split(&edge.command).is_some_and(|words| {
        words.iter().any(|w| {
            w == "-rdynamic"
                || w.strip_prefix("-Wl,").is_some_and(|opts| {
                    opts.split(',')
                        .any(|o| matches!(o, "-E" | "-export-dynamic" | "--export-dynamic"))
                })
        })
    })
}

/// CMake supplies startup objects and language runtimes through the configured
/// compiler driver. Keep that driver, and change only its linker selection.
pub fn route(edge: &Edge, key: &str) -> Result<Edge, &'static str> {
    let unsupported = "expected one native C or C++ driver link without a launcher";
    if !edge.rule.starts_with("C_")
        && !edge.rule.starts_with("CXX_")
        && !(edge.rule.starts_with("LINK_") && classify::edge_kind(edge) == Kind::Link)
    {
        return Err(unsupported);
    }
    if edge.command.contains("-Wl,--dependency-file") {
        return Err(
            "link depfiles require a fresh configure with -DCMAKE_LINK_DEPENDS_USE_LINKER=FALSE",
        );
    }
    if !edge.rspfile.is_empty() {
        return Err("linker response files are unsupported");
    }
    let command = edge.command.trim();
    let command = command
        .strip_prefix(": && ")
        .unwrap_or(command)
        .trim_start();
    let words = classify::split(command).ok_or(unsupported)?;
    let driver = words.first().ok_or(unsupported)?;
    let path = Path::new(driver);
    if !path.is_absolute() || !toolchain::is_compiler_driver(path) {
        return Err(unsupported);
    }
    let rest = command.strip_prefix(driver).ok_or(unsupported)?;
    if !rest.starts_with(char::is_whitespace) || rest.contains('\n') {
        return Err(unsupported);
    }
    for arg in words.iter().skip(1).take_while(|w| *w != "&&") {
        if arg.starts_with("-fuse-ld")
            || arg.starts_with("--ld-path")
            || arg.starts_with("-B")
            || arg.starts_with("-specs")
            || arg.starts_with("--specs")
            || arg.starts_with("-flto")
            || arg.starts_with('@')
            || arg.starts_with("--target")
            || matches!(arg.as_str(), "-target" | "-m32" | "-mx32")
        {
            return Err("conflicting linker, LTO, cross-target or response-file option");
        }
    }
    let driver = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let clang = driver
        .file_name()
        .is_some_and(|s| s.to_string_lossy().contains("clang"));
    let flags = if clang {
        r#"--ld-path="$MITTS_CMAKE_LD_DIR/ld.bfd""#
    } else {
        r#"-B"$MITTS_CMAKE_LD_DIR/" -fuse-ld=bfd -fno-use-linker-plugin"#
    };
    // The private directory changes per process. Only the staged tool's
    // identity belongs in both the action key and Ninja freshness record.
    let digest = Sha256::digest(key.as_bytes());
    let mut routed = edge.clone();
    let program = &words[0];
    routed.command = format!(
        "{program} {flags} -Wl,--hash-style=sysv -Wl,--build-id=none{rest} # mitts-link:{digest}"
    );
    Ok(routed)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn wefti_link_stays_a_link_after_driver_flags_are_injected() {
        let mut edge = Edge {
            rule: "LINK_EXECUTABLE".into(),
            description: "Linking CXX executable example".into(),
            command: ": && /usr/bin/c++ a.o -o example && :".into(),
            ..Default::default()
        };
        edge.bindings.insert("COMMAND".into(), edge.command.clone());
        let routed = route(&edge, "sidecar").unwrap();
        assert_ne!(routed.command, edge.command);
        assert_eq!(classify::edge_kind(&routed), Kind::Link);
    }

    #[test]
    fn ccache_launcher_keeps_its_driver_and_does_not_bypass_the_launcher() {
        let mut edge = Edge {
            rule: "CXX_COMPILER__demo".into(),
            command: "ccache /usr/bin/c++ -MD -MF demo.d -c demo.cc -o demo.o".into(),
            ..Default::default()
        };
        let pic = position_independent(&edge).unwrap().unwrap();
        assert_eq!(pic.command, format!("{} -fPIC", edge.command));
        assert!(classify::classify(&pic, Path::new(".")).is_err());
        assert!(position_independent(&pic).unwrap().is_none());
        edge.command = "/usr/bin/ccache /usr/bin/gcc -c demo.c -o demo.o".into();
        assert!(position_independent(&edge).unwrap().is_some());
        edge.command = "ccache other-tool demo.cpp".into();
        assert!(position_independent(&edge).is_err());
    }

    #[test]
    fn imported_data_uses_pic_and_respects_explicit_opt_out() {
        let mut edge = Edge {
            command: "/usr/bin/cc -c a.c -o a.o".into(),
            ..Default::default()
        };
        let pic = position_independent(&edge).unwrap().unwrap();
        assert!(pic.command.ends_with(" -fPIC"));
        assert!(position_independent(&pic).unwrap().is_none());
        edge.command.push_str(" -fno-pic");
        assert!(position_independent(&edge).is_err());
    }

    #[test]
    fn linker_identity_only_changes_the_link_command() {
        let mut edge = Edge {
            rule: "CXX_EXECUTABLE_LINKER__app".into(),
            command: ": && /usr/bin/c++ 'a b.o' -o app && :".into(),
            ..Default::default()
        };
        let first = route(&edge, "one").unwrap();
        assert_ne!(first.command, route(&edge, "two").unwrap().command);
        assert!(first.command.contains("'a b.o' -o app && :"));
        for flag in ["-fuse-ld=gold", "-B/tmp", "--ld-path=ld", "-flto", "@args"] {
            edge.command = format!("/usr/bin/cc {flag} x.o -o app");
            assert!(route(&edge, "one").is_err());
        }
    }

    #[test]
    fn exported_dynamic_symbols_keep_the_system_linker() {
        let edge = |command: &str| Edge {
            command: command.into(),
            ..Default::default()
        };
        for flag in ["-rdynamic", "-Wl,-E", "-Wl,--as-needed,--export-dynamic"] {
            assert!(exports_dynamic(&edge(&format!(
                "/usr/bin/cc {flag} a.o -o app"
            ))));
        }
        assert!(!exports_dynamic(&edge(
            "/usr/bin/cc -Wl,--as-needed a.o -o app"
        )));
        assert!(!exports_dynamic(&edge("/usr/bin/cc -Ea.o -o app")));
    }
}
