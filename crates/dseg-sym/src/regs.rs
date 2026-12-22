//! Core register snapshots, addressed by name or by DWARF register number.

/// The register set of a core, which decides its register names and DWARF numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Arch {
    /// An Armv6-M, Armv7-M or Armv8-M core.
    #[default]
    CortexM,
    /// A RISC-V hart with 32-bit registers.
    RiscV32,
    /// A RISC-V hart with 64-bit registers.
    RiscV64,
}

/// ABI names of the RISC-V integer registers `x0` to `x31`.
const RISCV_GPRS: [&str; 32] = [
    "zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2", "a3", "a4",
    "a5", "a6", "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4",
    "t5", "t6",
];

impl Arch {
    /// Whether this is a RISC-V hart.
    pub fn is_riscv(self) -> bool {
        matches!(self, Arch::RiscV32 | Arch::RiscV64)
    }

    /// Bytes in a general-purpose register, which is also the size of a register saved
    /// on the stack.
    pub fn word_bytes(self) -> usize {
        match self {
            Arch::RiscV64 => 8,
            Arch::CortexM | Arch::RiscV32 => 4,
        }
    }

    /// A register's name for its DWARF number, as [`Registers::set`] takes it: on
    /// Cortex-M `r0`-`r12`, `sp`, `lr`, `pc`, `s0`-`s31` (64-95) and `d0`-`d31`
    /// (256-287); on RISC-V the ABI names of `x0`-`x31` and `f0`-`f31` (32-63).
    pub fn dwarf_name(self, register: u16) -> String {
        if self.is_riscv() {
            return match register {
                0..=31 => RISCV_GPRS[usize::from(register)].into(),
                32..=63 => format!("f{}", register - 32),
                other => format!("dwarf register {other}"),
            };
        }
        match register {
            13 => "sp".into(),
            14 => "lr".into(),
            15 => "pc".into(),
            0..=12 => format!("r{register}"),
            64..=95 => format!("s{}", register - 64),
            256..=287 => format!("d{}", register - 256),
            other => format!("dwarf register {other}"),
        }
    }

    /// Whether the register with this DWARF number can be written as one register of the
    /// debug API.
    pub(crate) fn writable(self, register: u16) -> bool {
        if self.is_riscv() {
            (1..=63).contains(&register)
        } else {
            register <= 15 || (64..96).contains(&register)
        }
    }
}

/// Register values of one frame of a core. `None` is a register whose value is not known,
/// such as a caller-saved register in an outer frame. Only the fields of
/// [`arch`](Self::arch) are used; the others stay `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Registers {
    /// The register set.
    pub arch: Arch,
    /// Cortex-M: R0 to R15 (R13 is SP, R14 LR, R15 PC).
    pub core: [Option<u32>; 16],
    /// Cortex-M: xPSR.
    pub xpsr: Option<u32>,
    /// Cortex-M: the main stack pointer.
    pub msp: Option<u32>,
    /// Cortex-M: the process stack pointer.
    pub psp: Option<u32>,
    /// Cortex-M: S0 to S31 of the FPU.
    pub fp: [Option<u32>; 32],
    /// RISC-V: `x0` to `x31` (`x1` is `ra`, `x2` is `sp`). `x0` always reads 0.
    pub x: [Option<u64>; 32],
    /// RISC-V: `f0` to `f31`.
    pub f: [Option<u64>; 32],
    /// RISC-V: the program counter, which has no DWARF number.
    pub riscv_pc: Option<u64>,
}

/// DWARF register number of SP on Cortex-M.
pub(crate) const SP: u16 = 13;
/// DWARF register number of LR on Cortex-M.
pub(crate) const LR: u16 = 14;
/// DWARF register number of PC on Cortex-M.
pub(crate) const PC: u16 = 15;
/// DWARF register number of `ra` on RISC-V.
pub(crate) const RISCV_RA: u16 = 1;
/// DWARF register number of `sp` on RISC-V.
pub(crate) const RISCV_SP: u16 = 2;

impl Registers {
    /// No known registers of an `arch` core.
    pub fn new(arch: Arch) -> Self {
        Registers {
            arch,
            ..Registers::default()
        }
    }

    /// Sets a register by the name the engine and the public API use. Cortex-M: `r0`-`r12`,
    /// `sp`, `lr`, `pc`, `xpsr`, `msp`, `psp`, `s0`-`s31`. RISC-V: `x0`-`x31` or their ABI
    /// names (`fp` for `s0`), `f0`-`f31` and `pc`. Names it does not track (CONTROL,
    /// PRIMASK, CSRs and the like) are ignored. Returns whether the name was used.
    pub fn set(&mut self, name: &str, value: u64) -> bool {
        let name = name.to_ascii_lowercase();
        if self.arch.is_riscv() {
            return self.set_riscv(&name, value);
        }
        let value = value as u32;
        let slot = match name.as_str() {
            "sp" | "r13" => &mut self.core[13],
            "lr" | "r14" => &mut self.core[14],
            "pc" | "r15" => &mut self.core[15],
            "xpsr" => &mut self.xpsr,
            "msp" => &mut self.msp,
            "psp" => &mut self.psp,
            _ => {
                if let Some(n) = name.strip_prefix('r').and_then(|n| n.parse::<usize>().ok())
                    && n < 13
                {
                    &mut self.core[n]
                } else if let Some(n) = name.strip_prefix('s').and_then(|n| n.parse::<usize>().ok())
                    && n < 32
                {
                    &mut self.fp[n]
                } else {
                    return false;
                }
            }
        };
        *slot = Some(value);
        true
    }

    fn set_riscv(&mut self, name: &str, value: u64) -> bool {
        if name == "pc" {
            self.riscv_pc = Some(value);
            return true;
        }
        let number = |prefix: char| {
            name.strip_prefix(prefix)
                .and_then(|n| n.parse::<usize>().ok())
                .filter(|&n| n < 32)
        };
        let gpr = RISCV_GPRS
            .iter()
            .position(|&n| n == name)
            .or_else(|| (name == "fp").then_some(8))
            .or_else(|| number('x'));
        if let Some(n) = gpr {
            self.x[n] = Some(value);
            return true;
        }
        if let Some(n) = number('f') {
            self.f[n] = Some(value);
            return true;
        }
        false
    }

    /// A register by DWARF number. Cortex-M: 0-15 for R0-R15, 64-95 for S0-S31 and
    /// 256-287 for D0-D31 (D0-D15 overlay S0-S31). RISC-V: 0-31 for `x0`-`x31`, 32-63 for
    /// `f0`-`f31`.
    pub fn dwarf(&self, register: u16) -> Option<u64> {
        if self.arch.is_riscv() {
            return match register {
                0 => Some(0),
                1..=31 => self.x[usize::from(register)],
                32..=63 => self.f[usize::from(register - 32)],
                _ => None,
            };
        }
        match register {
            0..=15 => self.core[usize::from(register)].map(u64::from),
            64..=95 => self.fp[usize::from(register - 64)].map(u64::from),
            256..=271 => {
                let n = usize::from(register - 256) * 2;
                Some(u64::from(self.fp[n]?) | (u64::from(self.fp[n + 1]?) << 32))
            }
            _ => None,
        }
    }

    /// Sets a register by DWARF number; see [`dwarf`](Self::dwarf).
    pub(crate) fn set_dwarf(&mut self, register: u16, value: Option<u64>) {
        if self.arch.is_riscv() {
            match register {
                1..=31 => self.x[usize::from(register)] = value,
                32..=63 => self.f[usize::from(register - 32)] = value,
                _ => {}
            }
            return;
        }
        let value = value.map(|v| v as u32);
        match register {
            0..=15 => self.core[usize::from(register)] = value,
            64..=95 => self.fp[usize::from(register - 64)] = value,
            _ => {}
        }
    }

    /// The stack pointer.
    pub fn sp(&self) -> Option<u64> {
        if self.arch.is_riscv() {
            self.x[usize::from(RISCV_SP)]
        } else {
            self.core[usize::from(SP)].map(u64::from)
        }
    }

    /// The program counter.
    pub fn pc(&self) -> Option<u64> {
        if self.arch.is_riscv() {
            self.riscv_pc
        } else {
            self.core[usize::from(PC)].map(u64::from)
        }
    }

    /// The register's name for a DWARF number; see [`Arch::dwarf_name`].
    pub fn dwarf_name(&self, register: u16) -> String {
        self.arch.dwarf_name(register)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_dwarf_numbers_agree() {
        let mut r = Registers::default();
        assert!(r.set("R4", 7));
        assert!(r.set("sp", 0x2000_0000));
        assert!(r.set("s1", 2));
        assert!(r.set("s0", 1));
        assert!(!r.set("primask", 1));
        assert_eq!(r.dwarf(4), Some(7));
        assert_eq!(r.dwarf(13), Some(0x2000_0000));
        assert_eq!(r.sp(), Some(0x2000_0000));
        assert_eq!(r.dwarf(65), Some(2));
        assert_eq!(r.dwarf(256), Some((2 << 32) | 1));
        assert_eq!(r.dwarf_name(64), "s0");
    }

    #[test]
    fn riscv_names_and_dwarf_numbers_agree() {
        let mut r = Registers::new(Arch::RiscV64);
        assert!(r.set("a0", 0x1_2345_6789));
        assert!(r.set("sp", 0x8000_1000));
        assert!(r.set("fp", 5));
        assert!(r.set("x9", 6));
        assert!(r.set("f3", 7));
        assert!(r.set("pc", 0x8000_0010));
        assert!(!r.set("mstatus", 1));
        assert!(!r.set("x32", 1));
        assert_eq!(r.dwarf(10), Some(0x1_2345_6789));
        assert_eq!(r.dwarf(8), Some(5));
        assert_eq!(r.dwarf(9), Some(6));
        assert_eq!(r.dwarf(35), Some(7));
        assert_eq!(r.dwarf(0), Some(0));
        assert_eq!((r.sp(), r.pc()), (Some(0x8000_1000), Some(0x8000_0010)));
        assert_eq!(r.dwarf_name(8), "s0");
        assert_eq!(r.dwarf_name(33), "f1");
        assert!(r.arch.writable(10) && !r.arch.writable(0));
    }
}
