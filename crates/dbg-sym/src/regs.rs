//! Core register snapshots, addressed by name or by DWARF register number.

/// Register values of one frame of an Armv7-M or Armv8-M core. `None` is a register whose
/// value is not known, such as a caller-saved register in an outer frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Registers {
    /// R0 to R15 (R13 is SP, R14 LR, R15 PC).
    pub core: [Option<u32>; 16],
    /// xPSR.
    pub xpsr: Option<u32>,
    /// The main stack pointer.
    pub msp: Option<u32>,
    /// The process stack pointer.
    pub psp: Option<u32>,
    /// S0 to S31 of the FPU.
    pub fp: [Option<u32>; 32],
}

/// DWARF register number of SP.
pub(crate) const SP: u16 = 13;
/// DWARF register number of LR.
pub(crate) const LR: u16 = 14;
/// DWARF register number of PC.
pub(crate) const PC: u16 = 15;

impl Registers {
    /// Sets a register by the name the engine and the public API use: `r0`-`r12`, `sp`,
    /// `lr`, `pc`, `xpsr`, `msp`, `psp`, `s0`-`s31`. Names it does not track (CONTROL,
    /// PRIMASK and the like) are ignored. Returns whether the name was used.
    pub fn set(&mut self, name: &str, value: u32) -> bool {
        let name = name.to_ascii_lowercase();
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

    /// A register by DWARF number: 0-15 for R0-R15, 64-95 for S0-S31 and 256-287 for
    /// D0-D31 (D0-D15 overlay S0-S31).
    pub fn dwarf(&self, register: u16) -> Option<u64> {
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
    pub(crate) fn set_dwarf(&mut self, register: u16, value: Option<u32>) {
        match register {
            0..=15 => self.core[usize::from(register)] = value,
            64..=95 => self.fp[usize::from(register - 64)] = value,
            _ => {}
        }
    }

    /// The stack pointer.
    pub fn sp(&self) -> Option<u32> {
        self.core[13]
    }

    /// The program counter.
    pub fn pc(&self) -> Option<u32> {
        self.core[15]
    }

    /// The register's name for a DWARF number, as [`set`](Self::set) takes it.
    pub fn dwarf_name(register: u16) -> String {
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
        assert_eq!(r.dwarf(65), Some(2));
        assert_eq!(r.dwarf(256), Some((2 << 32) | 1));
        assert_eq!(Registers::dwarf_name(64), "s0");
    }
}
