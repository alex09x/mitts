// Mitts Build — S3 cache exchange and failure handling
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

//! A library whose package has a `links` field, like `rayon-core`, came from S3 and was then
//! compiled anyway: the restore wanted the record that only a local compile writes (issue 387).

use super::Server;

#[test]
fn a_library_with_links_is_reused_from_s3() {
    let server = Server::start();
    let tmp = tempfile::tempdir().unwrap();
    let build = |name: &str, mode: &str| {
        let deps = "rayon-core = \"=1.12.1\"\n";
        let log = [("MITTS_LOG_COMPILE", "1")];
        server.build_json_with(&tmp.path().join(name), mode, "team/links", "[]", &log, deps)
    };
    let compiled = "[mitts::compile] package=rayon-core target=rayon_core kind=lib";
    let writer = build("writer", "write-only");
    assert!(writer.contains(compiled), "{writer}");
    let reader = build("reader", "read-only");
    assert!(
        reader.contains("[mitts::s3] imported rayon-core"),
        "{reader}"
    );
    assert!(!reader.contains(compiled), "{reader}");
}
