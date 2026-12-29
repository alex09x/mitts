/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::RustBuildOptions;
use serde::{Deserialize, Serialize};

/// Compiler marker arguments that distinguish diagnostic output formats in the action cache.
pub const JSON_DIAGNOSTICS_ARG: &str = "--error-format=json";
pub const SHORT_DIAGNOSTICS_ARG: &str = "--error-format=short";
pub const JSON_DIAG_SHORT_ARG: &str = "--json=diagnostic-short";
pub const JSON_DIAG_ANSI_ARG: &str = "--json=diagnostic-rendered-ansi";

/// Compiler diagnostic encoding requested by `--message-format`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DiagnosticFormat {
    #[default]
    Human,
    Short,
    Json,
    JsonShort,
    JsonAnsi,
}

impl DiagnosticFormat {
    pub fn is_json(self) -> bool {
        matches!(self, Self::Json | Self::JsonShort | Self::JsonAnsi)
    }
}

impl RustBuildOptions {
    pub fn effective_diagnostic_format(&self) -> DiagnosticFormat {
        if self.diagnostic_format != DiagnosticFormat::Human {
            self.diagnostic_format
        } else if self.json_diagnostics {
            DiagnosticFormat::Json
        } else {
            DiagnosticFormat::Human
        }
    }

    pub fn effective_compiler_args(&self) -> Vec<String> {
        let mut args = if let Some(target) = self.target_triple.as_deref() {
            let mut args = vec!["--target".to_string(), target.to_string()];
            args.extend(self.extra_args.iter().cloned());
            args
        } else {
            self.extra_args.clone()
        };
        // Every unit reports diagnostics in the selected format, and the marker arguments keep
        // these actions apart in the action cache so cached runs replay matching output.
        match self.effective_diagnostic_format() {
            DiagnosticFormat::Human => {}
            DiagnosticFormat::Short => {
                args.push(SHORT_DIAGNOSTICS_ARG.to_string());
            }
            DiagnosticFormat::Json => {
                args.push(JSON_DIAGNOSTICS_ARG.to_string());
            }
            DiagnosticFormat::JsonShort => {
                args.push(JSON_DIAGNOSTICS_ARG.to_string());
                args.push(JSON_DIAG_SHORT_ARG.to_string());
            }
            DiagnosticFormat::JsonAnsi => {
                args.push(JSON_DIAGNOSTICS_ARG.to_string());
                args.push(JSON_DIAG_ANSI_ARG.to_string());
            }
        }
        args
    }
}
