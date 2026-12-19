//! Arm Debug Interface: debug ports and access ports (ADIv5 and ADIv6).
//!
//! In ADIv5 an access port is chosen by an 8-bit `APSEL` and its registers occupy a
//! 256-byte window. In ADIv6 access ports live at addresses in a debug-port address space
//! (up to 64 bits wide, reached through `SELECT` and `SELECT1`), each occupying 4 KiB.
//! [`ApAddress`] covers both, and [`DebugPort`] programs `SELECT` accordingly.

mod dp;
mod mem_ap;

pub use dp::{ApAddress, ApOp, DebugPort, DpIdr, DpRegister};
pub use mem_ap::{MemAp, mem_ap_regs};
