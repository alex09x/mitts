# Mitts Build — differential checks for CMake project configuration.
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0

import copy
import unittest

from cmake_diff import compare


class ComparisonTests(unittest.TestCase):
    def setUp(self):
        self.left = {
            "stage": "ok", "raw": "a",
            "default_commands": ["cc -DA=1 -DA=2 -c a.c"],
            "edges": {
                "a.o": ["C_COMPILER", "cc -DA=1 -DA=2 -c a.c", ["a.c", "| h", "|| gen"]],
                "lib.a": ["C_STATIC_LIBRARY_LINKER", "ar qc lib.a a.o", ["a.o"]],
                "app": ["C_EXECUTABLE_LINKER", "cc a.o -la -lb", ["a.o", "| lib.a"]],
            },
        }
        self.right = copy.deepcopy(self.left)
        self.right["raw"] = "b"
        for name, rule in zip(self.right["edges"], ["COMPILE_DEPFILE", "STATIC_ARCHIVE",
                                                     "LINK_DEPFILE"]):
            self.right["edges"][name][0] = rule

    def test_rule_names_only(self):
        result = compare(self.left, self.right)
        self.assertEqual(result["status"], "match")
        self.assertEqual(result["renamed_rules"], 3)
        self.assertFalse(result["same_bytes"])

    def test_ordered_flags_libraries_and_edge_types(self):
        edges = self.right["edges"]
        edges["a.o"][1] = "cc -DA=2 -DA=1 -c a.c"
        edges["app"][1] = "cc a.o -lb -la"
        edges["app"][2][1] = "|| lib.a"
        edges["lib.a"][0] = "COMPILE_DEPFILE"
        self.assertEqual(compare(self.left, self.right)["differences"], {
            "a.o": ["command"], "app": ["command", "inputs"], "lib.a": ["kind"]})

    def test_missing_and_extra(self):
        edges = self.right["edges"]
        edges["b.o"] = edges.pop("a.o")
        self.assertEqual(compare(self.left, self.right)["differences"],
                         {"a.o": ["missing"], "b.o": ["extra"]})

    def test_defaults_include_multiplicity(self):
        self.right["default_commands"] *= 2
        self.assertEqual(compare(self.left, self.right)["status"], "different")

    def test_failures_are_never_matches(self):
        fail = {"stage": "configure"}
        self.assertEqual(compare(fail, fail)["status"], "both-failed")
        self.assertEqual(compare(self.left, fail)["status"], "candidate-failed")
        self.assertEqual(compare(fail, self.left)["status"], "reference-failed")
        self.assertEqual(compare({"stage": "runner"}, fail)["status"], "runner-error")


if __name__ == "__main__":
    unittest.main()
