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
            | "-msse"
            | "-msse2"
            | "-msse3"
            | "-mssse3"
            | "-msse4.1"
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
