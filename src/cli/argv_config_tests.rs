/*
 * Mitts Build — tests for command-line changes from Cargo configuration
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;

fn os(words: &[&str]) -> Vec<OsString> {
    words.iter().map(OsString::from).collect()
}

#[test]
fn the_subcommand_comes_after_global_options_and_their_values() {
    assert_eq!(subcommand_index(&os(&["mitts", "build"])), Some(1));
    assert_eq!(
        subcommand_index(&os(&["mitts", "--color", "never", "xtask"])),
        Some(3)
    );
    assert_eq!(
        subcommand_index(&os(&["mitts", "-Z", "x", "--timings=json", "b"])),
        Some(4)
    );
    assert_eq!(subcommand_index(&os(&["mitts", "--version"])), None);
    assert_eq!(
        subcommand_index(&os(&["mitts", "--config", "a.b=1", "build"])),
        Some(3)
    );
}

#[test]
fn global_options_before_the_subcommand_are_taken_one_word_each() {
    let args = os(&[
        "mitts",
        "-vq",
        "--color",
        "never",
        "--config",
        "a.b=1",
        "--locked",
        "-Z",
        "x",
        "--config=c=2",
        "build",
        "-v",
    ]);
    let at = subcommand_index(&args).unwrap();
    let (args, at, taken) = take_leading_globals(args, at);
    assert_eq!(
        args,
        os(&["mitts", "--color", "never", "-Z", "x", "build", "-v"])
    );
    assert_eq!(at, 5);
    assert_eq!(
        taken,
        os(&["-v", "-q", "--config", "a.b=1", "--locked", "--config=c=2"])
    );
    assert_eq!(all_config_values(&taken, &args, at), ["a.b=1", "c=2"]);
}

#[test]
fn leading_flags_go_to_commands_that_take_them_and_only_verbosity_repeats() {
    let args = os(&["mitts", "build", "-v", "--locked", "-q"]);
    let leading = os(&["-v", "-v", "--locked", "--frozen", "-q", "--config", "a=1"]);
    let takes = |id: &str| id != "frozen";
    assert_eq!(
        leading_for_command(leading, &args, 1, takes),
        os(&["-v", "-v", "--config", "a=1"])
    );
    let leading = os(&["--offline", "--offline", "--quiet"]);
    assert_eq!(
        leading_for_command(leading, &os(&["mitts", "gc"]), 1, |_| true),
        os(&["--offline", "--quiet"])
    );
}

#[test]
fn config_values_stop_at_the_double_dash() {
    let args = os(&[
        "mitts",
        "build",
        "--config",
        "a.b=1",
        "--config=c.d=2",
        "--",
        "--config",
        "x=1",
    ]);
    assert_eq!(config_values(&args, 2), ["a.b=1", "c.d=2"]);
}

#[test]
fn verbosity_flags_are_recognised_in_every_spelling() {
    let args = os(&["mitts", "build", "-vv"]);
    assert!(has_flag(&args, 2, &["-q", "--quiet", "-v", "--verbose"]));
    let args = os(&["mitts", "build", "-vq"]);
    assert!(has_flag(&args, 2, &["-q", "--quiet"]));
    let args = os(&["mitts", "build", "-j4"]);
    assert!(!has_flag(&args, 2, &["-q", "--quiet", "-v", "--verbose"]));
    let args = os(&["mitts", "run", "--", "-v"]);
    assert!(!has_flag(&args, 2, &["-q", "--quiet", "-v", "--verbose"]));
}

#[test]
fn builtin_commands_are_never_aliases() {
    assert!(is_builtin("build"));
    assert!(!is_builtin("b"));
    assert!(!is_builtin("xtask"));
}
