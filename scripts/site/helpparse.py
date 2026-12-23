# Mitts Build — a Rust-first build system with a machine-wide, content-addressed artifact cache
# Copyright (c) 2026 Alexander Panasenko
#
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Read a command's options from `mitts <command> --help` (clap output)."""
import re
import subprocess

OPT = re.compile(r"^  (?:(-\w), |    )(--[\w-]+)((?:\.\.\.)|(?:\[=<[^>]+>\])|(?: <[^>]+>(?:\.\.\.)?))?(?:\s{2,}(\S.*))?$")
SHORT_ONLY = re.compile(r"^  (-\w)( <[^>]+>(?:\.\.\.)?)?(?:\s{2,}(\S.*))?$")


def run_help(binary, command):
    return subprocess.run([binary, *command.split(), "--help"], capture_output=True, text=True, check=True).stdout


def commands(binary, parent=""):
    """Walk clap's command tree, including cmake build and report subcommands."""
    text = run_help(binary, parent)
    if "\nCommands:\n" in text:
        listing = text.split("\nCommands:\n", 1)[1].split("\n\n", 1)[0]
        for name in re.findall(r"^  ([a-z][\w-]*) +", listing, re.M):
            if name != "help":
                command = (parent + " " + name).strip()
                yield command
                yield from commands(binary, command)


def parse(text):
    """Return (summary, usage, options, trailer). An option is a dict(short, long, value, text)."""
    lines = text.rstrip("\n").split("\n")
    summary = lines[0]
    usage = next((l[7:] for l in lines if l.startswith("Usage: ")), "")
    opts, cur, section, trailer = [], None, None, []
    for l in lines[1:]:
        if l in ("Options:", "Arguments:"):
            section, cur = l[:-1], None
            continue
        if section == "Options":
            m = OPT.match(l)
            if m:
                cur = {"short": m.group(1), "long": m.group(2), "value": (m.group(3) or "").strip(),
                       "text": (m.group(4) or "").strip()}
                opts.append(cur)
                continue
            m = SHORT_ONLY.match(l)
            if m:
                # A flag with no long name, such as `-Z <FLAG>`: shown under its short name.
                cur = {"short": None, "long": m.group(1), "value": (m.group(2) or "").strip(),
                       "text": (m.group(3) or "").strip()}
                opts.append(cur)
                continue
            if l.startswith("      ") and cur is not None and l.strip():
                cur["text"] = (cur["text"] + " " + l.strip()).strip()
                continue
            if not l.strip():
                continue
            section, cur = "tail", None
        if section == "tail" and l.strip():
            trailer.append(l.strip())
    return summary, usage, opts, trailer
