/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which targets of a package a `CARGO_MANIFEST_DIR` (or `CARGO_MANIFEST_PATH`) read belongs to.
//!
//! Reading `CARGO_MANIFEST_DIR` keys a unit on its absolute checkout path, and every
//! unit depending on it inherits a per-checkout key. The `env!` scan is per package, so
//! one `examples/x.rs` used to lock the library and, through it, every test binary that
//! links it (actix-web: 17 units, 73 s, rebuilt in each fresh worktree). A target only
//! compiles the files under its own root, so the lock follows Cargo's layout: `src/`
//! (minus `src/bin/`) for the library and `src/main.rs`, the file plus its sibling
//! directory for `src/bin/<name>.rs`, `tests/`, `examples/` and `benches/` targets.
//! A reader outside those roots, or a target rooted elsewhere, locks everything, as
//! before; the publish-time workspace-path scan stays the safety net behind both.

use std::path::{Path, PathBuf};

/// Whether Cargo gives `var` a path in the checkout: a unit that reads it is keyed on where
/// the package is.
pub fn holds_checkout_path(var: &str) -> bool {
    matches!(var, "CARGO_MANIFEST_DIR" | "CARGO_MANIFEST_PATH")
}

const TARGET_ROOTS: [&str; 4] = ["src", "tests", "examples", "benches"];

/// True when a unit rooted at `src_path` must be keyed on the absolute manifest dir
/// because one of `readers` (files of the package that read `CARGO_MANIFEST_DIR`) can
/// be part of it.
pub fn unit_reads_manifest_dir(pkg_dir: &Path, src_path: &Path, readers: &[PathBuf]) -> bool {
    unit_reads_manifest_dir_with(pkg_dir, src_path, readers, true)
}

/// [`unit_reads_manifest_dir`] for a unit compiled with (`cfg_test`) or without `--test`.
/// Without it, a reader reached only through `#[cfg(test)] mod name;` is not compiled
/// and does not lock the unit (see `env_macro_test_only`).
pub fn unit_reads_manifest_dir_with(
    pkg_dir: &Path,
    src_path: &Path,
    readers: &[PathBuf],
    cfg_test: bool,
) -> bool {
    // `build.rs`, and the modules it declares beside it, belong to the build-script crate
    // only; no other target compiles them. Mailcraft's i18n and ui-egui read the manifest
    // dir there alone (SolidCraft in `package_inputs.rs`, a `mod` of `build.rs`), and it
    // used to lock their libraries and everything linking them to the checkout (issue
    // 297). The build script itself, rooted at that file, falls through to the "no scope"
    // lock below.
    let build_script = pkg_dir.join("build.rs");
    let build_only = build_script_files(pkg_dir, &build_script);
    let readers: Vec<PathBuf> = readers
        .iter()
        .filter(|r| src_path == build_script || !build_only.iter().any(|b| r.starts_with(b)))
        .filter(|r| !super::env_macro_inline_test::file_mentions_excused(r, cfg_test))
        .filter(|r| cfg_test || !super::env_macro_test_only::is_test_only(src_path, r))
        .cloned()
        .collect();
    if readers.is_empty() {
        return false;
    }
    let roots: Vec<PathBuf> = TARGET_ROOTS.iter().map(|d| pkg_dir.join(d)).collect();
    if readers
        .iter()
        .any(|r| !roots.iter().any(|root| r.starts_with(root)))
    {
        return true;
    }
    let Some(scope) = TargetScope::of(pkg_dir, src_path) else {
        return true;
    };
    readers.iter().any(|r| scope.contains(r))
}

/// `build.rs` plus the files of the modules it declares without `#[path]`: `name.rs` and
/// `name/` beside it. A `#[path]` module (Mailcraft's `src/credits_data.rs`) may be shared
/// with the library and is left out.
fn build_script_files(pkg_dir: &Path, build_script: &Path) -> Vec<PathBuf> {
    let mut files = vec![build_script.to_path_buf()];
    let Ok(text) = std::fs::read_to_string(build_script) else {
        return files;
    };
    for (name, attrs) in super::env_macro_test_only::out_of_line_mods(&text) {
        if !attrs.contains("#[path") && !TARGET_ROOTS.contains(&name.as_str()) {
            files.push(pkg_dir.join(format!("{name}.rs")));
            files.push(pkg_dir.join(&name));
        }
    }
    files
}

enum TargetScope {
    /// `src/` without `src/bin/`.
    Library { src: PathBuf, bin: PathBuf },
    /// One root file plus a directory of its modules.
    File { file: PathBuf, dir: PathBuf },
}

impl TargetScope {
    fn of(pkg_dir: &Path, src_path: &Path) -> Option<Self> {
        let src = pkg_dir.join("src");
        let bin = src.join("bin");
        if src_path.starts_with(&bin) {
            return Some(Self::sibling(src_path, &bin));
        }
        if src_path.starts_with(&src) {
            return Some(Self::Library { src, bin });
        }
        for root in ["tests", "examples", "benches"] {
            let root = pkg_dir.join(root);
            if src_path.starts_with(&root) {
                return Some(Self::sibling(src_path, &root));
            }
        }
        None
    }

    /// `root/name.rs` owns `root/name/`; `root/name/main.rs` owns `root/name/`.
    fn sibling(src_path: &Path, root: &Path) -> Self {
        let parent = src_path.parent().unwrap_or(root);
        let dir = if parent == root {
            root.join(src_path.file_stem().unwrap_or_default())
        } else {
            parent.to_path_buf()
        };
        Self::File {
            file: src_path.to_path_buf(),
            dir,
        }
    }

    fn contains(&self, reader: &Path) -> bool {
        match self {
            Self::Library { src, bin } => reader.starts_with(src) && !reader.starts_with(bin),
            Self::File { file, dir } => reader == file || reader.starts_with(dir),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(format!("/ws/pkg/{s}"))
    }

    #[test]
    fn an_example_reader_locks_only_the_example() {
        let readers = vec![p("examples/listing.rs")];
        let pkg = Path::new("/ws/pkg");
        assert!(!unit_reads_manifest_dir(pkg, &p("src/lib.rs"), &readers));
        assert!(!unit_reads_manifest_dir(
            pkg,
            &p("tests/traversal.rs"),
            &readers
        ));
        assert!(unit_reads_manifest_dir(
            pkg,
            &p("examples/listing.rs"),
            &readers
        ));
        assert!(!unit_reads_manifest_dir(
            pkg,
            &p("examples/other.rs"),
            &readers
        ));
    }

    #[test]
    fn a_library_reader_locks_the_library_and_its_unit_tests_only() {
        let readers = vec![p("src/util/paths.rs")];
        let pkg = Path::new("/ws/pkg");
        assert!(unit_reads_manifest_dir(pkg, &p("src/lib.rs"), &readers));
        assert!(unit_reads_manifest_dir(pkg, &p("src/main.rs"), &readers));
        assert!(!unit_reads_manifest_dir(pkg, &p("tests/t.rs"), &readers));
        assert!(!unit_reads_manifest_dir(
            pkg,
            &p("src/bin/tool.rs"),
            &readers
        ));
    }

    #[test]
    fn module_directories_belong_to_their_root_file() {
        let pkg = Path::new("/ws/pkg");
        let readers = vec![p("tests/suite/helpers.rs")];
        assert!(unit_reads_manifest_dir(
            pkg,
            &p("tests/suite/main.rs"),
            &readers
        ));
        assert!(unit_reads_manifest_dir(pkg, &p("tests/suite.rs"), &readers));
        assert!(!unit_reads_manifest_dir(
            pkg,
            &p("tests/other.rs"),
            &readers
        ));
        let bin_readers = vec![p("src/bin/tool/cli.rs")];
        assert!(unit_reads_manifest_dir(
            pkg,
            &p("src/bin/tool.rs"),
            &bin_readers
        ));
        assert!(!unit_reads_manifest_dir(
            pkg,
            &p("src/lib.rs"),
            &bin_readers
        ));
    }

    #[test]
    fn unknown_layouts_lock_everything() {
        let pkg = Path::new("/ws/pkg");
        let outside = vec![p("shared/paths.rs")];
        assert!(unit_reads_manifest_dir(pkg, &p("src/lib.rs"), &outside));
        assert!(unit_reads_manifest_dir(pkg, &p("tests/t.rs"), &outside));
        let readers = vec![p("src/lib.rs")];
        assert!(unit_reads_manifest_dir(
            pkg,
            &p("lib/custom_root.rs"),
            &readers
        ));
        assert!(!unit_reads_manifest_dir(pkg, &p("src/lib.rs"), &[]));
    }

    #[test]
    fn a_build_script_reader_locks_only_the_build_script() {
        let pkg = Path::new("/ws/pkg");
        let readers = vec![p("build.rs")];
        assert!(unit_reads_manifest_dir(pkg, &p("build.rs"), &readers));
        assert!(!unit_reads_manifest_dir(pkg, &p("src/lib.rs"), &readers));
        assert!(!unit_reads_manifest_dir(pkg, &p("src/main.rs"), &readers));
        assert!(!unit_reads_manifest_dir(pkg, &p("tests/t.rs"), &readers));
        // Any other file at the package root still locks everything.
        let both = vec![p("build.rs"), p("gen.rs")];
        assert!(unit_reads_manifest_dir(pkg, &p("src/lib.rs"), &both));
    }

    #[test]
    fn modules_of_build_rs_lock_only_the_build_script() {
        let d = tempfile::TempDir::new().unwrap();
        let pkg = d.path();
        let read = "pub fn f() { let _ = std::env::var(\"CARGO_MANIFEST_DIR\"); }\n";
        std::fs::write(
            pkg.join("build.rs"),
            "mod package_inputs;\n#[path = \"src/shared.rs\"]\nmod shared;\nmod src;\nfn main() {}\n",
        )
        .unwrap();
        std::fs::write(pkg.join("package_inputs.rs"), read).unwrap();
        std::fs::create_dir_all(pkg.join("src")).unwrap();
        std::fs::write(pkg.join("src/shared.rs"), read).unwrap();
        let lib = pkg.join("src/lib.rs");
        let build = pkg.join("build.rs");
        let inputs = vec![pkg.join("package_inputs.rs")];
        assert!(!unit_reads_manifest_dir(pkg, &lib, &inputs));
        assert!(unit_reads_manifest_dir(pkg, &build, &inputs));
        // A `#[path]` module may be shared with the library; `mod src;` is not exempted.
        let shared = vec![pkg.join("src/shared.rs")];
        assert!(unit_reads_manifest_dir(pkg, &lib, &shared));
    }
}
