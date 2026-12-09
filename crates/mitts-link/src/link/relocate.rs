/*
 * Mitts Link — AMD64 relocation application
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{label, relocation_section, LinkSymbols, LinkTarget, RelocationSection};
use crate::bytes::{index, range, Result};
use crate::gc::LiveSections;
use crate::got::{Got, SlotKind, GOTPCREL, GOTPCRELX, REX_GOTPCRELX};
use crate::image::Image;
use crate::imports::Imports;
use crate::object::Relocation;
use crate::pie::Pie;
use crate::tls::{DTPOFF32, DTPOFF64, GOTTPOFF, TLSGD, TLSLD, TPOFF32};
use crate::unwind::Unwind;
use crate::workers::parallel;

pub(super) struct Relocations<'a, 'b> {
    pub(super) symbols: &'b LinkSymbols<'a, 'b>,
    pub(super) got: &'b Got<'a>,
    pub(super) imports: &'b Imports,
    pub(super) names: &'b [String],
    pub(super) live: Option<&'b LiveSections>,
    pub(super) unwind: Option<&'b Unwind>,
    pub(super) workload: usize,
}

struct Write {
    oid: usize,
    offset: usize,
    width: usize,
    word: u64,
    loader: LoaderWrite,
}

enum LoaderWrite {
    None,
    Fixed(u64),
    Relative(u64),
    Imported(u64, u32),
}

struct Batch {
    writes: Vec<Write>,
    failed: Option<(usize, usize)>,
}

struct BatchRange {
    first: (usize, usize),
    last: (usize, usize),
    count: usize,
}

const BATCH_SIZE: usize = 2048;

fn batch_ranges(
    relocations_per_object: impl Iterator<Item = usize>,
    count: usize,
) -> Option<Vec<BatchRange>> {
    let mut indices = relocations_per_object
        .enumerate()
        .flat_map(|(oid, length)| (0..length).map(move |index| (oid, index)));
    let mut jobs = Vec::new();
    jobs.try_reserve_exact(count.div_ceil(BATCH_SIZE)).ok()?;
    let mut remaining = count;
    // Consecutive small objects share a batch so job bookkeeping stays bounded.
    while remaining != 0 {
        let count = remaining.min(BATCH_SIZE);
        let first = indices.next()?;
        let last = if count == 1 {
            first
        } else {
            indices.nth(count - 2)?
        };
        jobs.push(BatchRange { first, last, count });
        remaining -= count;
    }
    Some(jobs)
}

impl Relocations<'_, '_> {
    pub(super) fn apply(&self, image: &mut Image, mut pie: Option<&mut Pie<'_>>) -> Result<()> {
        let dynamic = pie.is_some();
        if let Some(batches) = self.prepare_batches(image, dynamic) {
            return self.apply_batches(image, pie, batches);
        }

        for (oid, object) in self.symbols.objects.iter().enumerate() {
            let context = |error| format!("{}: {error}", self.names[oid]);
            for table in object.relocations.tables() {
                let Some(section) = self.section(oid, table.section) else {
                    continue;
                };
                for relocation in table.iter() {
                    if let Some(write) = self
                        .prepare(image, oid, &relocation, section, dynamic)
                        .map_err(context)?
                    {
                        write.apply(image, pie.as_deref_mut()).map_err(context)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn apply_batches(
        &self,
        image: &mut Image,
        mut pie: Option<&mut Pie<'_>>,
        batches: impl IntoIterator<Item = Batch>,
    ) -> Result<()> {
        for batch in batches {
            for write in batch.writes {
                let name = &self.names[write.oid];
                write
                    .apply(image, pie.as_deref_mut())
                    .map_err(|error| format!("{name}: {error}"))?;
            }
            if let Some((oid, index)) = batch.failed {
                let relocation = self.symbols.objects[oid]
                    .relocations
                    .get(index)
                    .ok_or("missing relocation during ordered replay")?;
                let retry = self
                    .section(oid, relocation.section)
                    .map(|section| self.prepare(image, oid, &relocation, section, pie.is_some()));
                let error = match retry {
                    Some(Err(error)) => error,
                    _ => "relocation preparation changed during ordered replay".into(),
                };
                return Err(format!("{}: {error}", self.names[oid]));
            }
        }
        Ok(())
    }

    fn prepare_batches(&self, image: &Image, dynamic: bool) -> Option<Vec<Batch>> {
        const MIN_STATIC_RELOCATIONS: usize = 48 * 1024;
        const MIN_DYNAMIC_RELOCATIONS: usize = 16 * 1024;
        const MAX_PREPARED_BYTES: usize = 16 * 1024 * 1024;
        const BATCH_OVERHEAD_BYTES: usize = 256;
        let objects = self.symbols.objects;
        let count = objects.iter().try_fold(0usize, |count, object| {
            count.checked_add(object.relocations.len())
        })?;
        let job_count = count.div_ceil(BATCH_SIZE);
        let bytes = count
            .checked_mul(size_of::<Write>())?
            .checked_add(job_count.checked_mul(BATCH_OVERHEAD_BYTES)?)?;
        let minimum = if dynamic {
            MIN_DYNAMIC_RELOCATIONS
        } else {
            MIN_STATIC_RELOCATIONS
        };
        if self.workload < minimum
            || bytes > MAX_PREPARED_BYTES
            || std::thread::available_parallelism().map_or(true, |count| count.get() < 2)
        {
            return None;
        }
        let jobs = batch_ranges(objects.iter().map(|object| object.relocations.len()), count)?;
        parallel(
            jobs.len(),
            |job| jobs[job].count,
            |job| self.prepare_batch(image, dynamic, &jobs[job]),
        )
    }

    fn prepare_batch(&self, image: &Image, dynamic: bool, job: &BatchRange) -> Option<Batch> {
        let mut writes = Vec::new();
        let (first_object, first_relocation) = job.first;
        let (last_object, last_relocation) = job.last;
        for oid in first_object..=last_object {
            let relocations = &self.symbols.objects[oid].relocations;
            let start = if oid == first_object {
                first_relocation
            } else {
                0
            };
            let end = if oid == last_object {
                last_relocation + 1
            } else {
                relocations.len()
            };
            for table in relocations.range(start..end) {
                let Some(section) = self.section(oid, table.section) else {
                    continue;
                };
                for (index, relocation) in table.iter().enumerate() {
                    match self.prepare(image, oid, &relocation, section, dynamic) {
                        Ok(Some(write)) => {
                            if writes.len() == writes.capacity() {
                                // Dead and no-op relocations do not need a write slot.
                                let growth =
                                    writes.capacity().max(64).min(job.count - writes.len());
                                writes.try_reserve_exact(growth).ok()?;
                            }
                            writes.push(write);
                        }
                        Ok(None) => {}
                        Err(_) => {
                            return Some(Batch {
                                writes,
                                failed: Some((oid, table.first() + index)),
                            });
                        }
                    }
                }
            }
        }
        Some(Batch {
            writes,
            failed: None,
        })
    }

    pub(super) fn section(&self, oid: usize, section: usize) -> Option<RelocationSection<'_>> {
        relocation_section(
            self.live,
            self.unwind,
            oid,
            &self.symbols.objects[oid],
            section,
        )
    }

    fn prepare(
        &self,
        image: &Image,
        oid: usize,
        relocation: &Relocation,
        section: RelocationSection<'_>,
        dynamic: bool,
    ) -> Result<Option<Write>> {
        if relocation.kind == 0 || !section.keeps(relocation.offset) {
            return Ok(None);
        }
        self.prepare_live(image, oid, relocation, dynamic).map(Some)
    }

    fn prepare_live(
        &self,
        image: &Image,
        oid: usize,
        r: &Relocation,
        dynamic: bool,
    ) -> Result<Write> {
        let Self {
            symbols,
            got,
            imports,
            ..
        } = self;
        let width = relocation_width(r.kind)?;
        let input = &symbols.objects[oid];
        let section = &input.sections[r.section];
        let name = section.name;
        let offset = index(r.offset)?;
        let placement =
            image.sections[oid][r.section].ok_or("relocation target was not laid out")?;
        range(offset, width, index(placement.size)?)
            .map_err(|_| format!("relocation outside section {}", label(name)))?;
        let output_offset = placement
            .offset
            .ok_or("relocation into a zero-filled section")?
            + offset;
        let p = placement.address + r.offset;
        let symbol = &input.symbols[r.symbol];
        let target = symbols.target_for(oid, r.symbol, r.kind, r.section)?;
        if dynamic && matches!(r.kind, 1 | 10 | 11) {
            if let LinkTarget::WeakUndefined(name) = target {
                if imports.has_runtime_weak(name) {
                    return Err(format!(
                        "relocation {} cannot represent runtime weak symbol {} at this site",
                        r.kind,
                        label(name)
                    ));
                }
            }
        }
        let s = if let Some(kind) = SlotKind::for_relocation(r.kind) {
            got.slot_address(image, kind, target)?
        } else if let LinkTarget::External(binding) = target {
            match r.kind {
                1 => 0,
                4 => imports.plt_address(image, binding)?,
                _ => {
                    return Err(format!(
                        "relocation {} cannot directly reference imported {}",
                        r.kind,
                        label(symbol.name)
                    ))
                }
            }
        } else {
            match r.kind {
                TPOFF32 => target.thread_offset(image, symbols.objects)? as u64,
                DTPOFF32 | DTPOFF64 => target.tls_offset(image, symbols.objects)?,
                _ => target.address(image, symbols.objects)?,
            }
        };
        let value = s.wrapping_add_signed(r.addend);
        let displacement = value.wrapping_sub(p);
        let loader = if dynamic {
            if let LinkTarget::External(binding) = target {
                if r.kind == 1 {
                    if !image.loader_writable(output_offset, width) {
                        return Err("PIE imported address requires a writable load segment".into());
                    }
                    LoaderWrite::Imported(p, imports.symbol_index(binding)?)
                } else {
                    LoaderWrite::Fixed(p)
                }
            } else if pie_fixup(r.kind, target.image_relative(symbols.objects))? {
                if !image.loader_writable(output_offset, width) {
                    return Err("PIE absolute address requires a writable load segment".into());
                }
                LoaderWrite::Relative(p)
            } else {
                LoaderWrite::Fixed(p)
            }
        } else {
            LoaderWrite::None
        };
        let overflow = || format!("relocation {} for {} overflows", r.kind, label(symbol.name));
        let word = match r.kind {
            1 | DTPOFF64 => value,
            24 => displacement,
            2 | 4 | GOTPCREL | GOTPCRELX | REX_GOTPCRELX | GOTTPOFF | TLSGD | TLSLD => {
                i32::try_from(displacement as i64).map_err(|_| overflow())? as u64
            }
            10 => u64::from(u32::try_from(value).map_err(|_| overflow())?),
            11 | TPOFF32 | DTPOFF32 => i32::try_from(value as i64).map_err(|_| overflow())? as u64,
            _ => unreachable!(),
        };
        Ok(Write {
            oid,
            offset: output_offset,
            width,
            word,
            loader,
        })
    }
}

impl Write {
    fn apply(self, image: &mut Image, pie: Option<&mut Pie<'_>>) -> Result<()> {
        if let Some(pie) = pie {
            match self.loader {
                LoaderWrite::None => {}
                LoaderWrite::Fixed(address) => pie.fixed_write(address, self.width),
                LoaderWrite::Relative(address) => pie.relative(address, self.word)?,
                LoaderWrite::Imported(address, symbol) => {
                    pie.import(address, symbol, 1, self.word)?
                }
            }
        }
        let dest = &mut image.bytes[self.offset..self.offset + self.width];
        dest.copy_from_slice(&self.word.to_le_bytes()[..self.width]);
        Ok(())
    }
}

fn pie_fixup(kind: u32, relative: bool) -> Result<bool> {
    match (kind, relative) {
        (1, true) => Ok(true),
        (10 | 11, true) => {
            Err("PIE cannot use a 32-bit absolute address of an image symbol".into())
        }
        (2 | 4 | 24, false) => Err("PIE PC-relative relocation requires an image symbol".into()),
        _ => Ok(false),
    }
}

pub fn relocation_width(kind: u32) -> Result<usize> {
    match kind {
        1 | 24 | DTPOFF64 => Ok(8),
        2 | 4 | 10 | 11 | GOTPCREL | GOTPCRELX | REX_GOTPCRELX | GOTTPOFF | TLSGD | TLSLD
        | TPOFF32 | DTPOFF32 => Ok(4),
        _ => Err(format!("unsupported x86-64 relocation type {kind}")),
    }
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests;
