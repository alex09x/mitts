/*
 * Mitts Build — nightly-only Cargo profile settings
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Profile settings Cargo takes behind `cargo-features` (issue 339): `codegen-backend`,
//! `rustflags`, `trim-paths`. They apply to every unit the profile covers, package
//! overrides and `build-override` included, as in Cargo. rustc itself refuses their
//! flags on a stable toolchain, as it does under Cargo.

/// The nightly-only settings of one unit's profile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnstableSettings {
    /// `codegen-backend = "cranelift"`: `-Z codegen-backend=cranelift`.
    pub codegen_backend: Option<String>,
    /// `rustflags = [...]`: passed to rustc after the profile's own flags.
    pub rustflags: Vec<String>,
    /// `trim-paths`, as rustc's `--remap-path-scope` takes it (`all`, `macro,object`, ...).
    pub trim_paths: Option<String>,
}

impl UnstableSettings {
    /// The rustc arguments these settings add (the `trim-paths` remaps come separately).
    pub fn rustc_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(backend) = &self.codegen_backend {
            args.extend(["-Z".to_string(), format!("codegen-backend={backend}")]);
        }
        args.extend(self.rustflags.iter().cloned());
        args
    }

    /// What goes into the unit key: everything that changes rustc's output.
    pub fn key_flags(&self) -> Vec<String> {
        let mut flags = Vec::new();
        if let Some(backend) = &self.codegen_backend {
            flags.push(format!("CODEGEN_BACKEND={backend}"));
        }
        if !self.rustflags.is_empty() {
            flags.push(format!(
                "PROFILE_RUSTFLAGS={}",
                self.rustflags.join("\u{1f}")
            ));
        }
        if let Some(scope) = &self.trim_paths {
            flags.push(format!("TRIM_PATHS={scope}"));
        }
        flags
    }
}

/// Whether `key = val` is a valid nightly-only profile setting; `None` for other keys.
pub fn validate(key: &str, val: &toml::Value) -> Option<bool> {
    Some(match key {
        "codegen-backend" => val.as_str().is_some_and(|s| !s.is_empty()),
        "rustflags" => val
            .as_array()
            .is_some_and(|a| a.iter().all(toml::Value::is_str)),
        "trim-paths" => trim_paths_scope(val).is_ok(),
        _ => return None,
    })
}

const SCOPES: &[&str] = &["macro", "diagnostics", "object", "all"];

/// `trim-paths` as rustc's `--remap-path-scope` value; `Ok(None)` turns it off, `Err` is a
/// value Cargo refuses.
pub(crate) fn trim_paths_scope(val: &toml::Value) -> Result<Option<String>, ()> {
    let one = |s: &str| -> Result<Option<String>, ()> {
        match s {
            "none" | "false" => Ok(None),
            "true" => Ok(Some("all".into())),
            s if SCOPES.contains(&s) => Ok(Some(s.into())),
            _ => Err(()),
        }
    };
    match val {
        toml::Value::Boolean(true) => Ok(Some("all".into())),
        toml::Value::Boolean(false) => Ok(None),
        toml::Value::String(s) => one(s),
        toml::Value::Array(items) => {
            let mut scopes = Vec::new();
            for item in items {
                let s = item.as_str().ok_or(())?;
                if !SCOPES.contains(&s) {
                    return Err(());
                }
                scopes.push(s);
            }
            Ok((!scopes.is_empty()).then(|| scopes.join(",")))
        }
        _ => Err(()),
    }
}

/// Resolves the settings for one unit. `lookup(key, env_suffix)` returns the value the
/// unit's profile chain gives the key (overrides first, `CARGO_PROFILE_<NAME>_<SUFFIX>`,
/// then the profile table).
pub fn resolve(lookup: impl Fn(&str, &str) -> Option<toml::Value>) -> UnstableSettings {
    let rustflags = match lookup("rustflags", "RUSTFLAGS") {
        Some(toml::Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect(),
        Some(toml::Value::String(s)) => s.split_whitespace().map(String::from).collect(),
        _ => Vec::new(),
    };
    UnstableSettings {
        codegen_backend: lookup("codegen-backend", "CODEGEN_BACKEND")
            .and_then(|v| v.as_str().map(String::from))
            .filter(|s| !s.is_empty()),
        rustflags,
        trim_paths: lookup("trim-paths", "TRIM_PATHS")
            .and_then(|v| trim_paths_scope(&v).ok().flatten()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> toml::Value {
        toml::from_str::<toml::Table>(&format!("x = {text}")).unwrap()["x"].clone()
    }

    #[test]
    fn trim_paths_takes_cargo_values() {
        assert_eq!(trim_paths_scope(&v("true")), Ok(Some("all".into())));
        assert_eq!(trim_paths_scope(&v("false")), Ok(None));
        assert_eq!(trim_paths_scope(&v("\"none\"")), Ok(None));
        assert_eq!(
            trim_paths_scope(&v("\"object\"")),
            Ok(Some("object".into()))
        );
        assert_eq!(
            trim_paths_scope(&v("[\"macro\", \"diagnostics\"]")),
            Ok(Some("macro,diagnostics".into()))
        );
        assert!(trim_paths_scope(&v("\"everything\"")).is_err());
        assert!(trim_paths_scope(&v("1")).is_err());
    }

    #[test]
    fn settings_become_rustc_args_and_key_flags() {
        let s = resolve(|key, _| match key {
            "codegen-backend" => Some(v("\"cranelift\"")),
            "rustflags" => Some(v("[\"-C\", \"target-cpu=native\"]")),
            "trim-paths" => Some(v("\"all\"")),
            _ => None,
        });
        assert_eq!(
            s.rustc_args(),
            ["-Z", "codegen-backend=cranelift", "-C", "target-cpu=native"]
        );
        assert_eq!(s.key_flags().len(), 3);
        assert!(validate("rustflags", &v("[\"-C\", \"x\"]")) == Some(true));
        assert!(validate("rustflags", &v("\"-C x\"")) == Some(false));
        assert!(validate("opt-level", &v("1")).is_none());
        assert_eq!(resolve(|_, _| None), UnstableSettings::default());
    }
}
