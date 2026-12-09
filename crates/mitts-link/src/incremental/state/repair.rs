/*
 * Mitts Link — Bounded state records for PC-relative relocation replay
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::incremental::repair::{Plan, Targets, MAX_PLANS, MAX_TARGETS, TARGET_BYTES};

use super::{push_size, reserve, OutputRange, Proof, Reader, Verified};

const PLAN_BYTES: usize = 72;

pub(super) fn encoded_bytes(plans: &[Plan]) -> Option<usize> {
    if plans.is_empty() {
        return Some(0);
    }
    plans.iter().try_fold(8usize, |size, plan| {
        size.checked_add(PLAN_BYTES)?
            .checked_add(plan.targets.len().checked_mul(TARGET_BYTES)?)
    })
}

pub(super) fn decoded_bytes(plans: &[Plan]) -> Option<usize> {
    plans
        .len()
        .checked_mul(size_of::<Plan>() + size_of::<OutputRange>() + size_of::<(usize, usize)>())
}

pub(super) fn output_bytes(files: &[Proof]) -> Option<usize> {
    files
        .iter()
        .filter_map(|file| file.shape.as_ref())
        .flat_map(|shape| &shape.repairs)
        .try_fold(0usize, |sum, plan| sum.checked_add(plan.extent))
}

pub(super) fn write(bytes: &mut Vec<u8>, plans: &[Plan]) -> Option<()> {
    if plans.is_empty() {
        return Some(());
    }
    push_size(bytes, plans.len());
    for plan in plans {
        push_size(bytes, plan.section);
        push_size(bytes, plan.output);
        push_size(bytes, plan.len);
        push_size(bytes, plan.extent);
        bytes.extend_from_slice(&plan.table_digest);
        push_size(bytes, plan.targets.len());
        plan.targets.write(bytes)?;
    }
    Some(())
}

pub(super) fn read(
    reader: &mut Reader<'_>,
    proof_len: usize,
    budget: &mut usize,
) -> Option<Vec<Plan>> {
    let count = reader.size()?;
    if !(1..=MAX_PLANS).contains(&count) || count > reader.0.len() / PLAN_BYTES {
        return None;
    }
    let mut plans = Vec::<Plan>::new();
    reserve(&mut plans, count, budget)?;
    for _ in 0..count {
        let section = reader.size()?;
        let output = reader.size()?;
        let len = reader.size()?;
        let extent = reader.size()?;
        let table_digest = reader.take()?;
        let count = reader.size()?;
        if len > extent
            || !(1..=MAX_TARGETS).contains(&count)
            || count > reader.0.len() / TARGET_BYTES
            || plans.last().is_some_and(|old| old.section >= section)
        {
            return None;
        }
        let start = proof_len.checked_sub(reader.0.len())?;
        reader.0 = reader.0.get(count.checked_mul(TARGET_BYTES)?..)?;
        let end = proof_len.checked_sub(reader.0.len())?;
        let targets = Targets::Encoded(start..end);
        plans.push(Plan {
            section,
            output,
            len,
            extent,
            table_digest,
            targets,
        });
    }
    Some(plans)
}

pub(super) fn validate(
    files: &[Proof],
    updates: &[Verified],
    outputs: &[OutputRange],
    image_len: usize,
    budget: &mut usize,
) -> Option<()> {
    let count = files.iter().try_fold(0usize, |sum, file| {
        sum.checked_add(file.shape.as_ref().map_or(0, |shape| shape.repairs.len()))
    })?;
    let mut areas = Vec::new();
    reserve(&mut areas, count, budget)?;
    for plan in files
        .iter()
        .filter_map(|file| file.shape.as_ref())
        .flat_map(|shape| &shape.repairs)
    {
        let area = plan.area()?;
        if area.end > image_len {
            return None;
        }
        areas.push(OutputRange::new(area.start, area.end)?);
    }
    areas.sort_unstable();
    if areas.windows(2).any(|pair| pair[0].end() > pair[1].start()) {
        return None;
    }
    let mut coverage = Vec::new();
    for (file, update) in files.iter().zip(updates) {
        if update.repairs.is_empty() {
            continue;
        }
        let shape = file.shape.as_ref()?;
        coverage.clear();
        if coverage.capacity() < shape.repairs.len() {
            reserve(&mut coverage, shape.repairs.len(), budget)?;
        }
        coverage.resize(shape.repairs.len(), (0usize, 0usize));
        for (patch, at) in file.patches.iter().zip(&shape.locations) {
            if let Ok(index) = shape
                .repairs
                .binary_search_by_key(&at.section, |plan| plan.section)
            {
                let plan = &shape.repairs[index];
                let end = at.offset.checked_add(patch.capacity())?;
                if patch.output != plan.output.checked_add(at.offset)?
                    || at.offset.checked_add(patch.len)? > plan.len
                    || end > plan.extent
                {
                    return None;
                }
                let (patches, extent) = &mut coverage[index];
                *patches += 1;
                *extent = (*extent).max(end);
            }
        }
        for (plan, &(patches, extent)) in shape.repairs.iter().zip(&coverage) {
            let area = plan.area()?;
            let first = outputs.partition_point(|range| range.end() <= area.start);
            let last = outputs.partition_point(|range| range.start() < area.end);
            if patches == 0
                || plan.extent != plan.len.max(extent)
                || last.checked_sub(first)? != patches
            {
                return None;
            }
        }
        for offset in update
            .repairs
            .iter()
            .flat_map(|update| update.original_words())
        {
            let offset = offset?;
            let end = offset.checked_add(4)?;
            let next = outputs.partition_point(|range| range.end() <= offset);
            if outputs.get(next).is_some_and(|range| range.start() < end) {
                return None;
            }
        }
    }
    Some(())
}
