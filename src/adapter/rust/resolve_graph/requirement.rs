/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Version requirements and the ranges of versions that are compatible with each other.

use semver::{Version, VersionReq};

pub(super) fn req_of(req: &str) -> VersionReq {
    let clean = req.trim().trim_matches('"');
    if clean.is_empty() || clean == "*" {
        VersionReq::STAR
    } else {
        VersionReq::parse(clean).unwrap_or(VersionReq::STAR)
    }
}

/// Versions with the same range must be one version, as with Cargo: those with the same major
/// number, or the same minor number below 1.0, or the same patch number below 0.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Range {
    Major(u64),
    Minor(u64),
    Patch(u64),
}

pub(super) fn range(version: &Version) -> Range {
    match (version.major, version.minor) {
        (0, 0) => Range::Patch(version.patch),
        (0, minor) => Range::Minor(minor),
        (major, _) => Range::Major(major),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_follow_cargo() {
        let of = |version: &str| range(&Version::parse(version).unwrap());
        assert_eq!(of("1.2.0"), of("1.9.9"));
        assert_ne!(of("1.2.0"), of("2.0.0"));
        assert_eq!(of("0.7.1"), of("0.7.3-rc.1"));
        assert_ne!(of("0.7.1"), of("0.8.0"));
        assert_ne!(of("0.0.1"), of("0.0.2"));
        assert_ne!(of("0.1.0"), of("1.0.0"));
    }

    #[test]
    fn an_empty_requirement_or_a_star_takes_every_release() {
        let is_taken = |req: &str, version: &str| {
            let version = Version::parse(version).unwrap();
            req_of(req).matches(&version)
        };
        assert!(is_taken("", "3.0.0") && is_taken("*", "0.1.0"));
        assert!(is_taken("0.3.0-alpha.4", "0.3.0") && !is_taken("0.3.0", "0.3.0-alpha.4"));
    }
}
