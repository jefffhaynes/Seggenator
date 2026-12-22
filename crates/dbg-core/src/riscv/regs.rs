//! Register addresses, fields and instruction encodings from the RISC-V Debug
//! Specification (versions 0.13 and 1.0, which share them) and the privileged ISA.

/// Debug Module registers, by their DMI address.
pub mod dm {
    /// `data0`; `data1` to `data11` follow it.
    pub const DATA0: u32 = 0x04;
    /// `dmcontrol`: halt, resume and reset requests, and the hart selection.
    pub const DMCONTROL: u32 = 0x10;
    /// `dmstatus`: the selected harts' state and the module's version.
    pub const DMSTATUS: u32 = 0x11;
    /// `hartinfo`: where the selected hart's `data` registers live.
    pub const HARTINFO: u32 = 0x12;
    /// `abstractcs`: abstract command status, program buffer size and data count.
    pub const ABSTRACTCS: u32 = 0x16;
    /// `command`: writing it starts an abstract command.
    pub const COMMAND: u32 = 0x17;
    /// `abstractauto`: which `data` and `progbuf` accesses repeat the last command.
    pub const ABSTRACTAUTO: u32 = 0x18;
    /// `nextdm`: the DMI address of the next Debug Module, or 0.
    pub const NEXTDM: u32 = 0x1D;
    /// `progbuf0`; `progbuf1` to `progbuf15` follow it.
    pub const PROGBUF0: u32 = 0x20;
    /// `sbcs`: system bus access control and status.
    pub const SBCS: u32 = 0x38;
    /// `sbaddress0`: bits 31:0 of the system bus address.
    pub const SBADDRESS0: u32 = 0x39;
    /// `sbaddress1`: bits 63:32 of the system bus address.
    pub const SBADDRESS1: u32 = 0x3A;
    /// `sbdata0`: bits 31:0 of system bus data.
    pub const SBDATA0: u32 = 0x3C;
    /// `sbdata1`: bits 63:32 of system bus data.
    pub const SBDATA1: u32 = 0x3D;
    /// `haltsum0`: one bit per hart, set while it is halted, for harts 0 to 31.
    pub const HALTSUM0: u32 = 0x40;
}

/// `dmcontrol` fields.
pub mod dmcontrol {
    /// Asks the selected harts to halt.
    pub const HALTREQ: u32 = 1 << 31;
    /// Asks the selected harts to resume.
    pub const RESUMEREQ: u32 = 1 << 30;
    /// Resets the selected harts, where the module supports it.
    pub const HARTRESET: u32 = 1 << 29;
    /// Clears the selected harts' `havereset` flags.
    pub const ACKHAVERESET: u32 = 1 << 28;
    /// Selects the harts in the hart array window as well as `hartsel`.
    pub const HASEL: u32 = 1 << 26;
    /// Makes the selected harts halt as they come out of any reset.
    pub const SETRESETHALTREQ: u32 = 1 << 3;
    /// Cancels [`SETRESETHALTREQ`].
    pub const CLRRESETHALTREQ: u32 = 1 << 2;
    /// Resets the system except the Debug Module.
    pub const NDMRESET: u32 = 1 << 1;
    /// Keeps the Debug Module active; 0 resets it.
    pub const DMACTIVE: u32 = 1 << 0;

    /// The `hartsello` and `hartselhi` fields for hart `index`.
    pub fn hartsel(index: u32) -> u32 {
        ((index & 0x3FF) << 16) | (((index >> 10) & 0x3FF) << 6)
    }

    /// The hart index in a `dmcontrol` value's `hartsello` and `hartselhi` fields.
    pub fn hartsel_of(value: u32) -> u32 {
        ((value >> 16) & 0x3FF) | (((value >> 6) & 0x3FF) << 10)
    }
}

/// `dmstatus` fields.
pub mod dmstatus {
    /// The Debug Module executes `ebreak` after the last program buffer word.
    pub const IMPEBREAK: u32 = 1 << 22;
    /// Every selected hart has been reset since its `havereset` was last acknowledged.
    pub const ALLHAVERESET: u32 = 1 << 19;
    /// Some selected hart has been reset since its `havereset` was last acknowledged.
    pub const ANYHAVERESET: u32 = 1 << 18;
    /// Every selected hart acknowledged the last resume request.
    pub const ALLRESUMEACK: u32 = 1 << 17;
    /// Every selected hart does not exist.
    pub const ALLNONEXISTENT: u32 = 1 << 15;
    /// Some selected hart does not exist.
    pub const ANYNONEXISTENT: u32 = 1 << 14;
    /// Every selected hart is unavailable: powered down, held in reset or similar.
    pub const ALLUNAVAIL: u32 = 1 << 13;
    /// Some selected hart is unavailable.
    pub const ANYUNAVAIL: u32 = 1 << 12;
    /// Every selected hart is running.
    pub const ALLRUNNING: u32 = 1 << 11;
    /// Every selected hart is halted.
    pub const ALLHALTED: u32 = 1 << 9;
    /// The debugger may use the Debug Module.
    pub const AUTHENTICATED: u32 = 1 << 7;
    /// The module supports `setresethaltreq`.
    pub const HASRESETHALTREQ: u32 = 1 << 5;

    /// The `version` field: 2 for debug spec 0.13, 3 for 1.0.
    pub fn version(value: u32) -> u8 {
        (value & 0xF) as u8
    }
}

/// `abstractcs` fields.
pub mod abstractcs {
    /// An abstract command is running.
    pub const BUSY: u32 = 1 << 12;
    /// The `cmderr` field; writing ones clears it.
    pub const CMDERR: u32 = 0x7 << 8;

    /// The number of program buffer words.
    pub fn progbufsize(value: u32) -> usize {
        ((value >> 24) & 0x1F) as usize
    }

    /// The number of `data` registers.
    pub fn datacount(value: u32) -> usize {
        (value & 0xF) as usize
    }

    /// The `cmderr` value: 0 for none.
    pub fn cmderr(value: u32) -> u8 {
        ((value >> 8) & 0x7) as u8
    }
}

/// Abstract commands for the `command` register.
pub mod command {
    /// Access Register, `aarsize` 32 bits.
    pub const SIZE_32: u32 = 2 << 20;
    /// Access Register, `aarsize` 64 bits.
    pub const SIZE_64: u32 = 3 << 20;
    /// Run the program buffer after the transfer.
    pub const POSTEXEC: u32 = 1 << 18;
    /// Carry out the transfer given by `write` and `regno`.
    pub const TRANSFER: u32 = 1 << 17;
    /// Transfer from `data0` into the register, instead of out of it.
    pub const WRITE: u32 = 1 << 16;

    /// An Access Register command (`cmdtype` 0) for `regno` with the given flags.
    pub fn access_register(regno: u16, flags: u32) -> u32 {
        flags | u32::from(regno)
    }

    /// The `aarsize` flag for an `xlen`-bit register.
    pub fn size(xlen: u8) -> u32 {
        if xlen == 64 { SIZE_64 } else { SIZE_32 }
    }
}

/// `sbcs` fields.
pub mod sbcs {
    /// Set when a debugger accessed the bus while it was busy; writing 1 clears it.
    pub const SBBUSYERROR: u32 = 1 << 22;
    /// A system bus access is in progress.
    pub const SBBUSY: u32 = 1 << 21;
    /// Writing `sbaddress0` starts a read.
    pub const SBREADONADDR: u32 = 1 << 20;
    /// Every access adds its size to `sbaddress`.
    pub const SBAUTOINCREMENT: u32 = 1 << 16;
    /// Reading `sbdata0` starts another read.
    pub const SBREADONDATA: u32 = 1 << 15;
    /// The `sberror` field; writing ones clears it.
    pub const SBERROR: u32 = 0x7 << 12;

    /// The `sbversion` field: 1 for debug spec 0.13 and 1.0.
    pub fn version(value: u32) -> u8 {
        ((value >> 29) & 0x7) as u8
    }

    /// Width of system bus addresses in bits; 0 when there is no system bus access.
    pub fn asize(value: u32) -> u8 {
        ((value >> 5) & 0x7F) as u8
    }

    /// Whether accesses of `bytes` bytes (1, 2, 4 or 8) are supported.
    pub fn supports(value: u32, bytes: usize) -> bool {
        let bit = match bytes {
            1 => 0,
            2 => 1,
            4 => 2,
            8 => 3,
            _ => return false,
        };
        value >> bit & 1 != 0
    }

    /// The `sbaccess` field for accesses of `bytes` bytes (1, 2, 4 or 8).
    pub fn access(bytes: usize) -> u32 {
        (bytes.trailing_zeros() & 0x7) << 17
    }

    /// The `sberror` value: 0 for none.
    pub fn error(value: u32) -> u8 {
        ((value >> 12) & 0x7) as u8
    }
}

/// Control and status registers used for debugging.
pub mod csr {
    /// `mstatus`.
    pub const MSTATUS: u16 = 0x300;
    /// `misa`: the base width and the extensions.
    pub const MISA: u16 = 0x301;
    /// `tselect`: which trigger `tdata1` to `tdata3` reach.
    pub const TSELECT: u16 = 0x7A0;
    /// `tdata1`: the selected trigger's type and control bits.
    pub const TDATA1: u16 = 0x7A1;
    /// `tdata2`: the selected trigger's address or data.
    pub const TDATA2: u16 = 0x7A2;
    /// `tdata3`.
    pub const TDATA3: u16 = 0x7A3;
    /// `tinfo`: the trigger types the selected trigger supports, one bit each.
    pub const TINFO: u16 = 0x7A4;
    /// `dcsr`: debug control and status.
    pub const DCSR: u16 = 0x7B0;
    /// `dpc`: the address the hart resumes at.
    pub const DPC: u16 = 0x7B1;
    /// `dscratch0`.
    pub const DSCRATCH0: u16 = 0x7B2;
    /// `dscratch1`.
    pub const DSCRATCH1: u16 = 0x7B3;
    /// `mvendorid`.
    pub const MVENDORID: u16 = 0xF11;
    /// `marchid`.
    pub const MARCHID: u16 = 0xF12;
    /// `mimpid`.
    pub const MIMPID: u16 = 0xF13;
    /// `mhartid`.
    pub const MHARTID: u16 = 0xF14;
}

/// `dcsr` fields.
pub mod dcsr {
    /// `ebreak` in M-mode enters debug mode.
    pub const EBREAKM: u64 = 1 << 15;
    /// `ebreak` in S-mode enters debug mode.
    pub const EBREAKS: u64 = 1 << 13;
    /// `ebreak` in U-mode enters debug mode.
    pub const EBREAKU: u64 = 1 << 12;
    /// Interrupts are enabled while single-stepping.
    pub const STEPIE: u64 = 1 << 11;
    /// Resuming executes one instruction and halts again.
    pub const STEP: u64 = 1 << 2;

    /// The `cause` field: why the hart last entered debug mode.
    pub fn cause(value: u64) -> u8 {
        ((value >> 6) & 0x7) as u8
    }
}

/// Fields of the `mcontrol` (type 2) and `mcontrol6` (type 6) trigger types, which share
/// their low 16 bits.
pub mod trigger {
    /// The trigger type of `mcontrol`.
    pub const TYPE_MCONTROL: u8 = 2;
    /// The trigger type of `mcontrol6`.
    pub const TYPE_MCONTROL6: u8 = 6;
    /// `action` 1: enter debug mode.
    pub const ACTION_DEBUG: u64 = 1 << 12;
    /// The `action` field.
    pub const ACTION_MASK: u64 = 0xF << 12;
    /// Where the `match` field starts: 0 matches the address exactly, 1 a naturally
    /// aligned power-of-two range encoded in `tdata2`.
    pub const MATCH_SHIFT: u32 = 7;
    /// The `match` field.
    pub const MATCH_MASK: u64 = 0xF << 7;
    /// Match in M-mode.
    pub const M: u64 = 1 << 6;
    /// Match in S-mode.
    pub const S: u64 = 1 << 4;
    /// Match in U-mode.
    pub const U: u64 = 1 << 3;
    /// Match instruction fetches.
    pub const EXECUTE: u64 = 1 << 2;
    /// Match stores.
    pub const STORE: u64 = 1 << 1;
    /// Match loads.
    pub const LOAD: u64 = 1 << 0;

    /// The `type` field of a `tdata1` value from an `xlen`-bit hart.
    pub fn type_of(tdata1: u64, xlen: u8) -> u8 {
        ((tdata1 >> (xlen - 4)) & 0xF) as u8
    }

    /// The `type` and `dmode` fields for an `xlen`-bit hart: a trigger only the debugger
    /// may change.
    pub fn header(kind: u8, xlen: u8) -> u64 {
        (u64::from(kind) << (xlen - 4)) | (1 << (xlen - 5))
    }
}

/// Instruction encodings for the program buffer.
pub mod inst {
    /// `ebreak`.
    pub const EBREAK: u32 = 0x0010_0073;
    /// `c.ebreak`, the 16-bit form.
    pub const C_EBREAK: u16 = 0x9002;
    /// `slli x0, x0, 0x1f`, which comes before the `ebreak` of a semihosting call.
    pub const SEMIHOSTING_ENTRY: u32 = 0x01F0_1013;
    /// `srai x0, x0, 7`, which comes after the `ebreak` of a semihosting call.
    pub const SEMIHOSTING_EXIT: u32 = 0x4070_5013;
    /// `fence iorw, iorw`: orders every access before it before every one after it.
    pub const FENCE: u32 = 0x0FF0_000F;
    /// `fence.i`: later instruction fetches see the writes before it.
    pub const FENCE_I: u32 = 0x0000_100F;

    const LOAD: u32 = 0x03;
    const STORE: u32 = 0x23;
    const SYSTEM: u32 = 0x73;

    /// A load of `bytes` (1, 2, 4 or 8) from `0(base)` into `rd`, zero-extended where the
    /// ISA has such a load (`lbu`, `lhu`, `lwu` on RV64; `lw` on RV32).
    pub fn load(rd: u8, base: u8, bytes: usize, xlen: u8) -> u32 {
        let funct3 = match (bytes, xlen) {
            (1, _) => 4,
            (2, _) => 5,
            (4, 64) => 6,
            (4, _) => 2,
            _ => 3,
        };
        (u32::from(base) << 15) | (funct3 << 12) | (u32::from(rd) << 7) | LOAD
    }

    /// A store of the low `bytes` (1, 2, 4 or 8) of `src` to `0(base)`.
    pub fn store(src: u8, base: u8, bytes: usize) -> u32 {
        let funct3 = bytes.trailing_zeros() & 0x3;
        (u32::from(src) << 20) | (u32::from(base) << 15) | (funct3 << 12) | STORE
    }

    /// `csrrs rd, csr, x0`: reads a CSR.
    pub fn csrr(rd: u8, csr: u16) -> u32 {
        (u32::from(csr) << 20) | (2 << 12) | (u32::from(rd) << 7) | SYSTEM
    }

    /// `csrrw x0, csr, rs`: writes a CSR.
    pub fn csrw(csr: u16, rs: u8) -> u32 {
        (u32::from(csr) << 20) | (u32::from(rs) << 15) | (1 << 12) | SYSTEM
    }
}
