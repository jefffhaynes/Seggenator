//! Bench firmware for the STM32N6570-DK, loaded into SRAM by the debugger.
//!
//! It needs nothing from the board but the core: no clocks, pins or peripherals are set
//! up, so it runs at whatever clock the boot ROM left. Over RTT up channel 0 ("Terminal")
//! it prints a line about every 2^27 core cycles (counted by SysTick, or every 2^22 loop
//! iterations if SysTick does not start):
//!
//! ```text
//! tick=12 counter=1610612736 echoed=1
//! ```
//!
//! and answers every line received on down channel 0 with `echo: <line>`. Its globals give
//! a debugger something to read and write by name: [`BENCH_MAGIC`] holds a fixed value and
//! [`BENCH_COUNTER`] counts loop iterations.

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};

/// A fixed value, for checking memory reads by symbol.
#[unsafe(no_mangle)]
#[used]
pub static BENCH_MAGIC: u32 = 0x4E36_B00F;

/// Main-loop iterations so far; it keeps rising while the core runs.
#[unsafe(no_mangle)]
pub static mut BENCH_COUNTER: u32 = 0;

/// Lines echoed back from the down channel.
#[unsafe(no_mangle)]
pub static mut BENCH_ECHOED: u32 = 0;

// Vector table, reset handler and fault handler. The debugger starts the program from
// the vector table at the start of the image: MSP from word 0, PC from word 1.
core::arch::global_asm!(
    ".section .vector_table, \"a\"",
    ".word _stack_top",
    ".word reset",
    ".rept 14",
    ".word fault",
    ".endr",
    "",
    ".section .text.reset, \"ax\"",
    ".global reset",
    ".type reset, %function",
    ".thumb_func",
    "reset:",
    // Interrupts stay off: nothing here uses them, and the boot ROM may have left some
    // pending.
    "    cpsid i",
    // The boot ROM may have set stack limits for its own stack, which would fault ours.
    "    movs r0, #0",
    "    msr MSPLIM, r0",
    "    msr PSPLIM, r0",
    "    ldr r0, =_stack_top",
    "    msr MSP, r0",
    "    bl main",
    "    b .",
    "",
    ".section .text.fault, \"ax\"",
    ".global fault",
    ".type fault, %function",
    ".thumb_func",
    "fault:",
    "    b .",
);

/// SysTick registers, used only as a free-running cycle counter.
const SYST_CSR: *mut u32 = 0xE000_E010 as *mut u32;
const SYST_RVR: *mut u32 = 0xE000_E014 as *mut u32;
const SYST_CVR: *mut u32 = 0xE000_E018 as *mut u32;
/// `SYST_CSR`: enable, processor clock, and the wrap flag (cleared by reading).
const SYST_ENABLE: u32 = 1 << 0;
const SYST_CLKSOURCE: u32 = 1 << 2;
const SYST_COUNTFLAG: u32 = 1 << 16;
/// SysTick wraps every 2^24 cycles; a line goes out every 8 wraps.
const WRAPS_PER_TICK: u32 = 8;
/// Without SysTick, a line goes out every this many loop iterations.
const ITERATIONS_PER_TICK: u32 = 1 << 22;

/// SEGGER RTT control block layout, version 6 and later.
#[repr(C)]
struct RttBuffer {
    name: *const u8,
    buffer: *mut u8,
    size: u32,
    write: u32,
    read: u32,
    flags: u32,
}

#[repr(C)]
struct RttControlBlock {
    id: [u8; 16],
    max_up: i32,
    max_down: i32,
    up: [RttBuffer; 1],
    down: [RttBuffer; 1],
}

const UP_SIZE: usize = 1024;
const DOWN_SIZE: usize = 64;

static mut UP_BUFFER: [u8; UP_SIZE] = [0; UP_SIZE];
static mut DOWN_BUFFER: [u8; DOWN_SIZE] = [0; DOWN_SIZE];

/// The control block a host finds by this symbol or by scanning RAM for its id.
#[unsafe(no_mangle)]
static mut _SEGGER_RTT: RttControlBlock = RttControlBlock {
    id: *b"SEGGER RTT\0\0\0\0\0\0",
    max_up: 1,
    max_down: 1,
    up: [RttBuffer {
        name: c"Terminal".as_ptr().cast(),
        buffer: addr_of_mut!(UP_BUFFER).cast(),
        size: UP_SIZE as u32,
        write: 0,
        read: 0,
        // No blocking: a line that does not fit is dropped.
        flags: 0,
    }],
    down: [RttBuffer {
        name: c"Terminal".as_ptr().cast(),
        buffer: addr_of_mut!(DOWN_BUFFER).cast(),
        size: DOWN_SIZE as u32,
        write: 0,
        read: 0,
        flags: 0,
    }],
};

/// Writes `bytes` to up channel 0 if they all fit, else drops them.
fn rtt_write(bytes: &[u8]) {
    // SAFETY: only this function writes the up buffer and its write offset; the host
    // writes only the read offset, which is read once here.
    unsafe {
        let up = addr_of_mut!(_SEGGER_RTT.up[0]);
        let size = UP_SIZE as u32;
        let write = read_volatile(addr_of!((*up).write));
        let read = read_volatile(addr_of!((*up).read));
        let free = if read > write {
            read - write - 1
        } else {
            size - 1 - (write - read)
        };
        if bytes.len() as u32 > free {
            return;
        }
        let buffer = addr_of_mut!(UP_BUFFER).cast::<u8>();
        let mut at = write;
        for &b in bytes {
            write_volatile(buffer.add(at as usize), b);
            at = (at + 1) % size;
        }
        // The data must land before the host sees the new offset.
        fence(Ordering::SeqCst);
        write_volatile(addr_of_mut!((*up).write), at);
    }
}

/// Takes one byte from down channel 0, if the host sent any.
fn rtt_read_byte() -> Option<u8> {
    // SAFETY: only this function writes the down buffer's read offset; the host writes
    // the data and the write offset, which is read once here.
    unsafe {
        let down = addr_of_mut!(_SEGGER_RTT.down[0]);
        let write = read_volatile(addr_of!((*down).write));
        let read = read_volatile(addr_of!((*down).read));
        if write == read {
            return None;
        }
        fence(Ordering::SeqCst);
        let b = read_volatile(addr_of!(DOWN_BUFFER).cast::<u8>().add(read as usize));
        write_volatile(addr_of_mut!((*down).read), (read + 1) % DOWN_SIZE as u32);
        Some(b)
    }
}

/// A line being built, with no allocation.
struct Line {
    bytes: [u8; 96],
    len: usize,
}

impl Line {
    const fn new() -> Self {
        Self {
            bytes: [0; 96],
            len: 0,
        }
    }

    fn push(&mut self, s: &[u8]) -> &mut Self {
        for &b in s {
            if self.len < self.bytes.len() {
                self.bytes[self.len] = b;
                self.len += 1;
            }
        }
        self
    }

    fn number(&mut self, mut n: u32) -> &mut Self {
        let mut digits = [0u8; 10];
        let mut i = digits.len();
        loop {
            i -= 1;
            digits[i] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        self.push(&digits[i..])
    }

    fn send(&mut self) {
        rtt_write(&self.bytes[..self.len]);
        self.len = 0;
    }
}

#[unsafe(no_mangle)]
extern "C" fn main() -> ! {
    // SAFETY: SysTick is free (interrupts are off and nothing else uses it).
    unsafe {
        write_volatile(SYST_RVR, 0x00FF_FFFF);
        write_volatile(SYST_CVR, 0);
        write_volatile(SYST_CSR, SYST_ENABLE | SYST_CLKSOURCE);
    }
    // SAFETY: as above.
    let systick = unsafe { read_volatile(SYST_CSR) } & SYST_ENABLE != 0;
    let mut line = Line::new();
    line.push(b"n6-rtt-bench started\n").send();
    let mut tick = 0u32;
    let mut wraps = 0u32;
    let mut input = Line::new();
    loop {
        // SAFETY: main is the only code that runs; the debugger reads it.
        let counter = unsafe {
            let c = read_volatile(addr_of!(BENCH_COUNTER)).wrapping_add(1);
            write_volatile(addr_of_mut!(BENCH_COUNTER), c);
            c
        };
        let due = if systick {
            // SAFETY: reading SysTick's control register only clears its wrap flag.
            if unsafe { read_volatile(SYST_CSR) } & SYST_COUNTFLAG != 0 {
                wraps += 1;
            }
            wraps == WRAPS_PER_TICK
        } else {
            counter % ITERATIONS_PER_TICK == 0
        };
        if due {
            wraps = 0;
            tick += 1;
            // SAFETY: as above.
            let echoed = unsafe { read_volatile(addr_of!(BENCH_ECHOED)) };
            line.push(b"tick=")
                .number(tick)
                .push(b" counter=")
                .number(counter)
                .push(b" echoed=")
                .number(echoed)
                .push(b"\n")
                .send();
        }
        while let Some(b) = rtt_read_byte() {
            if b == b'\n' || b == b'\r' {
                if input.len > 0 {
                    line.push(b"echo: ")
                        .push(&input.bytes[..input.len])
                        .push(b"\n")
                        .send();
                    input.len = 0;
                    // SAFETY: as above.
                    unsafe {
                        let e = read_volatile(addr_of!(BENCH_ECHOED)) + 1;
                        write_volatile(addr_of_mut!(BENCH_ECHOED), e);
                    }
                }
            } else {
                input.push(&[b]);
            }
        }
    }
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {}
}
