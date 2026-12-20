// Mitts Build — opt-in cross-checkout reuse of CMake object files.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::job::{command_digest, Shared};
use super::ninja::{shell_escape, Edge};
use super::preprocess::{arguments, Probe, Proof};
use super::state::{output_stamps, EdgeRecord};
use super::{cache, classify, packed, toolchain};
use crate::core::action_cache::{ActionCacheEntry, CachedOutput};
use crate::core::hash::Sha256;
use anyhow::{ensure, Context, Result};
use std::path::{Component, Path};

mod generated;
mod store;
mod workspace;

pub struct Roots {
    // Longest first for matching. GCC applies the last prefix map first.
    pub(super) roots: [(String, &'static str); 2],
    suffix: String,
    // Paths outside both checkout roots that this build found absent. A
    // build cannot create them, so each one is checked once per build.
    absent: std::sync::Mutex<std::collections::HashMap<String, bool>>,
}

pub struct Candidate {
    pub(super) digest: String,
    pub(super) depfile: String,
}

impl Roots {
    // Model the GCC paths in a recorded Linux diagnostic, regardless of
    // the test host's path syntax. No real checkout or compiler is involved.
    #[cfg(test)]
    pub(super) fn test_roots(source: &str) -> Self {
        Self {
            roots: [
                (format!("{source}/build/"), "/mitts/build/"),
                (format!("{source}/"), "/mitts/src/"),
            ],
            suffix: String::new(),
            absent: Default::default(),
        }
    }

    pub fn load(build: &Path) -> Result<Self> {
        let cache = std::fs::read_to_string(build.join("CMakeCache.txt"))?;
        let source = cache
            .lines()
            .find_map(|line| line.strip_prefix("CMAKE_HOME_DIRECTORY:INTERNAL="))
            .context("--portable needs CMAKE_HOME_DIRECTORY in CMakeCache.txt")?;
        let build = build.to_str().context("--portable needs UTF-8 paths")?;
        let source = workspace::source_root(source)?;
        ensure!(
            source != build,
            "--portable requires an out-of-source build"
        );
        let mut roots = [
            (format!("{source}/"), "/mitts/src/"),
            (format!("{build}/"), "/mitts/build/"),
        ];
        for (prefix, _) in &roots {
            ensure!(
                Path::new(prefix).is_absolute()
                    && prefix.len() > 2
                    && !prefix.contains(['=', '"', '\\', '\n', '\r']),
                "unsupported --portable root"
            );
        }
        roots.sort_by_key(|r| std::cmp::Reverse(r.0.len()));
        let mut result = Self {
            roots,
            suffix: String::new(),
            absent: Default::default(),
        };
        for flag in result.flags() {
            result.suffix.push(' ');
            result.suffix.push_str(&shell_escape(&flag));
        }
        Ok(result)
    }

    /// Nothing exists at `real`. Results for paths outside the checkout
    /// roots are reused for the rest of this build.
    pub(super) fn absent(&self, real: &str) -> bool {
        let check = || {
            !real.is_empty()
                && std::fs::metadata(real).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        };
        if self
            .roots
            .iter()
            .any(|(root, _)| real.starts_with(root.as_str()) || real == root.trim_end_matches('/'))
        {
            return check();
        }
        if let Some(&known) = self.absent.lock().ok().as_ref().and_then(|m| m.get(real)) {
            return known;
        }
        let result = check();
        if let Ok(mut memo) = self.absent.lock() {
            memo.insert(real.to_owned(), result);
        }
        result
    }

    /// An archive built from relative names only: the command, response file
    /// and every input and output name no checkout root.
    pub(super) fn archive_is_portable(&self, edge: &Edge) -> bool {
        let names_root = |text: &str| {
            self.roots
                .iter()
                .any(|(root, _)| text.contains(root.trim_end_matches('/')))
        };
        !names_root(&edge.command)
            && !names_root(&edge.rspfile_content)
            && edge
                .inputs
                .iter()
                .chain(&edge.outputs)
                .all(|name| relative(name))
    }

    pub fn flags(&self) -> Vec<String> {
        self.roots
            .iter()
            .rev()
            .map(|(p, label)| format!("-ffile-prefix-map={p}={label}"))
            .collect()
    }

    pub fn apply(&self, edge: &Edge) -> Option<Edge> {
        if classify::edge_kind(edge) != classify::Kind::Compile {
            return None;
        }
        let args = arguments(edge)?;
        let driver = Path::new(&args[0]).canonicalize().ok()?;
        let name = driver
            .file_name()?
            .to_str()?
            .trim_end_matches(|c: char| c.is_ascii_digit() || c == '-');
        if driver.parent()? != Path::new("/usr/bin")
            || !matches!(name.rsplit('-').next(), Some("gcc" | "g++"))
        {
            return None;
        }
        let mut mapped = edge.clone();
        mapped.command.push_str(&self.suffix);
        Some(mapped)
    }

    pub fn arguments(&self, edge: &Edge) -> Option<Vec<String>> {
        let mut bare = edge.clone();
        bare.command = edge.command.strip_suffix(&self.suffix)?.to_owned();
        arguments(&bare)
    }

    // Tag local and external names separately. Do not rewrite macros or
    // arbitrary substrings that happen to contain a checkout's path.
    pub(super) fn name(&self, path: &str) -> String {
        for (root, label) in &self.roots {
            if path == root.trim_end_matches('/') {
                return label.trim_end_matches('/').into();
            }
            if let Some(rest) = path.strip_prefix(root) {
                return format!("{label}{rest}");
            }
        }
        format!("external:{path}")
    }

    pub(super) fn command_key(&self, edge: &Edge) -> Option<Vec<u8>> {
        let output = edge.outputs.first()?;
        if !relative(output) || !relative(&edge.depfile) || edge.data_inputs().len() != 1 {
            return None;
        }
        let raw = classify::split(&edge.command)?;
        let mut targets = raw
            .windows(2)
            .filter(|pair| pair[0] == "-MT" || pair[0] == "-MQ");
        if targets.next()?[1] != *output || targets.next().is_some() {
            return None;
        }
        let mut args = self.arguments(edge)?;
        let src = edge.inputs.first()?;
        let mut include = false;
        for arg in args.iter_mut().skip(1) {
            if include || arg == src {
                *arg = self.name(arg);
                include = false;
            } else if matches!(arg.as_str(), "-I" | "-iquote" | "-isystem") {
                include = true;
            } else if let Some(dir) = arg.strip_prefix("-I") {
                *arg = format!("-I{}", self.name(dir));
            }
        }
        serde_json::to_vec(&(args, output, toolchain::environment())).ok()
    }

    pub fn candidate(&self, edge: &Edge, text: &[u8], deps: &str) -> Option<Candidate> {
        let output = edge.outputs.first()?;
        // The compiler maps file macros. Only canonicalize line marker paths
        // here; never scrub strings in the program text.
        let mut digest = Sha256::new();
        digest.update(&self.command_key(edge)?);
        self.hash_markers(text, &mut digest);
        Some(Candidate {
            digest: Sha256::digest(&digest.finalize()),
            depfile: format!("{output}:{}", deps.strip_prefix("mitts_probe:")?),
        })
    }

    // Hash whole runs of ordinary C++ text rather than issuing an update
    // for every preprocessed line. Only the first quote on a marker counts.
    fn hash_markers(&self, text: &[u8], digest: &mut Sha256) {
        let mut cursor = 0;
        for start in memchr::memchr_iter(b'#', text) {
            if (start != 0 && text[start - 1] != b'\n') || text.get(start + 1) != Some(&b' ') {
                continue;
            }
            let line = &text[start..];
            let Some(pos) = memchr::memchr2(b'"', b'\n', line) else {
                break;
            };
            if line[pos] != b'"' {
                continue;
            }
            let offset = start + pos + 1;
            if let Some((prefix, label)) = self
                .roots
                .iter()
                .find(|(p, _)| text[offset..].starts_with(p.as_bytes()))
            {
                digest.update(&text[cursor..offset]);
                digest.update(label.as_bytes());
                cursor = offset + prefix.len();
            }
        }
        digest.update(&text[cursor..]);
    }

    pub(super) fn key(
        &self,
        shared: &Shared<'_>,
        probe: &Probe,
        inputs: &[(String, String)],
        edge: &Edge,
    ) -> Option<String> {
        let args = self.arguments(edge)?;
        let driver = toolchain::tool_identity(Path::new(&args[0]), shared.hasher)?;
        // The digest covers the command and every preprocessed byte with its
        // line markers, which is all GCC compiles. Header contents are left
        // out, as in ccache's preprocessor mode: a comment or an inactive
        // #ifdef branch in a header must not force a compile. Only the set of
        // headers stays in the key, so the stored depfile names the same files.
        let mut headers: Vec<_> = inputs.iter().map(|(p, _)| self.name(p)).collect();
        headers.sort();
        let data = (
            "cmake-portable-v3",
            driver,
            &probe.portable.as_ref()?.digest,
            headers,
        );
        Some(Sha256::digest(&serde_json::to_vec(&data).ok()?))
    }
}

fn relative(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/._+-".contains(&c))
        && Path::new(s)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

pub use store::{publish, restore};

#[cfg(test)]
mod tests;
