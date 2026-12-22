//! A tiny RAM routine that copies words into flash, waiting on a status bit between words.
//!
//! Flash controllers such as the nRF52 NVMC and the STM32F4 FLASH interface program one
//! word at a time and need software to wait until the controller is ready before the
//! next write. Doing that wait from the debugger costs a round trip per word; running it
//! on the target costs one call per buffer. The routine is position-independent Thumb
//! code that runs on every Cortex-M (ARMv6-M and later).
//!
//! Source, assembled with `llvm-mc -triple=thumbv6m-none-eabi -filetype=obj`:
//!
//! ```text
//!     .syntax unified
//!     .thumb
//! start:                      @ offset 0x00
//!     bkpt #0                 @ called routines return here, which halts the core
//!     bkpt #0
//!
//! @ copy_wait_set(r0 = destination, r1 = source, r2 = byte count, r3 = status address)
//! @ Before each word and after the last one, waits until bit 0 of [r3] is set.
//! copy_wait_set:              @ offset 0x04
//! 1:  ldr   r4, [r3]
//!     lsls  r4, r4, #31       @ bit 0 into the sign bit
//!     bpl   1b
//!     cmp   r2, #0
//!     beq   2f
//!     ldr   r4, [r1]
//!     str   r4, [r0]
//!     adds  r0, #4
//!     adds  r1, #4
//!     subs  r2, #4
//!     b     1b
//! 2:  movs  r0, #0
//!     bx    lr
//!
//! @ copy_wait_clear16(r0 = destination, r1 = source, r2 = byte count, r3 = status address)
//! @ Before each word and after the last one, waits until bit 16 of [r3] is clear.
//! copy_wait_clear16:          @ offset 0x1E
//! 1:  ldr   r4, [r3]
//!     lsls  r4, r4, #15       @ bit 16 into the sign bit
//!     bmi   1b
//!     cmp   r2, #0
//!     beq   2f
//!     ldr   r4, [r1]
//!     str   r4, [r0]
//!     adds  r0, #4
//!     adds  r1, #4
//!     subs  r2, #4
//!     b     1b
//! 2:  movs  r0, #0
//!     bx    lr
//! ```
//!
//! Both routines use R0 to R4 and no stack. The byte count must be a multiple of four.

/// The machine code, as little-endian words. Load it at a word-aligned RAM address.
pub const CODE: [u32; 14] = [
    0xBE00_BE00,
    0x07E4_681C,
    0x2A00_D5FC,
    0x680C_D005,
    0x3004_6004,
    0x3A04_3104,
    0x2000_E7F4,
    0x681C_4770,
    0xD4FC_03E4,
    0xD005_2A00,
    0x6004_680C,
    0x3104_3004,
    0xE7F4_3A04,
    0x4770_2000,
];

/// Offset of `copy_wait_set` from the load address.
pub const COPY_WAIT_SET: u32 = 0x04;

/// Offset of `copy_wait_clear16` from the load address.
pub const COPY_WAIT_CLEAR16: u32 = 0x1E;

/// Size of the code in bytes.
pub const SIZE: u32 = CODE.len() as u32 * 4;

#[cfg(test)]
mod tests {
    use super::*;

    fn halfword(offset: u32) -> u16 {
        let word = CODE[(offset / 4) as usize];
        if offset.is_multiple_of(4) {
            word as u16
        } else {
            (word >> 16) as u16
        }
    }

    #[test]
    fn entry_points_start_with_the_status_load() {
        // `ldr r4, [r3]` encodes as 0x681C.
        assert_eq!(halfword(COPY_WAIT_SET), 0x681C);
        assert_eq!(halfword(COPY_WAIT_CLEAR16), 0x681C);
    }

    #[test]
    fn code_starts_with_breakpoints_and_ends_with_a_return() {
        assert_eq!(CODE[0], 0xBE00_BE00);
        // `bx lr` encodes as 0x4770.
        assert_eq!(halfword(SIZE - 2), 0x4770);
        assert_eq!(halfword(COPY_WAIT_CLEAR16 - 2), 0x4770);
    }
}
