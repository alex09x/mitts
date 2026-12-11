/*
 * Mitts Link — Link-line input and archive group traversal
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::{InputEntry, InputPlan, Inputs, SymbolRequirements};
use crate::archive::{Archive, Directory};
use crate::bytes::Result;
use crate::input_file::{prepare_objects, Input, InputFile, MemberPool, PreparedObject};
use crate::object::Object;
use crate::shared::Library;

#[derive(Default)]
struct FileState<'a> {
    loaded: bool,
    archive_names_read: bool,
    members: BTreeSet<usize>,
    library: Option<Library<'a>>,
}

struct GroupFile<'a, 'b> {
    input: Input<'a>,
    archive: Option<Archive<'b>>,
    state: FileState<'a>,
}

impl<'a> Inputs<'a> {
    pub fn select(
        plan: &'a InputPlan,
        entry: Option<&'a [u8]>,
        allow_shared: bool,
        record_names: bool,
        keep_rustc: bool,
    ) -> Result<Self> {
        std::thread::scope(|scope| {
            Self::select_with_pool(
                plan,
                entry,
                allow_shared,
                record_names,
                keep_rustc,
                &mut MemberPool::new(scope),
            )
        })
    }

    fn select_with_pool(
        plan: &'a InputPlan,
        entry: Option<&'a [u8]>,
        allow_shared: bool,
        record_names: bool,
        keep_rustc: bool,
        pool: &mut MemberPool<'_, '_, 'a>,
    ) -> Result<Self> {
        let mut result = Self {
            objects: Vec::new(),
            names: Vec::new(),
            standalone: Vec::new(),
            libraries: Vec::new(),
            requirements: SymbolRequirements::new(entry),
            protected_names: record_names.then(Default::default),
            keep_rustc,
            allow_shared,
            machine: plan.machine,
            chosen_groups: HashSet::new(),
        };
        let mut prepared = prepare_objects(&plan.files, keep_rustc, &mut pool.budget);
        for entry in &plan.entries {
            match entry {
                InputEntry::File(index) => {
                    let file = &plan.files[*index];
                    let mut input = open_in_order(file, *index, keep_rustc, &mut prepared)
                        .map_err(|error| input_error(file, error))?;
                    result.select_file(
                        file,
                        *index,
                        &mut input,
                        None,
                        &mut FileState::default(),
                        pool,
                    )?;
                }
                InputEntry::Group(entries) => {
                    result.select_group(plan, entries, pool, &mut prepared)?
                }
            }
        }
        Ok(result)
    }

    fn select_group(
        &mut self,
        plan: &'a InputPlan,
        entries: &[InputEntry],
        pool: &mut MemberPool<'_, '_, 'a>,
        prepared: &mut BTreeMap<usize, PreparedObject<'a>>,
    ) -> Result<()> {
        let mut indices = Vec::new();
        collect_indices(entries, &mut indices);
        let mut inputs = Vec::with_capacity(indices.len());
        let mut directories = Vec::with_capacity(indices.len());
        for &index in &indices {
            let file = &plan.files[index];
            let mut input = open_in_order(file, index, self.keep_rustc, prepared)
                .map_err(|error| input_error(file, error))?;
            let directory = if let Input::Archive(source) = &mut input {
                let directory =
                    Directory::read(source).map_err(|error| input_error(file, error))?;
                source.release().map_err(|error| input_error(file, error))?;
                Some(directory)
            } else {
                None
            };
            inputs.push(input);
            directories.push(directory);
        }
        let mut files = inputs
            .into_iter()
            .zip(&directories)
            .zip(&indices)
            .map(|((input, directory), &index)| {
                let archive = directory
                    .as_ref()
                    .map(|directory| directory.index(self.requirements.hashes()))
                    .transpose()
                    .map_err(|error| input_error(&plan.files[index], error))?;
                Ok(GroupFile {
                    input,
                    archive,
                    state: FileState::default(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        self.scan_group(plan, entries, &indices, &mut files, pool)
    }

    fn scan_group(
        &mut self,
        plan: &'a InputPlan,
        entries: &[InputEntry],
        indices: &[usize],
        files: &mut [GroupFile<'a, '_>],
        pool: &mut MemberPool<'_, '_, 'a>,
    ) -> Result<()> {
        loop {
            let count = self.objects.len() + self.libraries.len();
            for entry in entries {
                match entry {
                    InputEntry::File(index) => {
                        let position = indices.binary_search(index).expect("group input prepared");
                        let file = &mut files[position];
                        self.select_file(
                            &plan.files[*index],
                            *index,
                            &mut file.input,
                            file.archive.as_ref(),
                            &mut file.state,
                            pool,
                        )?;
                    }
                    InputEntry::Group(entries) => {
                        self.scan_group(plan, entries, indices, files, pool)?;
                    }
                }
            }
            if count == self.objects.len() + self.libraries.len() {
                return Ok(());
            }
        }
    }

    fn select_file(
        &mut self,
        input: &'a InputFile,
        file_index: usize,
        opened: &mut Input<'a>,
        indexed: Option<&Archive<'_>>,
        state: &mut FileState<'a>,
        pool: &mut MemberPool<'_, '_, 'a>,
    ) -> Result<()> {
        if state.loaded {
            return Ok(());
        }
        let name = input.path.to_string_lossy();
        let context = |error| format!("{name}: {error}");
        match opened {
            Input::Prepared(object) => {
                let object = object
                    .take()
                    .expect("prepared direct object not yet included");
                self.include(name.to_string(), object, Some(file_index), None)
                    .map_err(context)?;
            }
            Input::Object(bytes) if Library::is_shared_object(bytes) => {
                if input.mode.static_only {
                    return Err(context("attempted static link of a shared library".into()));
                }
                if state.library.is_none() {
                    let library = Library::parse(
                        bytes,
                        input.path.as_os_str().as_encoded_bytes(),
                        self.requirements.hashes(),
                        self.machine,
                    )
                    .map_err(context)?;
                    if let Some(names) = &mut self.protected_names {
                        for symbol in &library.exports {
                            names.observe(symbol.name);
                        }
                        for symbol in &library.undefined {
                            names.observe(symbol.name);
                        }
                    }
                    state.library = Some(library);
                }
                let library = state.library.as_ref().expect("shared library parsed");
                if input.mode.as_needed
                    && !self.requirements.needs_library(library, &self.libraries)
                {
                    return Ok(());
                }
                if !self.allow_shared {
                    return Err(context(
                        "shared libraries require -pie and --dynamic-linker, or -shared".into(),
                    ));
                }
                self.include_library(state.library.take().expect("shared library parsed"));
            }
            Input::Object(bytes) => {
                let object =
                    Object::parse_with_metadata(bytes, self.keep_rustc).map_err(context)?;
                self.include(name.to_string(), object, Some(file_index), None)
                    .map_err(context)?;
            }
            Input::SelectedObject(selected) => {
                let object = selected.parse().map_err(context)?;
                self.include(name.to_string(), object, Some(file_index), None)
                    .map_err(context)?;
            }
            Input::Archive(source) => {
                let directory;
                let archive;
                let indexed = if let Some(indexed) = indexed {
                    indexed
                } else {
                    directory = Directory::read(source).map_err(context)?;
                    archive = directory
                        .index(self.requirements.hashes())
                        .map_err(context)?;
                    &archive
                };
                if !state.archive_names_read {
                    if let Some(names) = &mut self.protected_names {
                        for symbol in &indexed.index {
                            names.observe(symbol.name.bytes);
                        }
                    }
                    state.archive_names_read = true;
                }
                self.extract(&name, input, source, indexed, &mut state.members, pool)
                    .map_err(context)?;
                return source.release().map_err(context);
            }
        }
        state.loaded = true;
        Ok(())
    }

    fn include_library(&mut self, library: Library<'a>) {
        if self
            .libraries
            .iter()
            .any(|previous| previous.soname == library.soname)
        {
            return;
        }
        self.requirements.satisfy_with(&library);
        self.libraries.push(library);
        let last = self
            .libraries
            .last()
            .expect("just added the shared library");
        for reference in &last.undefined {
            if !reference.weak && reference.version.is_none() {
                self.requirements
                    .require_from_library(reference.name, &self.libraries);
            }
        }
    }
}

fn open_in_order<'a>(
    file: &'a InputFile,
    index: usize,
    keep_rustc: bool,
    prepared: &mut BTreeMap<usize, PreparedObject<'a>>,
) -> Result<Input<'a>> {
    if let Some(object) = prepared.remove(&index) {
        return object.open(file, keep_rustc);
    }
    file.open(keep_rustc)
}

fn collect_indices(entries: &[InputEntry], indices: &mut Vec<usize>) {
    for entry in entries {
        match entry {
            InputEntry::File(index) => indices.push(*index),
            InputEntry::Group(entries) => collect_indices(entries, indices),
        }
    }
}

fn input_error(file: &InputFile, error: String) -> String {
    format!("{}: {error}", file.path.display())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::fs;

    use super::{open_in_order, prepare_objects, Input, InputFile};

    #[test]
    fn ordered_open_uses_scheduled_shared_elf_unless_replaced() {
        if std::thread::available_parallelism().map_or(true, |count| count.get() < 2) {
            return;
        }
        let directory =
            std::env::temp_dir().join(format!("mitts-link-prepared-shared-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let files = ["libfirst.so.1", "libsecond.so.1"]
            .map(|name| InputFile::new(directory.join(name), Default::default()));
        let mut elf = vec![0; 320 * 1024];
        elf[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        elf[16..20].copy_from_slice(&[3, 0, 62, 0]);
        for input in &files {
            fs::write(&input.path, &elf).unwrap();
        }
        let mut archive_budget = 0;
        let mut prepared = prepare_objects(&files, false, &mut archive_budget);
        assert_eq!(prepared.len(), files.len());
        let unchanged = open_in_order(&files[0], 0, false, &mut prepared).unwrap();
        assert!(matches!(unchanged, Input::Object(bytes) if bytes == elf));
        assert!(!files[0].has_buffered_contents());

        elf[24] = 1;
        let replacement = directory.join("replacement");
        fs::write(&replacement, &elf).unwrap();
        fs::rename(&replacement, &files[1].path).unwrap();
        let replaced = open_in_order(&files[1], 1, false, &mut prepared).unwrap();
        fs::remove_dir_all(directory).unwrap();
        assert!(matches!(replaced, Input::Object(bytes) if bytes == elf));
        assert!(files[1].has_buffered_contents());
    }
}
