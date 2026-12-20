// Mitts Build — additional GCC compile options for portable C++ objects.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

// These switches have no path operands. Pass them through unchanged and
// in order: the ISA can change both predefined macros and generated code.
pub(super) fn codegen(flag: &str) -> bool {
    matches!(
        flag,
        "-W" | "-Wimplicit-fallthrough=3"
            | "-fdiagnostics-show-option"
            | "-fomit-frame-pointer"
            | "-ffunction-sections"
            | "-fdata-sections"
            | "-fno-semantic-interposition"
            | "-fno-lifetime-dse"
            | "-fdiagnostics-color"
            | "-funwind-tables"
            | "-fno-common"
            | "-msse"
            | "-msse2"
            | "-msse3"
            | "-mssse3"
            | "-msse4.1"
            | "-maes"
            | "-mpclmul"
            | "-msha"
            | "-mbmi"
            | "-mbmi2"
            | "-mlzcnt"
            | "-mpopcnt"
            | "-mf16c"
            | "-mfma"
            | "-mavx"
            | "-mavx2"
            | "-mavx512f"
            | "-mavx512bw"
            | "-mavx512cd"
            | "-mavx512dq"
            | "-mavx512vl"
    )
}

pub(super) fn probe_args(args: &[String]) -> impl Iterator<Item = &String> {
    let mut operand = false;
    args.iter().filter(move |arg| {
        if operand {
            operand = false;
            return true;
        }
        operand = matches!(arg.as_str(), "-isystem" | "-I" | "-D" | "-U" | "-iquote");
        arg.as_str() != "-w"
    })
}

#[cfg(test)]
mod tests {
    use super::codegen;

    #[test]
    fn remove_warning_suppression_only_when_it_is_an_option() {
        let args = ["-I", "-w", "-w", "a.cpp"].map(String::from);
        let probe: Vec<_> = super::probe_args(&args).map(String::as_str).collect();
        assert_eq!(probe, ["-I", "-w", "a.cpp"]);
    }

    #[test]
    fn llvm_codegen_flags_are_exact_and_keep_time_diagnostics_enabled() {
        for arg in [
            "-fno-semantic-interposition",
            "-fno-lifetime-dse",
            "-fdiagnostics-color",
            "-funwind-tables",
            "-fno-common",
        ] {
            assert!(codegen(arg));
            assert!(!codegen(&format!("{arg}=other")));
        }
        assert!(!codegen("-w"));
    }
}
