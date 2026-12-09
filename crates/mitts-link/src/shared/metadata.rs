/*
 * Mitts Link — Program-header metadata for ELF shared libraries
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::BTreeMap;
use std::ops::Range;

use crate::bytes::{index, range, string, u16_at, u32_at, u64_at, Result};

pub struct Metadata<'a> {
    pub names: &'a [u8],
    pub symbols: &'a [[u8; 24]],
    pub soname: &'a [u8],
    pub needed: Vec<&'a [u8]>,
    pub versions: &'a [[u8; 2]],
    pub verdef: Option<(&'a [u8], usize)>,
    pub verneed: Option<(&'a [u8], usize)>,
}

struct Load {
    start: u64,
    file: Range<usize>,
}

struct File<'a> {
    bytes: &'a [u8],
    loads: Vec<Load>,
    dynamic: Range<usize>,
}

impl<'a> Metadata<'a> {
    pub fn read(bytes: &'a [u8], path: &'a [u8]) -> Result<Self> {
        let file = File::parse(bytes)?;
        let (tags, needed) = file.tags()?;
        if tags
            .get(&0x6fff_fffb)
            .is_some_and(|flags| flags & 0x0800_0000 != 0)
        {
            return Err("cannot link a PIE as a shared library".into());
        }
        let names = file.at(required(&tags, 5)?, index(required(&tags, 10)?)?)?;
        let needed = needed
            .into_iter()
            .map(|offset| {
                let offset =
                    u32::try_from(offset).map_err(|_| "DT_NEEDED string offset overflows")?;
                string(names, offset)
            })
            .collect::<Result<_>>()?;
        let soname = if let Some(&offset) = tags.get(&14) {
            let offset = u32::try_from(offset).map_err(|_| "DT_SONAME string offset overflows")?;
            let name = string(names, offset)?;
            if name.is_empty() {
                return Err("empty DT_SONAME".into());
            }
            name
        } else {
            path
        };
        if required(&tags, 11)? != 24 {
            return Err("invalid DT_SYMENT in shared library".into());
        }
        let symtab = required(&tags, 6)?;
        let count = if let Some(&addr) = tags.get(&4) {
            let header = file.at(addr, 8)?;
            let buckets = u32_at(header, 0)? as usize;
            let chains = u32_at(header, 4)? as usize;
            let words = buckets
                .checked_add(chains)
                .and_then(|count| count.checked_mul(4))
                .and_then(|size| size.checked_add(8))
                .ok_or("ELF hash size overflows")?;
            file.at(addr, words)?;
            chains
        } else {
            match file.gnu_symbol_count(required(&tags, 0x6fff_fef5)?)? {
                Some(count) => count,
                None if symtab.checked_add(24) == tags.get(&5).copied()
                    && file.at(symtab, 24)? == [0; 24] =>
                {
                    1
                }
                None => file.section_symbol_count(symtab)?,
            }
        };
        if count == 0 {
            return Err("shared-library dynamic symbol table has no null entry".into());
        }
        let size = count
            .checked_mul(24)
            .ok_or("dynamic symbol table size overflows")?;
        let (symbols, _) = file.at(symtab, size)?.as_chunks::<24>();
        let versions = if let Some(&addr) = tags.get(&0x6fff_fff0) {
            file.at(addr, count * 2)?.as_chunks::<2>().0
        } else {
            &[]
        };
        let verdef = file.version_table(&tags, 0x6fff_fffc, 0x6fff_fffd)?;
        let verneed = file.version_table(&tags, 0x6fff_fffe, 0x6fff_ffff)?;
        Ok(Self {
            names,
            symbols,
            soname,
            needed,
            versions,
            verdef,
            verneed,
        })
    }
}

impl<'a> File<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let offset = index(u64_at(bytes, 32)?)?;
        let count = usize::from(u16_at(bytes, 56)?);
        if count == 0 || u16_at(bytes, 54)? != 56 {
            return Err("unsupported shared-library program header table".into());
        }
        let (headers, _) = bytes[range(offset, count * 56, bytes.len())?].as_chunks::<56>();
        let mut loads = Vec::new();
        let mut dynamic = None;
        for header in headers {
            let kind = u32_at(header, 0)?;
            if !matches!(kind, 1 | 2) {
                continue;
            }
            let file = range(
                index(u64_at(header, 8)?)?,
                index(u64_at(header, 32)?)?,
                bytes.len(),
            )?;
            let start = u64_at(header, 16)?;
            if kind == 1 {
                if u64_at(header, 40)? < file.len() as u64
                    || start.checked_add(file.len() as u64).is_none()
                {
                    return Err("invalid file-backed shared-library load segment".into());
                }
                loads.push(Load { start, file });
            } else if dynamic.replace(Load { start, file }).is_some() {
                return Err("multiple PT_DYNAMIC entries".into());
            }
        }
        let dynamic = dynamic.ok_or("missing PT_DYNAMIC")?;
        let file = Self {
            bytes,
            loads,
            dynamic: dynamic.file,
        };
        let mapped = file.mapped_file_range(dynamic.start, file.dynamic.len())?;
        if mapped != file.dynamic {
            return Err("shared-library PT_DYNAMIC disagrees with its load segment".into());
        }
        Ok(file)
    }

    fn tags(&self) -> Result<(BTreeMap<u64, u64>, Vec<u64>)> {
        let (entries, extra) = self.bytes[self.dynamic.clone()].as_chunks::<16>();
        if !extra.is_empty() {
            return Err("invalid ELF dynamic table".into());
        }
        let mut tags = BTreeMap::new();
        let mut needed = Vec::new();
        for entry in entries {
            let kind = u64_at(entry, 0)?;
            if kind == 0 {
                return Ok((tags, needed));
            }
            if kind == 1 {
                needed.push(u64_at(entry, 8)?);
            }
            if matches!(
                kind,
                4 | 5 | 6 | 10 | 11 | 14 | 0x6fff_fef5 | 0x6fff_fff0 | 0x6fff_fffb..=0x6fff_ffff
            ) && tags.insert(kind, u64_at(entry, 8)?).is_some()
            {
                return Err(format!("repeated ELF dynamic tag {kind:#x}"));
            }
        }
        Err("shared-library dynamic table has no DT_NULL".into())
    }

    fn mapped_file_range(&self, address: u64, size: usize) -> Result<Range<usize>> {
        for load in &self.loads {
            let Some(delta) = address.checked_sub(load.start) else {
                continue;
            };
            if let Ok(delta) = index(delta) {
                if let Ok(part) = range(delta, size, load.file.len()) {
                    return Ok(load.file.start + part.start..load.file.start + part.end);
                }
            }
        }
        Err("shared-library dynamic address is outside file-backed data".into())
    }

    fn at(&self, address: u64, size: usize) -> Result<&'a [u8]> {
        Ok(&self.bytes[self.mapped_file_range(address, size)?])
    }

    fn tail(&self, address: u64) -> Result<&'a [u8]> {
        for load in &self.loads {
            let Some(delta) = address.checked_sub(load.start) else {
                continue;
            };
            if let Ok(delta) = index(delta) {
                if delta < load.file.len() {
                    return Ok(&self.bytes[load.file.start + delta..load.file.end]);
                }
            }
        }
        Err("shared-library table is outside file-backed data".into())
    }

    fn version_table(
        &self,
        tags: &BTreeMap<u64, u64>,
        address_tag: u64,
        count_tag: u64,
    ) -> Result<Option<(&'a [u8], usize)>> {
        match (tags.get(&address_tag), tags.get(&count_tag)) {
            (None, None) => Ok(None),
            (Some(&address), Some(&count)) if count != 0 => {
                Ok(Some((self.tail(address)?, index(count)?)))
            }
            _ => Err("invalid dynamic version table tags".into()),
        }
    }

    fn gnu_symbol_count(&self, address: u64) -> Result<Option<usize>> {
        let table = self.tail(address)?;
        let buckets = u32_at(table, 0)? as usize;
        let first = u32_at(table, 4)? as usize;
        let bloom = u32_at(table, 8)? as usize;
        if buckets == 0 || bloom == 0 {
            return Err("invalid GNU symbol hash table".into());
        }
        let start = bloom
            .checked_mul(8)
            .and_then(|size| size.checked_add(16))
            .ok_or("GNU symbol hash header overflows")?;
        let buckets_size = buckets
            .checked_mul(4)
            .ok_or("GNU hash bucket size overflows")?;
        let bucket_range = range(start, buckets_size, table.len())?;
        let bucket_end = bucket_range.end;
        let (buckets, _) = table[bucket_range].as_chunks::<4>();
        let mut last = 0;
        for bucket in buckets {
            let start = u32::from_le_bytes(*bucket) as usize;
            if start != 0 && start < first {
                return Err("invalid GNU hash symbol index".into());
            }
            last = last.max(start);
        }
        if last == 0 {
            // Without any hashed export, the first hashed symbol index does
            // not tell us how many undefined symbols follow the null entry.
            return Ok(None);
        }
        let chain = (last - first)
            .checked_mul(4)
            .and_then(|offset| offset.checked_add(bucket_end))
            .ok_or("GNU hash chain offset overflows")?;
        let words = table
            .get(chain..)
            .ok_or("GNU hash chain is outside the table")?
            .as_chunks::<4>()
            .0;
        let end = words
            .iter()
            .position(|word| u32::from_le_bytes(*word) & 1 != 0)
            .ok_or("GNU hash chain has no terminator")?;
        last.checked_add(end + 1)
            .map(Some)
            .ok_or_else(|| "GNU dynamic symbol count overflows".into())
    }

    fn section_symbol_count(&self, address: u64) -> Result<usize> {
        let missing = "empty GNU hash needs a section header or DT_HASH to count dynamic symbols";
        let start = index(u64_at(self.bytes, 40)?)?;
        if start == 0 || u16_at(self.bytes, 58)? != 64 {
            return Err(missing.into());
        }
        let mut count = usize::from(u16_at(self.bytes, 60)?);
        if count == 0 {
            count = index(u64_at(
                &self.bytes[range(start, 64, self.bytes.len())?],
                32,
            )?)?;
        }
        let bytes = count
            .checked_mul(64)
            .ok_or("ELF section table size overflows")?;
        let (headers, _) = self.bytes[range(start, bytes, self.bytes.len())?].as_chunks::<64>();
        let mut result = None;
        for header in headers {
            if u32_at(header, 4)? != 11 || u64_at(header, 16)? != address {
                continue;
            }
            let size = index(u64_at(header, 32)?)?;
            let file = self.mapped_file_range(address, size)?;
            if u64_at(header, 56)? != 24
                || !size.is_multiple_of(24)
                || file.start as u64 != u64_at(header, 24)?
                || result.replace(size / 24).is_some()
            {
                return Err("invalid or repeated dynamic symbol section".into());
            }
        }
        result.ok_or_else(|| missing.into())
    }
}

fn required(tags: &BTreeMap<u64, u64>, kind: u64) -> Result<u64> {
    tags.get(&kind)
        .copied()
        .ok_or_else(|| format!("missing ELF dynamic tag {kind:#x}"))
}
