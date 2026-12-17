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
            "cmake-portable-v2",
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

pub fn publish(
    shared: &Shared<'_>,
    edge: &Edge,
    probe: &Probe,
    previous: Option<&Proof>,
    log: &str,
    inputs: &[(String, String)],
) -> Option<Proof> {
    let roots = shared.roots.as_ref()?;
    let store = shared.store?;
    if !probe.stable(shared.build_dir, inputs) {
        return None;
    }
    let key = roots.key(shared, probe, inputs, edge)?;
    let stdout = roots.encode_output(edge, log, inputs)?;
    // Keep the raw object shareable across worktrees on CoW filesystems.
    let path = shared.build_dir.join(&edge.outputs[0]);
    let before = super::hasher::Stamp::of(&path)?;
    let mut scan = packed::PathScan::default();
    let (cas_hash, file_size) = store
        .cas
        .store_inspecting(&path, |chunk| scan.push(chunk, &roots.roots))
        .ok()?;
    if scan.found
        || previous.is_some_and(|p| p.object != cas_hash)
        || super::hasher::Stamp::of(&path)? != before
    {
        return None;
    }
    let proof = Proof {
        local_clock: None,
        text: probe.text.clone(),
        object: cas_hash.clone(),
        diagnostics: !log.is_empty(),
    };
    let entry = ActionCacheEntry {
        action_key: key,
        action_id: format!("cmake:{}", edge.outputs[0]),
        created_at_secs: std::time::UNIX_EPOCH.elapsed().ok()?.as_secs(),
        outputs: vec![CachedOutput {
            relative_path: edge.outputs[0].clone().into(),
            cas_hash,
            file_size,
            executable: false,
        }],
        stdout,
        stderr: String::new(),
        exit_code: 0,
        target_scopes: Vec::new(),
    };
    store.ac.put(&entry).ok()?;
    super::direct::record(shared, edge, probe, inputs, &entry.action_key);
    if log.is_empty() {
        if let Some(alias) = generated::key(shared, edge, probe, inputs) {
            let mut entry = entry;
            entry.action_key = alias;
            let _ = store.ac.put(&entry);
        }
    }
    Some(proof)
}

type CheckedInputs = (String, Vec<(String, String)>);

pub fn restore(
    shared: &Shared<'_>,
    edge: &Edge,
    probe: &Probe,
    base: &str,
    verified: Option<CheckedInputs>,
) -> Option<(EdgeRecord, String)> {
    let candidate = probe.portable.as_ref()?;
    let roots = shared.roots.as_ref()?;
    let store = shared.store?;
    let dir = shared.build_dir;
    let fresh = verified.is_none();
    let (key, portable, discovered) = match verified {
        Some((id, inputs)) => (cache::key_from(base, &inputs), id, inputs),
        None => {
            let (local, inputs) = cache::result_key(base, &probe.paths, dir, shared.hasher)?;
            (local, roots.key(shared, probe, &inputs, edge)?, inputs)
        }
    };
    if !probe.stable(dir, &discovered) {
        return None;
    }
    let (mut entry, expected) = match store.ac.get(&portable).ok()? {
        Some(entry) => (entry, portable.clone()),
        None if fresh => {
            let id = generated::key(shared, edge, probe, &discovered)?;
            (store.ac.get(&id).ok()??, id)
        }
        None => return None,
    };
    let [obj] = entry.outputs.as_slice() else {
        return None;
    };
    if entry.action_key != expected
        || (expected != portable && !entry.stdout.is_empty())
        || obj.relative_path != Path::new(&edge.outputs[0])
        || obj.cas_hash.len() != 64
        || !obj.cas_hash.bytes().all(|c| c.is_ascii_hexdigit())
        || obj.executable
    {
        return None;
    }
    let log = roots.decode_output(edge, &entry.stdout, &discovered)?;
    let dest = dir.join(&obj.relative_path);
    shared.hasher.forget(&dest);
    packed::restore_verified(&store.cas, &obj.cas_hash, &dest)?;
    // Use only this checkout's depfile, never write through a restored link.
    let file = dir.join(&edge.depfile);
    std::fs::create_dir_all(file.parent()?).ok()?;
    match std::fs::remove_file(&file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return None,
        _ => {}
    }
    std::fs::write(file, &candidate.depfile).ok()?;
    if !probe.stable(dir, &discovered) {
        return None;
    }
    let proof = Proof {
        local_clock: None,
        text: probe.text.clone(),
        object: obj.cas_hash.clone(),
        diagnostics: !log.is_empty(),
    };
    if expected != portable {
        entry.action_key = portable;
        let _ = store.ac.put(&entry);
    }
    let record = EdgeRecord {
        command: command_digest(edge),
        key: Some(key),
        outputs: output_stamps(dir, &edge.outputs)?,
        preprocessed: Some(proof),
        discovered,
        ..Default::default()
    };
    Some((record, log))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_batching_preserves_literals_and_non_marker_lines() {
        let roots = Roots {
            roots: [("/ws/b/".into(), "build/"), ("/ws/".into(), "src/")],
            suffix: String::new(),
        };
        let mut hash = Sha256::new();
        roots.hash_markers(
            b"# 1 \"/ws/a\"\n# other\n\"/ws/literal\"\nx# 2 \"/ws/b/x\"\n# 3 \"/ws/b/x\"",
            &mut hash,
        );
        let expected =
            b"# 1 \"src/a\"\n# other\n\"/ws/literal\"\nx# 2 \"/ws/b/x\"\n# 3 \"build/x\"";
        let mut reference = Sha256::new();
        reference.update(expected);
        assert_eq!(hash.finalize(), reference.finalize());
    }

    #[test]
    fn only_exact_roots_and_children_are_portable() {
        let roots = Roots {
            roots: [
                ("/checkout/build/".into(), "/mitts/build/"),
                ("/checkout/".into(), "/mitts/src/"),
            ],
            suffix: String::new(),
        };
        assert_eq!(roots.name("/checkout"), "/mitts/src");
        assert_eq!(roots.name("/checkout/build"), "/mitts/build");
        assert_eq!(roots.name("/checkout/build/a.h"), "/mitts/build/a.h");
        assert_eq!(roots.name("/checkout2/a.h"), "external:/checkout2/a.h");
        assert!(!relative("../other.o"));
        assert!(!relative("/absolute.o"));
        assert!(!relative("name:more"));
    }
}
