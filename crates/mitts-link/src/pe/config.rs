/*
 * Mitts Link — PE image configuration
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

pub struct ImageConfig<'a> {
    pub gc_sections: bool,
    pub forced: &'a [Vec<u8>],
    pub dll: Option<&'a super::exports::Table>,
    pub aliases: &'a super::aliases::Aliases,
    pub merges: &'a [super::merge::Rule],
    pub debug: bool,
    pub resources: &'a [Vec<u8>],
    pub manifest: Option<&'a [u8]>,
    pub pdb: Option<PdbOutput<'a>>,
}

pub struct PdbOutput<'a> {
    pub path: &'a [u8],
    pub sources: &'a [super::pdb_source::Source],
    pub result: &'a std::cell::RefCell<Option<Vec<u8>>>,
}
