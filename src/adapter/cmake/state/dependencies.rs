// Mitts Build — shared dependency table and mapped edge ranges.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use memmap2::Mmap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

pub(super) type Pair = (String, String);

#[derive(Debug)]
pub(super) struct Table {
    pub files: Vec<Pair>,
    pub map: Mmap,
}

impl Table {
    pub fn width(&self) -> usize {
        if self.files.len() <= 65536 {
            2
        } else {
            4
        }
    }

    fn id(&self, offset: usize) -> usize {
        let bytes = &self.map[offset..];
        if self.width() == 2 {
            u16::from_le_bytes([bytes[0], bytes[1]]) as usize
        } else {
            u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize
        }
    }
}

#[derive(Debug)]
struct Range {
    table: Arc<Table>,
    start: usize,
    count: usize,
}

// Fresh compiles own their list. Loaded records point into one immutable
// ID array. Only callers needing a contiguous slice materialize that edge.
#[derive(Debug, Default)]
pub struct Dependencies {
    range: Option<Range>,
    owned: OnceLock<Vec<Pair>>,
}

impl Dependencies {
    pub(super) fn mapped(table: &Arc<Table>, offset: &mut usize, count: u32) -> Option<Self> {
        let start = *offset;
        let count = count as usize;
        let width = table.width();
        let end = start.checked_add(count.checked_mul(width)?)?;
        table.map.get(start..end)?;
        if (start..end)
            .step_by(width)
            .any(|i| table.id(i) >= table.files.len())
        {
            return None;
        }
        *offset = end;
        Some(Self {
            range: Some(Range {
                table: Arc::clone(table),
                start,
                count,
            }),
            owned: OnceLock::new(),
        })
    }

    pub fn len(&self) -> usize {
        match &self.range {
            Some(r) => r.count,
            None => self.owned.get().map_or(0, Vec::len),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(super) fn indexed(&self) -> Option<(&Table, impl Iterator<Item = usize> + '_)> {
        let r = self.range.as_ref()?;
        let width = r.table.width();
        Some((
            &r.table,
            (0..r.count).map(move |i| r.table.id(r.start + i * width)),
        ))
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &Pair> {
        (0..self.len()).map(|i| match &self.range {
            Some(r) => {
                let id = r.table.id(r.start + i * r.table.width());
                &r.table.files[id]
            }
            None => &self.owned.get().expect("nonempty owned dependencies")[i],
        })
    }

    #[cfg(test)]
    pub(super) fn is_mapped(&self) -> bool {
        self.range.is_some() && self.owned.get().is_none()
    }
}

impl Deref for Dependencies {
    type Target = [Pair];

    fn deref(&self) -> &Self::Target {
        self.owned.get_or_init(|| self.iter().cloned().collect())
    }
}

impl Clone for Dependencies {
    fn clone(&self) -> Self {
        match &self.range {
            Some(r) => Self {
                range: Some(Range {
                    table: Arc::clone(&r.table),
                    start: r.start,
                    count: r.count,
                }),
                owned: OnceLock::new(),
            },
            None => self.to_vec().into(),
        }
    }
}

impl PartialEq for Dependencies {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

impl Eq for Dependencies {}

impl From<Vec<Pair>> for Dependencies {
    fn from(items: Vec<Pair>) -> Self {
        Self {
            range: None,
            owned: OnceLock::from(items),
        }
    }
}

impl FromIterator<Pair> for Dependencies {
    fn from_iter<I: IntoIterator<Item = Pair>>(iter: I) -> Self {
        Vec::from_iter(iter).into()
    }
}

impl Serialize for Dependencies {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl<'de> Deserialize<'de> for Dependencies {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Vec::<Pair>::deserialize(d).map(Into::into)
    }
}
