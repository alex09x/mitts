/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The documentation of one crate: rustdoc's command line, and a stamp that says whether the
//! pages that are there were made by it.

use super::DocArgs;
use crate::adapter::rust::compiler_args::crate_types;
use crate::adapter::rust::dag_unit_externs::resolve_for_platform;
use crate::adapter::rust::manifest::CargoToml;
use crate::adapter::rust::types::PlannedCompilationUnit;
use crate::core::action::BuildPlan;
use crate::core::hash::{bytes_to_hex, Sha256};
use anyhow::{bail, Context, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// What every rustdoc of a run has in common.
pub(super) struct Rustdoc<'a> {
    pub args: &'a DocArgs,
    /// `mitts rustdoc`: the extra arguments go to the selected crate.
    single: bool,
    /// The check build whose metadata rustdoc reads.
    plan: &'a BuildPlan,
    metadata: HashMap<String, PathBuf>,
    program: PathBuf,
    flags: Vec<String>,
    /// The target the plan built for, when one was asked for.
    target: Option<String>,
    pub out: PathBuf,
    /// The digest of each file of `metadata`: many crates depend on the same one.
    digests: HashMap<PathBuf, OnceLock<String>>,
}

type Externs = Vec<(String, PathBuf)>;

impl<'a> Rustdoc<'a> {
    pub fn new(
        args: &'a DocArgs,
        single: bool,
        plan: &'a BuildPlan,
        program: PathBuf,
        flags: Vec<String>,
        target: Option<String>,
    ) -> Self {
        let metadata: HashMap<String, PathBuf> = plan.artifacts.clone().into_iter().collect();
        Self {
            args,
            single,
            plan,
            digests: metadata
                .values()
                .map(|path| (path.clone(), OnceLock::new()))
                .collect(),
            metadata,
            program,
            flags,
            target,
            // The plan's target directory already names an explicit `--target`.
            out: plan.target_directory.join("doc"),
        }
    }

    fn json(&self) -> bool {
        self.args.output_format.as_deref() == Some("json")
    }

    fn externs(&self, unit: &PlannedCompilationUnit) -> Externs {
        let target = self.target.as_deref();
        resolve_for_platform(unit, &self.metadata, unit.for_host, target, false)
    }

    /// The units `unit` is linked with. What only its build script needs is not among them,
    /// though the unit waits for that too.
    pub fn linked(&self, unit: &PlannedCompilationUnit) -> Vec<String> {
        let externs = self.externs(unit);
        let is_extern = |id: &&String| {
            let path = self.metadata.get(*id);
            path.is_some_and(|path| externs.iter().any(|(_, found)| found == path))
        };
        unit.dependencies
            .iter()
            .filter(is_extern)
            .cloned()
            .collect()
    }

    /// The file a reader opens.
    pub fn index(&self, unit: &PlannedCompilationUnit) -> PathBuf {
        let name = unit.target_name.replace('-', "_");
        if self.json() {
            self.out.join(format!("{name}.json"))
        } else {
            self.out.join(name).join("index.html")
        }
    }

    /// Documents `unit` unless its pages are up to date. What rustdoc said is given to `show`,
    /// also when it was said by the run that made the pages.
    pub fn document(&self, unit: &PlannedCompilationUnit, show: &dyn Fn(&str)) -> Result<()> {
        let externs = self.externs(unit);
        let arguments = self.arguments(unit, &externs);
        let mut env = crate::adapter::rust::unit_env::compute_unit_rustc_env(unit, None, None);
        if let Some(extra) = self.plan.unit_env.get(&unit.unit_id()) {
            env.extend(extra.clone());
        }
        let env: BTreeMap<String, String> = env.into_iter().collect();
        let fingerprint = self.fingerprint(unit, &externs, &arguments, &env);
        // One stamp for each output: docs written for other features are not taken for these.
        let mut stamp = unit.target_name.replace('-', "_");
        if self.json() {
            stamp.push_str(".json");
        }
        let stamp = self.out.join(".mitts-stamps").join(stamp);
        let made = std::fs::read_to_string(&stamp).unwrap_or_default();
        let (made_by, said) = made.split_once('\n').unwrap_or((&made, ""));
        let quiet = self.args.quiet;
        let label = format!("{} v{}", unit.package_name, unit.version);
        if made_by == fingerprint && self.index(unit).is_file() {
            if self.args.verbose > 0 && !quiet {
                super::status("Fresh", &label);
            }
            show(said);
            return Ok(());
        }
        if !quiet {
            super::status("Documenting", &label);
        }
        if self.args.verbose > 0 {
            eprintln!(
                "     Running `{} {}`",
                self.program.display(),
                arguments.join(" ")
            );
        }
        let mut command = Command::new(&self.program);
        command.args(&arguments).arg("--color=never").envs(&env);
        if let Some(dir) = unit.manifest_path.parent() {
            command.current_dir(dir);
        }
        let output = command
            .output()
            .with_context(|| format!("failed to run `{}`", self.program.display()))?;
        let said = [&output.stdout, &output.stderr]
            .map(|text| String::from_utf8_lossy(text).into_owned())
            .concat();
        show(&said);
        if !output.status.success() {
            bail!("could not document `{}`", unit.package_name);
        }
        let _ = std::fs::write(&stamp, format!("{fingerprint}\n{said}"));
        Ok(())
    }

    fn arguments(&self, unit: &PlannedCompilationUnit, externs: &Externs) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut add = |values: &[&str]| out.extend(values.iter().map(|v| v.to_string()));
        let crate_name = unit.target_name.replace('-', "_");
        let is_program = matches!(
            unit.kind.as_str(),
            "bin" | "example" | "test" | "custom-test"
        ) && unit.library_example.is_empty();
        let edition = unit.edition.as_deref().unwrap_or("2015");
        add(&[&format!("--edition={edition}"), "--crate-type"]);
        add(&[match unit.kind.as_str() {
            "proc-macro" => "proc-macro",
            _ if is_program => "bin",
            _ => "lib",
        }]);
        add(&["--crate-name", &crate_name]);
        add(&[
            &unit.src_path.to_string_lossy(),
            "-o",
            &self.out.to_string_lossy(),
        ]);
        let features: BTreeSet<&String> = unit.features.iter().collect();
        for feature in features {
            add(&["--cfg", &format!("feature=\"{feature}\"")]);
        }
        let build_script = self.plan.unit_cfgs.get(&unit.unit_id());
        for cfg in build_script.into_iter().flatten() {
            add(&["--cfg", cfg]);
        }
        let dirs: BTreeSet<&Path> = externs.iter().filter_map(|(_, p)| p.parent()).collect();
        for dir in dirs {
            add(&["-L", &format!("dependency={}", dir.display())]);
        }
        for (name, path) in externs {
            if *name != crate_name || unit.kind == "bin" {
                add(&["--extern", &format!("{name}={}", path.display())]);
            }
        }
        if unit.kind == "proc-macro" {
            // In the prelude of a proc-macro crate since 2018, as rustc gets it.
            add(&["--extern", "proc_macro"]);
        }
        add(&["--crate-version", &unit.version]);
        // Target crates are documented for the target their metadata was built for.
        if let (Some(target), false) = (&self.target, unit.for_host) {
            add(&["--target", target]);
        }
        if matches!(unit.kind.as_str(), "test" | "custom-test") {
            add(&["--cfg", "test"]);
        }
        if self.json() {
            add(&["-Zunstable-options", "--output-format", "json"]);
        }
        if !crate_types::is_path_package(unit) {
            add(&["--cap-lints", "allow"]);
        } else if let Some(lints) = lints(unit) {
            for flag in
                crate::adapter::rust::manifest_inherit::extract_lint_flags_from_lints(&lints)
            {
                add(&[&flag]);
            }
        }
        if (self.args.document_private_items || unit.kind == "bin") && unit.is_workspace {
            add(&["--document-private-items"]);
        }
        out.extend(self.flags.iter().cloned());
        if self.single && unit.is_primary {
            out.extend(self.args.extra_args.iter().cloned());
        }
        out
    }

    /// rustdoc, its arguments and environment, and the bytes of the crate and of its
    /// dependencies' metadata (whose paths vary from run to run).
    fn fingerprint(
        &self,
        unit: &PlannedCompilationUnit,
        externs: &Externs,
        arguments: &[String],
        env: &BTreeMap<String, String>,
    ) -> String {
        let mut inputs = self.program.to_string_lossy().into_owned();
        let mut arguments = arguments.iter();
        while let Some(argument) = arguments.next() {
            if argument == "-L" || argument == "--extern" {
                arguments.next();
                continue;
            }
            inputs.push('\n');
            inputs.push_str(argument);
        }
        for (name, path) in externs {
            let digest = match self.digests.get(path) {
                Some(digest) => digest.get_or_init(|| file_digest(path)),
                None => &file_digest(path),
            };
            inputs.push_str(&format!("\nextern {name} {digest}"));
        }
        // A registry or git package is immutable at its version; a local one is read from its
        // directory.
        let dir = unit.manifest_path.parent();
        match dir.filter(|_| crate_types::is_path_package(unit)) {
            Some(dir) => inputs.push_str(&format!("\nsources {}", tree_digest(dir))),
            None => inputs.push_str(&format!("\npackage {}", unit.package_id)),
        }
        for (name, value) in env {
            inputs.push_str(&format!("\nenv {name}={value}"));
        }
        Sha256::digest(inputs.as_bytes())
    }
}

/// The `[lints]` table that holds for the package.
fn lints(unit: &PlannedCompilationUnit) -> Option<toml::Value> {
    CargoToml::from_file(&unit.manifest_path).ok()?.lints
}

fn file_digest(path: &Path) -> String {
    Sha256::digest_file(path).unwrap_or_else(|_| path.display().to_string())
}

/// Digest of a local package's files, leaving out `target/` and hidden entries.
fn tree_digest(dir: &Path) -> String {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || (dir == base && name == "target") {
                continue;
            }
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => walk(base, &path, out),
                Ok(kind) if kind.is_file() => {
                    let relative = path.strip_prefix(base).unwrap_or(&path);
                    out.push((relative.display().to_string(), file_digest(&path)));
                }
                _ => {}
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, dir, &mut files);
    files.sort();
    let mut hasher = Sha256::new();
    for (relative, digest) in files {
        hasher.update(relative.as_bytes());
        hasher.update(digest.as_bytes());
    }
    bytes_to_hex(&hasher.finalize())
}
