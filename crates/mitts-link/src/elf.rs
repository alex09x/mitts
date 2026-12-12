/*
 * Mitts Build — ELF machine and ABI selection for Mitts Link
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ffi::OsStr;

use crate::bytes::{u16_at, u32_at, Result};

pub(crate) const AARCH64_TLSDESC: u32 = 1031;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u16)]
pub enum Machine {
    #[default]
    X86_64 = 62,
    AArch64 = 183,
    RiscV64 = 243,
}

impl Machine {
    pub fn from_emulation(name: &OsStr) -> Result<Self> {
        match name.to_str() {
            Some("elf_x86_64") => Ok(Self::X86_64),
            Some("aarch64linux" | "aarch64elf") => Ok(Self::AArch64),
            Some("elf64lriscv") => Ok(Self::RiscV64),
            _ => Err(format!(
                "unsupported ELF emulation {}",
                name.to_string_lossy()
            )),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::X86_64 => "x86-64",
            Self::AArch64 => "AArch64",
            Self::RiscV64 => "RISC-V 64",
        }
    }

    pub fn page_alignment(self) -> u64 {
        match self {
            Self::AArch64 => 64 * 1024,
            Self::X86_64 | Self::RiscV64 => 4096,
        }
    }

    pub fn matches(self, header: &[u8; 20]) -> bool {
        header[4] == 2 && header[5] == 1 && header[18..20] == (self as u16).to_le_bytes()
    }

    pub fn output_format(self) -> &'static str {
        match self {
            Self::X86_64 => "elf64-x86-64",
            Self::AArch64 => "elf64-littleaarch64",
            Self::RiscV64 => "elf64-littleriscv",
        }
    }

    pub fn pc_relative_word(self) -> u32 {
        match self {
            Self::X86_64 => 2,
            Self::AArch64 => 261,
            Self::RiscV64 => 57,
        }
    }

    pub fn pc_relative_double_word(self) -> Option<u32> {
        match self {
            Self::X86_64 => Some(24),
            Self::AArch64 => Some(260),
            Self::RiscV64 => None,
        }
    }

    pub fn frame_range_adjustment(self, kind: u32) -> bool {
        self == Self::RiscV64 && matches!(kind, 35 | 39) // R_RISCV_ADD32 or R_RISCV_SUB32
    }

    pub fn dynamic_relative(self) -> u32 {
        match self {
            Self::X86_64 => 8,
            Self::AArch64 => 1027,
            Self::RiscV64 => 3,
        }
    }

    pub fn dynamic_got(self) -> u32 {
        match self {
            Self::X86_64 => 6,
            Self::AArch64 => 1025,
            Self::RiscV64 => 2,
        }
    }

    pub fn absolute_64(self) -> u32 {
        match self {
            Self::X86_64 => 1,
            Self::AArch64 => 257,
            Self::RiscV64 => 2,
        }
    }

    pub fn tls_module(self) -> u32 {
        match self {
            Self::X86_64 => crate::tls::DTPMOD64,
            Self::AArch64 => 1028,
            Self::RiscV64 => 7,
        }
    }

    pub fn tls_dynamic_offset(self) -> u32 {
        match self {
            Self::X86_64 => crate::tls::DTPOFF64,
            Self::AArch64 => 1029,
            Self::RiscV64 => 9,
        }
    }

    pub fn tls_thread_offset(self) -> u32 {
        match self {
            Self::X86_64 => crate::tls::TPOFF64,
            Self::AArch64 => 1030,
            Self::RiscV64 => 11,
        }
    }

    pub fn adjust_tls_dynamic_offset(self, offset: u64) -> u64 {
        if self == Self::RiscV64 {
            // RISC-V's DTV addresses point 0x800 bytes into each TLS block.
            offset.wrapping_sub(0x800)
        } else {
            offset
        }
    }

    pub fn loader_write_size(self, kind: u32) -> u64 {
        if self == Self::AArch64 && kind == AARCH64_TLSDESC {
            16
        } else {
            8
        }
    }

    pub fn is_relocation_hint(self, kind: u32) -> bool {
        kind == 0 || (self == Self::RiscV64 && kind == 51) // R_RISCV_RELAX
    }
}

#[derive(Clone, Copy, Default)]
pub struct ElfHeader {
    pub machine: Machine,
    pub flags: u32,
}

impl ElfHeader {
    pub fn read(header: &[u8]) -> Result<Self> {
        let machine = match u16_at(header, 18)? {
            62 => Machine::X86_64,
            183 => Machine::AArch64,
            243 => Machine::RiscV64,
            code => return Err(format!("unsupported ELF machine {code}")),
        };
        Ok(Self {
            machine,
            flags: u32_at(header, 48)?,
        })
    }

    pub fn merge_flags(self, next: Self) -> Result<Self> {
        const RVC: u32 = 0x1;
        const FLOAT_ABI: u32 = 0x6;
        const TSO: u32 = 0x10;
        match self.machine {
            Machine::RiscV64 => {
                if (self.flags | next.flags) & !(RVC | FLOAT_ABI | TSO) != 0 {
                    return Err("unsupported RISC-V ELF flags".into());
                }
                if (self.flags ^ next.flags) & FLOAT_ABI != 0 {
                    return Err("incompatible RISC-V floating-point ABIs".into());
                }
            }
            _ if (self.flags | next.flags) != 0 => {
                return Err(format!("unsupported {} ELF flags", self.machine.name()));
            }
            _ => {}
        }
        Ok(Self {
            flags: self.flags | next.flags,
            ..self
        })
    }
}
