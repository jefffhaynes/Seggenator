//! An ARMv6-M instruction interpreter for [`SimTarget`](super::SimTarget), used by
//! [`RunMode::Execute`](super::RunMode::Execute).
//!
//! It runs the 16-bit Thumb instruction set of ARMv6-M plus its 32-bit `BL`, `MSR`, `MRS`
//! and barrier instructions, which is what compilers emit for a Cortex-M0 and what many
//! CMSIS flash algorithms are built for. Loads and stores go through the simulator's bus,
//! so chip models (flash controllers and the like) see them as they would see firmware.
//!
//! Left out on purpose: exceptions and interrupts (a fault stops execution, see
//! [`Stop::Fault`]), the ARMv7-M 32-bit instructions, `IT` blocks and `CBZ`, and cycle
//! timing.

use super::SimTarget;

/// Why execution stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stop {
    /// A `BKPT` instruction, or an enabled FPB comparator, at PC.
    Breakpoint,
    /// The instruction at `pc` faulted: `cfsr` holds the fault status bits it sets.
    Fault { pc: u32, cfsr: u32 },
    /// The instruction budget ran out with the core still running.
    Budget,
}

/// `CFSR.UFSR.UNDEFINSTR`: an undefined or unsupported instruction.
pub(super) const UNDEFINSTR: u32 = 1 << 16;
/// `CFSR.UFSR.INVSTATE`: a branch to an address with bit 0 clear (ARM state).
pub(super) const INVSTATE: u32 = 1 << 17;
/// `CFSR.UFSR.UNALIGNED`: an unaligned load or store.
pub(super) const UNALIGNED: u32 = 1 << 24;

const N: u32 = 1 << 31;
const Z: u32 = 1 << 30;
const C: u32 = 1 << 29;
const V: u32 = 1 << 28;

const SP: usize = 13;
const LR: usize = 14;
const PC: usize = 15;
const XPSR: usize = 16;
const MSP: usize = 17;
/// The packed CONTROL, FAULTMASK, BASEPRI and PRIMASK register, as `DCRSR` selector 20
/// reads it.
const SPECIAL: usize = 20;

/// A fault raised by one instruction.
struct Fault(u32);

type Step = Result<Option<Stop>, Fault>;

impl SimTarget {
    /// Runs instructions from PC until a breakpoint, a fault, or `budget` instructions.
    ///
    /// An FPB comparator matching PC stops execution before the instruction, except on
    /// the first one, so that a core resumed on a breakpoint moves past it.
    pub(super) fn execute(&mut self, budget: u64) -> Stop {
        self.core.regs[SP] = self.core.regs[MSP];
        for n in 0..budget {
            let pc = self.core.regs[PC] & !1;
            self.core.regs[PC] = pc;
            if n > 0 && self.fpb_enabled && self.fpb_matches(pc) {
                return self.stopped(Stop::Breakpoint);
            }
            match self.step_one(pc) {
                Ok(None) => {}
                Ok(Some(stop)) => return self.stopped(stop),
                Err(Fault(cfsr)) => {
                    self.core.regs[PC] = pc;
                    return self.stopped(Stop::Fault { pc, cfsr });
                }
            }
        }
        self.stopped(Stop::Budget)
    }

    fn stopped(&mut self, stop: Stop) -> Stop {
        self.core.regs[MSP] = self.core.regs[SP];
        stop
    }

    fn step_one(&mut self, pc: u32) -> Step {
        let hw = self.read16(pc)?;
        if hw >> 11 >= 0b11101 {
            let hw2 = self.read16(pc.wrapping_add(2))?;
            self.core.regs[PC] = pc.wrapping_add(4);
            return self.exec32(pc, hw, hw2);
        }
        self.core.regs[PC] = pc.wrapping_add(2);
        self.exec16(pc, hw)
    }

    // Registers and flags.

    fn reg(&self, r: usize) -> u32 {
        self.core.regs[r]
    }

    /// A register as an instruction at `pc` reads it: PC reads as the instruction's
    /// address plus 4.
    fn read_reg(&self, r: usize, pc: u32) -> u32 {
        if r == PC {
            pc.wrapping_add(4)
        } else {
            self.core.regs[r]
        }
    }

    fn set(&mut self, r: usize, value: u32) {
        self.core.regs[r] = value;
    }

    fn flag(&self, bit: u32) -> bool {
        self.core.regs[XPSR] & bit != 0
    }

    fn set_flag(&mut self, bit: u32, on: bool) {
        if on {
            self.core.regs[XPSR] |= bit;
        } else {
            self.core.regs[XPSR] &= !bit;
        }
    }

    fn set_nz(&mut self, result: u32) {
        self.set_flag(N, result & N != 0);
        self.set_flag(Z, result == 0);
    }

    /// `AddWithCarry` from the Arm ARM: sets N, Z, C and V and returns the sum.
    fn add_with_carry(&mut self, x: u32, y: u32, carry: bool) -> u32 {
        let unsigned = u64::from(x) + u64::from(y) + u64::from(carry);
        let signed = i64::from(x as i32) + i64::from(y as i32) + i64::from(carry);
        let result = unsigned as u32;
        self.set_nz(result);
        self.set_flag(C, unsigned >> 32 != 0);
        self.set_flag(V, i64::from(result as i32) != signed);
        result
    }

    fn condition(&self, cond: u16) -> bool {
        let (n, z, c, v) = (self.flag(N), self.flag(Z), self.flag(C), self.flag(V));
        match cond {
            0x0 => z,
            0x1 => !z,
            0x2 => c,
            0x3 => !c,
            0x4 => n,
            0x5 => !n,
            0x6 => v,
            0x7 => !v,
            0x8 => c && !z,
            0x9 => !c || z,
            0xA => n == v,
            0xB => n != v,
            0xC => !z && n == v,
            0xD => z || n != v,
            _ => true,
        }
    }

    /// Branches to `target`, which must be a Thumb address (bit 0 set) when `interworking`.
    fn branch(&mut self, target: u32, interworking: bool) -> Step {
        if interworking && target & 1 == 0 {
            return Err(Fault(INVSTATE));
        }
        self.core.regs[PC] = target & !1;
        Ok(None)
    }

    // Memory.

    fn read16(&mut self, address: u32) -> Result<u16, Fault> {
        if address & 1 != 0 {
            return Err(Fault(UNALIGNED));
        }
        Ok((self.mem_read(address & !3) >> (8 * (address & 2))) as u16)
    }

    fn load(&mut self, address: u32, size: u32) -> Result<u32, Fault> {
        if !address.is_multiple_of(size) {
            return Err(Fault(UNALIGNED));
        }
        let word = self.mem_read(address & !3);
        Ok(match size {
            4 => word,
            2 => (word >> (8 * (address & 2))) & 0xFFFF,
            _ => (word >> (8 * (address & 3))) & 0xFF,
        })
    }

    fn store(&mut self, address: u32, size: u32, value: u32) -> Result<(), Fault> {
        if !address.is_multiple_of(size) {
            return Err(Fault(UNALIGNED));
        }
        let word = address & !3;
        if size == 4 {
            self.mem_write(word, value);
        } else {
            let shift = 8 * (address & 3);
            let lanes = if size == 1 { 0xFF } else { 0xFFFF } << shift;
            let merged = (self.mem_read(word) & !lanes) | ((value << shift) & lanes);
            self.mem_write(word, merged);
        }
        Ok(())
    }

    // 16-bit instructions.

    fn exec16(&mut self, pc: u32, hw: u16) -> Step {
        let r = |shift: u16| usize::from((hw >> shift) & 7);
        match hw >> 11 {
            // LSLS, LSRS, ASRS (immediate).
            0b00000..=0b00010 => {
                let (rd, rm) = (r(0), r(3));
                let imm = u32::from((hw >> 6) & 0x1F);
                let kind = hw >> 11;
                let amount = if kind != 0 && imm == 0 { 32 } else { imm };
                let result = self.shift(kind, self.reg(rm), amount);
                self.set(rd, result);
                self.set_nz(result);
            }
            // ADDS and SUBS, register or 3-bit immediate.
            0b00011 => {
                let (rd, rn) = (r(0), r(3));
                let operand = if hw & (1 << 10) != 0 {
                    u32::from((hw >> 6) & 7)
                } else {
                    self.reg(r(6))
                };
                let a = self.reg(rn);
                let result = if hw & (1 << 9) != 0 {
                    self.add_with_carry(a, !operand, true)
                } else {
                    self.add_with_carry(a, operand, false)
                };
                self.set(rd, result);
            }
            // MOVS, CMP, ADDS, SUBS with an 8-bit immediate.
            0b00100..=0b00111 => {
                let rdn = r(8);
                let imm = u32::from(hw & 0xFF);
                let a = self.reg(rdn);
                match (hw >> 11) & 3 {
                    0 => {
                        self.set(rdn, imm);
                        self.set_nz(imm);
                    }
                    1 => {
                        self.add_with_carry(a, !imm, true);
                    }
                    2 => {
                        let result = self.add_with_carry(a, imm, false);
                        self.set(rdn, result);
                    }
                    _ => {
                        let result = self.add_with_carry(a, !imm, true);
                        self.set(rdn, result);
                    }
                }
            }
            0b01000 if hw & (1 << 10) == 0 => self.data_processing(hw),
            0b01000 => return self.special_data(pc, hw),
            // LDR (literal).
            0b01001 => {
                let address = (pc.wrapping_add(4) & !3).wrapping_add(u32::from(hw & 0xFF) * 4);
                let value = self.load(address, 4)?;
                self.set(r(8), value);
            }
            // Loads and stores with a register offset.
            0b01010 | 0b01011 => {
                let address = self.reg(r(3)).wrapping_add(self.reg(r(6)));
                let rt = r(0);
                match (hw >> 9) & 7 {
                    0 => self.store(address, 4, self.reg(rt))?,
                    1 => self.store(address, 2, self.reg(rt))?,
                    2 => self.store(address, 1, self.reg(rt))?,
                    3 => {
                        let value = self.load(address, 1)? as u8 as i8 as i32 as u32;
                        self.set(rt, value);
                    }
                    4 => {
                        let value = self.load(address, 4)?;
                        self.set(rt, value);
                    }
                    5 => {
                        let value = self.load(address, 2)?;
                        self.set(rt, value);
                    }
                    6 => {
                        let value = self.load(address, 1)?;
                        self.set(rt, value);
                    }
                    _ => {
                        let value = self.load(address, 2)? as u16 as i16 as i32 as u32;
                        self.set(rt, value);
                    }
                }
            }
            // Loads and stores with a 5-bit immediate offset: words, bytes, halfwords.
            0b01100..=0b10001 => {
                let op = hw >> 11;
                let imm = u32::from((hw >> 6) & 0x1F);
                let (size, load) = match op {
                    0b01100 => (4, false),
                    0b01101 => (4, true),
                    0b01110 => (1, false),
                    0b01111 => (1, true),
                    0b10000 => (2, false),
                    _ => (2, true),
                };
                let address = self.reg(r(3)).wrapping_add(imm * size);
                if load {
                    let value = self.load(address, size)?;
                    self.set(r(0), value);
                } else {
                    self.store(address, size, self.reg(r(0)))?;
                }
            }
            // LDR and STR relative to SP.
            0b10010 | 0b10011 => {
                let address = self.reg(SP).wrapping_add(u32::from(hw & 0xFF) * 4);
                if hw & (1 << 11) != 0 {
                    let value = self.load(address, 4)?;
                    self.set(r(8), value);
                } else {
                    self.store(address, 4, self.reg(r(8)))?;
                }
            }
            // ADR.
            0b10100 => {
                let value = (pc.wrapping_add(4) & !3).wrapping_add(u32::from(hw & 0xFF) * 4);
                self.set(r(8), value);
            }
            // ADD Rd, SP, #imm.
            0b10101 => {
                let value = self.reg(SP).wrapping_add(u32::from(hw & 0xFF) * 4);
                self.set(r(8), value);
            }
            0b10110 | 0b10111 => return self.miscellaneous(hw),
            // STM (increment after, with write-back).
            0b11000 => {
                let rn = r(8);
                let mut address = self.reg(rn);
                for i in 0..8 {
                    if hw & (1 << i) != 0 {
                        self.store(address, 4, self.reg(i))?;
                        address = address.wrapping_add(4);
                    }
                }
                self.set(rn, address);
            }
            // LDM (increment after; write-back unless the base is in the list).
            0b11001 => {
                let rn = r(8);
                let mut address = self.reg(rn);
                for i in 0..8 {
                    if hw & (1 << i) != 0 {
                        let value = self.load(address, 4)?;
                        self.set(i, value);
                        address = address.wrapping_add(4);
                    }
                }
                if hw & (1 << rn) == 0 {
                    self.set(rn, address);
                }
            }
            // B<cond>, UDF and SVC.
            0b11010 | 0b11011 => {
                let cond = (hw >> 8) & 0xF;
                if cond >= 0xE {
                    return Err(Fault(UNDEFINSTR));
                }
                if self.condition(cond) {
                    let offset = (i32::from(hw as u8 as i8) * 2) as u32;
                    return self.branch(pc.wrapping_add(4).wrapping_add(offset), false);
                }
            }
            // B.
            0b11100 => {
                let offset = ((i32::from(hw & 0x7FF) << 21) >> 20) as u32;
                return self.branch(pc.wrapping_add(4).wrapping_add(offset), false);
            }
            _ => return Err(Fault(UNDEFINSTR)),
        }
        Ok(None)
    }

    /// A shift by `amount` (0 to 255) of kind 0 (LSL), 1 (LSR), 2 (ASR) or 3 (ROR),
    /// setting the carry flag as the Arm ARM's `Shift_C` does.
    fn shift(&mut self, kind: u16, value: u32, amount: u32) -> u32 {
        if amount == 0 {
            return value;
        }
        let (result, carry) = match kind {
            0 => match amount {
                1..=31 => (value << amount, value >> (32 - amount) & 1 != 0),
                32 => (0, value & 1 != 0),
                _ => (0, false),
            },
            1 => match amount {
                1..=31 => (value >> amount, value >> (amount - 1) & 1 != 0),
                32 => (0, value & N != 0),
                _ => (0, false),
            },
            2 => match amount {
                1..=31 => (
                    ((value as i32) >> amount) as u32,
                    value >> (amount - 1) & 1 != 0,
                ),
                _ => (((value as i32) >> 31) as u32, value & N != 0),
            },
            _ => {
                let result = value.rotate_right(amount % 32);
                (result, result & N != 0)
            }
        };
        self.set_flag(C, carry);
        result
    }

    fn data_processing(&mut self, hw: u16) {
        let rdn = usize::from(hw & 7);
        let rm = usize::from((hw >> 3) & 7);
        let (a, b) = (self.reg(rdn), self.reg(rm));
        let carry = self.flag(C);
        let result = match (hw >> 6) & 0xF {
            0x0 => Some(a & b),
            0x1 => Some(a ^ b),
            0x2 => Some(self.shift(0, a, b & 0xFF)),
            0x3 => Some(self.shift(1, a, b & 0xFF)),
            0x4 => Some(self.shift(2, a, b & 0xFF)),
            0x5 => Some(self.add_with_carry(a, b, carry)),
            0x6 => Some(self.add_with_carry(a, !b, carry)),
            0x7 => Some(self.shift(3, a, b & 0xFF)),
            0x8 => {
                self.set_nz(a & b);
                None
            }
            // RSBS Rd, Rn, #0, with the source in the Rm field.
            0x9 => Some(self.add_with_carry(!b, 0, true)),
            0xA => {
                self.add_with_carry(a, !b, true);
                None
            }
            0xB => {
                self.add_with_carry(a, b, false);
                None
            }
            0xC => Some(a | b),
            0xD => Some(a.wrapping_mul(b)),
            0xE => Some(a & !b),
            _ => Some(!b),
        };
        if let Some(result) = result {
            self.set(rdn, result);
            self.set_nz(result);
        }
    }

    /// `ADD`, `CMP` and `MOV` on any registers, `BX` and `BLX`.
    fn special_data(&mut self, pc: u32, hw: u16) -> Step {
        let rdn = usize::from((hw & 7) | ((hw >> 4) & 8));
        let rm = usize::from((hw >> 3) & 0xF);
        match (hw >> 8) & 3 {
            0 => {
                let result = self.read_reg(rdn, pc).wrapping_add(self.read_reg(rm, pc));
                if rdn == PC {
                    return self.branch(result, false);
                }
                self.set(rdn, result);
            }
            1 => {
                let (a, b) = (self.read_reg(rdn, pc), self.read_reg(rm, pc));
                self.add_with_carry(a, !b, true);
            }
            2 => {
                let value = self.read_reg(rm, pc);
                if rdn == PC {
                    return self.branch(value, false);
                }
                self.set(rdn, value);
            }
            _ => {
                let target = self.read_reg(rm, pc);
                if hw & (1 << 7) != 0 {
                    self.set(LR, pc.wrapping_add(2) | 1);
                }
                return self.branch(target, true);
            }
        }
        Ok(None)
    }

    /// The miscellaneous 16-bit instructions: SP adjustment, extends, `PUSH`, `POP`,
    /// `CPS`, byte reversal, `BKPT` and hints.
    fn miscellaneous(&mut self, hw: u16) -> Step {
        let rd = usize::from(hw & 7);
        let rm = usize::from((hw >> 3) & 7);
        match (hw >> 8) & 0xF {
            0x0 => {
                let imm = u32::from(hw & 0x7F) * 4;
                let sp = self.reg(SP);
                let sp = if hw & (1 << 7) != 0 {
                    sp.wrapping_sub(imm)
                } else {
                    sp.wrapping_add(imm)
                };
                self.set(SP, sp);
            }
            0x2 => {
                let value = self.reg(rm);
                let result = match (hw >> 6) & 3 {
                    0 => value as u16 as i16 as i32 as u32,
                    1 => value as u8 as i8 as i32 as u32,
                    2 => value & 0xFFFF,
                    _ => value & 0xFF,
                };
                self.set(rd, result);
            }
            0x4 | 0x5 => {
                let mut list: Vec<usize> = (0..8).filter(|i| hw & (1 << i) != 0).collect();
                if hw & (1 << 8) != 0 {
                    list.push(LR);
                }
                let mut address = self.reg(SP).wrapping_sub(4 * list.len() as u32);
                let sp = address;
                for r in list {
                    self.store(address, 4, self.reg(r))?;
                    address = address.wrapping_add(4);
                }
                self.set(SP, sp);
            }
            0x6 if hw & 0xFFEF == 0xB662 => {
                // CPSIE i / CPSID i: PRIMASK is bit 0 of the packed special register.
                let primask = u32::from(hw & (1 << 4) != 0);
                self.core.regs[SPECIAL] = (self.core.regs[SPECIAL] & !1) | primask;
            }
            0xA if (hw >> 6) & 3 != 2 => {
                let value = self.reg(rm);
                let result = match (hw >> 6) & 3 {
                    0 => value.swap_bytes(),
                    1 => ((value & 0x00FF_00FF) << 8) | ((value >> 8) & 0x00FF_00FF),
                    _ => (value as u16).swap_bytes() as i16 as i32 as u32,
                };
                self.set(rd, result);
            }
            0xC | 0xD => {
                let mut address = self.reg(SP);
                let mut target = None;
                for i in 0..8 {
                    if hw & (1 << i) != 0 {
                        let value = self.load(address, 4)?;
                        self.set(i, value);
                        address = address.wrapping_add(4);
                    }
                }
                if hw & (1 << 8) != 0 {
                    target = Some(self.load(address, 4)?);
                    address = address.wrapping_add(4);
                }
                self.set(SP, address);
                if let Some(target) = target {
                    return self.branch(target, true);
                }
            }
            0xE => {
                // BKPT: stop with PC on the instruction.
                self.core.regs[PC] = self.core.regs[PC].wrapping_sub(2);
                return Ok(Some(Stop::Breakpoint));
            }
            // NOP, YIELD, WFE, WFI and SEV do nothing here; IT is ARMv7-M only.
            0xF if hw & 0xF == 0 && hw & 0xF0 <= 0x40 => {}
            _ => return Err(Fault(UNDEFINSTR)),
        }
        Ok(None)
    }

    // 32-bit instructions.

    fn exec32(&mut self, pc: u32, hw1: u16, hw2: u16) -> Step {
        // BL.
        if hw1 >> 11 == 0b11110 && hw2 >> 14 == 0b11 && hw2 & (1 << 12) != 0 {
            let s = u32::from((hw1 >> 10) & 1);
            let j1 = u32::from((hw2 >> 13) & 1);
            let j2 = u32::from((hw2 >> 11) & 1);
            let i1 = 1 ^ (j1 ^ s);
            let i2 = 1 ^ (j2 ^ s);
            let imm = (s << 24)
                | (i1 << 23)
                | (i2 << 22)
                | (u32::from(hw1 & 0x3FF) << 12)
                | (u32::from(hw2 & 0x7FF) << 1);
            let offset = ((imm << 7) as i32 >> 7) as u32;
            self.set(LR, pc.wrapping_add(4) | 1);
            return self.branch(pc.wrapping_add(4).wrapping_add(offset), false);
        }
        // DSB, DMB and ISB.
        if hw1 == 0xF3BF && hw2 & 0xFFE0 == 0x8F40 {
            return Ok(None);
        }
        // MSR to PRIMASK, BASEPRI, FAULTMASK or CONTROL, and MRS from them.
        if hw1 & 0xFFF0 == 0xF380 && hw2 & 0xFF00 == 0x8800 {
            let value = self.reg(usize::from(hw1 & 0xF));
            if let Some(shift) = special_shift(hw2 & 0xFF) {
                let packed = self.core.regs[SPECIAL] & !(0xFF << shift);
                self.core.regs[SPECIAL] = packed | ((value & 0xFF) << shift);
                return Ok(None);
            }
        }
        if hw1 == 0xF3EF && hw2 & 0xF000 == 0x8000 {
            let rd = usize::from((hw2 >> 8) & 0xF);
            let sysm = hw2 & 0xFF;
            let value = match sysm {
                // APSR, IPSR and their combinations; EPSR reads as zero.
                0..=7 => {
                    let xpsr = self.core.regs[XPSR];
                    let apsr = if sysm & 4 == 0 { xpsr & 0xF800_0000 } else { 0 };
                    let ipsr = if sysm & 1 != 0 { xpsr & 0x1FF } else { 0 };
                    apsr | ipsr
                }
                8 | 9 => self.reg(SP),
                _ => match special_shift(sysm) {
                    Some(shift) => (self.core.regs[SPECIAL] >> shift) & 0xFF,
                    None => return Err(Fault(UNDEFINSTR)),
                },
            };
            self.set(rd, value);
            return Ok(None);
        }
        Err(Fault(UNDEFINSTR))
    }
}

/// Where a special register sits in the packed register, by its `SYSm` number.
fn special_shift(sysm: u16) -> Option<u32> {
    match sysm {
        16 => Some(0),
        17 | 18 => Some(8),
        19 => Some(16),
        20 => Some(24),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cortex_m::{self, dfsr, regs as scs};
    use crate::sim::RunMode;

    /// Assembled with `llvm-mc -triple=thumbv6m-none-eabi`:
    ///
    /// ```text
    /// start:  bkpt #0               @ 0x00
    ///         bkpt #0
    /// sum:    push {r4, lr}         @ 0x04: r0 = 1 + 2 + ... + r0
    ///         movs r4, r0
    ///         movs r0, #0
    /// 1:      bl   add_r4
    ///         subs r4, #1
    ///         bne  1b
    ///         pop  {r4, pc}
    /// add_r4: adds r0, r0, r4       @ 0x14
    ///         bx   lr
    ///         udf  #0               @ 0x18
    /// ```
    const CODE: [u32; 7] = [
        0xBE00_BE00,
        0x0004_B510,
        0xF000_2000,
        0x3C01_F803,
        0xBD10_D1FB,
        0x4770_1900,
        0x0000_DE00,
    ];
    const BASE: u32 = 0x2000_0000;
    const DEBUGEN: u32 = cortex_m::DHCSR_DBGKEY | cortex_m::DHCSR_C_DEBUGEN;

    fn loaded() -> SimTarget {
        let mut sim = SimTarget::new();
        sim.run_mode = RunMode::Execute;
        for (i, word) in CODE.iter().enumerate() {
            sim.poke(BASE + 4 * i as u32, *word);
        }
        sim.bus_write(scs::DHCSR, DEBUGEN | cortex_m::DHCSR_C_HALT);
        sim.set_core_register(MSP, BASE + 0x400);
        sim.set_core_register(XPSR, 1 << 24);
        sim
    }

    fn call(sim: &mut SimTarget, pc: u32, r0: u32) {
        sim.set_core_register(0, r0);
        sim.set_core_register(LR, BASE | 1);
        sim.set_core_register(PC, pc);
        sim.bus_write(scs::DHCSR, DEBUGEN);
    }

    #[test]
    fn functions_run_until_they_return_to_a_breakpoint() {
        let mut sim = loaded();
        call(&mut sim, BASE + 4, 10);
        assert!(sim.is_halted());
        assert_eq!(sim.core_register(0), 55);
        assert_eq!(sim.core_register(PC), BASE);
        assert_eq!(
            sim.core_register(MSP),
            BASE + 0x400,
            "the stack is balanced"
        );
        assert_ne!(sim.bus_read(scs::DFSR) & dfsr::BKPT, 0);
        assert_eq!(sim.calls.len(), 1);
        assert_eq!(sim.calls[0].regs[0], 10);
    }

    #[test]
    fn single_steps_run_one_instruction() {
        let mut sim = loaded();
        sim.set_core_register(0, 3);
        sim.set_core_register(PC, BASE + 4);
        sim.bus_write(scs::DHCSR, DEBUGEN | cortex_m::DHCSR_C_STEP);
        assert!(sim.is_halted());
        assert_eq!(sim.core_register(PC), BASE + 6);
        assert_eq!(sim.core_register(MSP), BASE + 0x400 - 8, "push ran");
        for _ in 0..2 {
            sim.bus_write(scs::DHCSR, DEBUGEN | cortex_m::DHCSR_C_STEP);
        }
        // The BL is one 32-bit instruction.
        sim.bus_write(scs::DHCSR, DEBUGEN | cortex_m::DHCSR_C_STEP);
        assert_eq!(sim.core_register(PC), BASE + 0x14);
        assert_eq!(sim.core_register(LR), (BASE + 0xE) | 1);
    }

    #[test]
    fn faults_halt_on_the_vector_catch_or_lock_up() {
        let mut sim = loaded();
        call(&mut sim, BASE + 0x18, 0);
        assert!(!sim.is_halted());
        assert_ne!(sim.bus_read(scs::DHCSR) & cortex_m::DHCSR_S_LOCKUP, 0);

        let mut sim = loaded();
        sim.bus_write(scs::DEMCR, 1 << 10);
        call(&mut sim, BASE + 0x18, 0);
        assert!(sim.is_halted());
        assert_ne!(sim.bus_read(scs::DFSR) & dfsr::VCATCH, 0);
        assert_ne!(sim.bus_read(scs::CFSR) & UNDEFINSTR, 0);
        // The exception frame holds the faulting instruction's address.
        let sp = sim.core_register(MSP);
        assert_eq!(sim.peek(sp + 0x18), BASE + 0x18);
    }

    #[test]
    fn unaligned_accesses_fault() {
        let mut sim = loaded();
        // ldr r0, [r0, #0]; bkpt
        sim.poke(BASE + 0x40, 0xBE00_6800);
        sim.bus_write(scs::DEMCR, 1 << 10);
        call(&mut sim, BASE + 0x40, BASE + 2);
        assert!(sim.is_halted());
        assert_ne!(sim.bus_read(scs::CFSR) & UNALIGNED, 0);
    }

    #[test]
    fn fpb_breakpoints_stop_execution() {
        use crate::cortex_m::fpb;
        // This FPB (revision 1) only breaks in the code region, so run a copy from there.
        const CODE_COPY: u32 = 0x1000;
        let mut sim = loaded();
        for (i, word) in CODE.iter().enumerate() {
            sim.poke(CODE_COPY + 4 * i as u32, *word);
        }
        sim.bus_write(fpb::FP_CTRL, 0b11);
        let info = fpb::FpbInfo::from_ctrl(sim.bus_read(fpb::FP_CTRL));
        let comparator = info.comparator_value(u64::from(CODE_COPY + 0x14)).unwrap();
        sim.poke(fpb::FP_COMP0, comparator);
        call(&mut sim, CODE_COPY + 4, 2);
        assert!(sim.is_halted());
        assert_eq!(sim.core_register(PC), CODE_COPY + 0x14);
        assert_ne!(sim.bus_read(scs::DFSR) & dfsr::BKPT, 0);
    }

    #[test]
    fn mrs_reads_apsr_without_the_thumb_bit() {
        let mut sim = loaded();
        // mrs r0, apsr; bkpt
        sim.poke(BASE + 0x40, 0x8000_F3EF);
        sim.poke(BASE + 0x44, 0x0000_BE00);
        sim.set_core_register(XPSR, (1 << 24) | Z | C);
        call(&mut sim, BASE + 0x40, 0);
        assert_eq!(sim.core_register(0), Z | C);
        assert_eq!(sim.core_register(PC), BASE + 0x44);
    }
}
