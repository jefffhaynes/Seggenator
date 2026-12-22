//! ST-LINK: STMicroelectronics' debug probe protocol, as spoken by the ST-LINK/V2,
//! ST-LINK/V2-1 and STLINK-V3 probes, stand-alone and on ST's development boards.
//!
//! Every exchange is a 16-byte command block on the probe's bulk OUT endpoint, followed by
//! data in one direction or the other. Unlike CMSIS-DAP, the probe runs the SWD protocol
//! itself: it does the JTAG-to-SWD switch when it enters SWD mode, writes `SELECT`, reads
//! posted results back from `RDBUFF` and retries WAIT answers. The host names debug-port
//! and access-port registers by number (`READ_DAP_REG`, `WRITE_DAP_REG`) and moves memory
//! through a MEM-AP in blocks (`READMEM_32BIT`, `WRITEMEM_32BIT`). This module only builds
//! and parses commands, over any [`StLinkTransport`]; `usb_stlink` (feature `usb`)
//! carries them on the probe's USB bulk endpoints, and [`sim`] emulates a probe for tests.
//!
//! [`StLink`] implements [`Probe`] on that:
//!
//! - `SELECT` is kept on the host and never sent: each register command carries the
//!   access port and register it means, and the probe selects them itself.
//! - Banked debug-port registers (`TARGETID`, `DLPIDR` and the rest) go to the probe with
//!   their bank in bits 7:4 of the register number.
//! - Access-port registers go by `APSEL` and register offset. The probe must open an access
//!   port before it is used (`INIT_AP`); this happens on first use. Reading an access
//!   port's `IDR` needs no opening, so that access ports can be scanned.
//! - A `TAR` write followed by `DRW` reads or writes, through a MEM-AP whose `CSW` asks for
//!   32-bit accesses with auto-increment, becomes one memory command instead of one
//!   command per word. Later `TAR` writes that continue at the next word, as at each 1 KiB
//!   auto-increment boundary, join the same run, and a run goes in commands of up to
//!   6 KiB, the probe's buffer. Writes to `CSW` stay on the host until an access needs
//!   them, since memory commands carry `CSW` themselves.
//! - A single access-port write is not checked by the probe before it answers; a batch
//!   that ends with one reads `RDBUFF` afterwards so that a failed write is reported.
//! - Not supported: ADIv6 access ports (the probe addresses access ports by number only),
//!   multi-drop SWD (`TARGETSEL`), JTAG, and raw SWJ sequences. [`Probe::swj_sequence`]
//!   does nothing, since the probe sends its own line resets when it enters SWD mode.
//!
//! Firmware V2J32 (ST-LINK/V2 and V2-1) or V3J2 (STLINK-V3) or later is required, for
//! banked debug-port registers and for memory commands that take an access port and
//! `CSW`. Older firmware is refused when the probe is opened; STM32CubeProgrammer updates
//! it.
//!
//! The command codes and data layouts follow ST's probes as documented by open-source
//! drivers that talk to them.

use std::time::Duration;

use dseg_proto::{
    Access, Ack, Capabilities, FirmwareVersion, Port, ProbeInfo, Status, TransferOp, Wire,
};

use crate::probe::ProbeDetails;
use crate::{Error, Probe, Result};

pub mod sim;

/// Moves ST-LINK commands between the host and a probe.
pub trait StLinkTransport {
    /// Sends the 16-byte `command`, then `data_out` if it is not empty, then reads exactly
    /// `data_in.len()` bytes of answer if it is not empty.
    fn command(&mut self, command: &[u8; 16], data_out: &[u8], data_in: &mut [u8]) -> Result<()>;
}

impl<T: StLinkTransport + ?Sized> StLinkTransport for &mut T {
    fn command(&mut self, command: &[u8; 16], data_out: &[u8], data_in: &mut [u8]) -> Result<()> {
        (**self).command(command, data_out, data_in)
    }
}

impl<T: StLinkTransport + ?Sized> StLinkTransport for Box<T> {
    fn command(&mut self, command: &[u8; 16], data_out: &[u8], data_in: &mut [u8]) -> Result<()> {
        (**self).command(command, data_out, data_in)
    }
}

/// Command codes: the first byte of a command block, and for [`DEBUG`](cmd::DEBUG) the
/// second.
#[allow(missing_docs)]
pub mod cmd {
    pub const GET_VERSION: u8 = 0xF1;
    pub const DEBUG: u8 = 0xF2;
    pub const DFU: u8 = 0xF3;
    pub const SWIM: u8 = 0xF4;
    pub const GET_CURRENT_MODE: u8 = 0xF5;
    pub const GET_TARGET_VOLTAGE: u8 = 0xF7;
    pub const GET_VERSION_EX: u8 = 0xFB;

    pub const DFU_EXIT: u8 = 0x07;
    pub const SWIM_EXIT: u8 = 0x01;

    pub const READMEM_32BIT: u8 = 0x07;
    pub const WRITEMEM_32BIT: u8 = 0x08;
    pub const ENTER: u8 = 0x30;
    pub const EXIT: u8 = 0x21;
    pub const DRIVE_NRST: u8 = 0x3C;
    pub const GETLASTRWSTATUS2: u8 = 0x3E;
    pub const SWD_SET_FREQ: u8 = 0x43;
    pub const READ_DAP_REG: u8 = 0x45;
    pub const WRITE_DAP_REG: u8 = 0x46;
    pub const INIT_AP: u8 = 0x4B;
    pub const CLOSE_AP_DBG: u8 = 0x4C;
    pub const SET_COM_FREQ: u8 = 0x61;
    pub const GET_COM_FREQ: u8 = 0x62;

    /// Argument of [`ENTER`]: SWD, without touching the reset line.
    pub const ENTER_SWD_NO_RESET: u8 = 0xA3;
    /// `port` of [`READ_DAP_REG`] and [`WRITE_DAP_REG`] that means the debug port.
    pub const DEBUG_PORT: u16 = 0xFFFF;
}

/// Status codes in the first byte of an answer.
#[allow(missing_docs)]
pub mod status {
    pub const OK: u8 = 0x80;
    pub const FAULT: u8 = 0x81;
    pub const NO_DEVICE_CONNECTED: u8 = 0x05;
    pub const JTAG_GET_IDCODE_ERROR: u8 = 0x09;
    pub const JTAG_WRITE_ERROR: u8 = 0x0C;
    pub const JTAG_WRITE_VERIF_ERROR: u8 = 0x0D;
    pub const SWD_AP_WAIT: u8 = 0x10;
    pub const SWD_AP_FAULT: u8 = 0x11;
    pub const SWD_AP_ERROR: u8 = 0x12;
    pub const SWD_AP_PARITY_ERROR: u8 = 0x13;
    pub const SWD_DP_WAIT: u8 = 0x14;
    pub const SWD_DP_FAULT: u8 = 0x15;
    pub const SWD_DP_ERROR: u8 = 0x16;
    pub const SWD_DP_PARITY_ERROR: u8 = 0x17;
    pub const SWD_AP_WDATA_ERROR: u8 = 0x18;
    pub const SWD_AP_STICKY_ERROR: u8 = 0x19;
    pub const SWD_AP_STICKYORUN_ERROR: u8 = 0x1A;
    pub const BAD_AP_ERROR: u8 = 0x1D;
    pub const UNKNOWN_COMMAND: u8 = 0x42;
}

/// `GET_CURRENT_MODE` answers.
#[allow(missing_docs)]
pub mod mode {
    pub const DFU: u8 = 0x00;
    pub const MASS: u8 = 0x01;
    pub const DEBUG: u8 = 0x02;
    pub const SWIM: u8 = 0x03;
    pub const BOOTLOADER: u8 = 0x04;
}

/// USB product ids of ST-LINK probes that speak this protocol.
pub mod pid {
    /// ST-LINK/V2.
    pub const V2: u16 = 0x3748;
    /// ST-LINK/V2-1, as on Nucleo and Discovery boards.
    pub const V2_1: u16 = 0x374B;
    /// ST-LINK/V2-1 without the mass-storage interface.
    pub const V2_1_NO_MSD: u16 = 0x3752;
    /// STLINK-V3E (on-board, as on the STM32N6570-DK) and STLINK-V3SET.
    pub const V3E: u16 = 0x374E;
    /// STLINK-V3S.
    pub const V3S: u16 = 0x374F;
    /// STLINK-V3 with two virtual COM ports.
    pub const V3_2VCP: u16 = 0x3753;
    /// STLINK-V3E without the mass-storage interface.
    pub const V3E_NO_MSD: u16 = 0x3754;
    /// STLINK-V3PWR.
    pub const V3PWR: u16 = 0x3757;
    /// Every product id above.
    pub const ALL: &[u16] = &[V2, V2_1, V2_1_NO_MSD, V3E, V3S, V3_2VCP, V3E_NO_MSD, V3PWR];
}

/// ST's USB vendor id.
pub const VENDOR_ID: u16 = 0x0483;

/// Whether a USB device with these ids is an ST-LINK this module can drive.
pub fn is_stlink(vendor_id: u16, product_id: u16) -> bool {
    vendor_id == VENDOR_ID && pid::ALL.contains(&product_id)
}

/// `CTRL/STAT.ORUNDETECT`. The probe handles overrun itself and fails if it is set.
const CTRL_ORUNDETECT: u32 = 1 << 0;

/// MEM-AP register offsets.
const AP_CSW: u16 = 0x00;
const AP_TAR: u16 = 0x04;
const AP_DRW: u16 = 0x0C;
const AP_IDR: u16 = 0xFC;

/// Largest memory command sent: the probe's buffer for 16- and 32-bit memory commands.
///
/// In SWD mode the probe does not rely on `TAR` auto-increment across a 1 KiB boundary,
/// so one memory command can cross several: the `TAR` writes a MEM-AP layer puts at each
/// boundary are folded into the command (see [`StLink::memory_run`]).
const MAX_MEMORY_BYTES: usize = 6144;

/// SWD clock cycles allowed for each word of a memory command when sizing commands to
/// the clock: three transfers of 46 cycles, for the `TAR` writes and `RDBUFF` reads the
/// probe may add to each `DRW` access.
const MEMORY_CYCLES_PER_WORD: u64 = 3 * 46;

/// Longest a memory command is allowed to keep the probe busy, well inside the USB
/// transport's timeout.
const MEMORY_COMMAND_BUDGET_MS: u64 = 500;

/// How often a command answered with WAIT is sent again, with a delay that doubles from
/// 1 ms each time.
const WAIT_RETRIES: u32 = 8;

/// SWD clocks of ST-LINK/V2 firmware, in kHz, with their `SWD_SET_FREQ` divisors.
const V2_SWD_CLOCKS: &[(u32, u16)] = &[
    (4000, 0),
    (1800, 1),
    (1200, 2),
    (950, 3),
    (480, 7),
    (240, 15),
    (125, 31),
    (100, 40),
    (50, 79),
    (25, 158),
    (15, 265),
    (5, 798),
];

/// Firmware version of an ST-LINK, as `GET_VERSION` (and on V3 `GET_VERSION_EX`)
/// report it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct StLinkVersion {
    /// Hardware generation: 2 for ST-LINK/V2 and V2-1, 3 for STLINK-V3, 4 for
    /// STLINK-V3PWR.
    pub stlink: u8,
    /// Version of the JTAG/SWD part of the firmware (the number after `J`).
    pub jtag: u8,
    /// Version of the SWIM part (the number after `S`), 0 if absent.
    pub swim: u8,
    /// Version of the mass-storage part (the number after `M`), 0 if absent.
    pub msd: u8,
    /// Version of the bridge part (the number after `B`), 0 if absent.
    pub bridge: u8,
    /// USB vendor id the probe reports.
    pub vendor_id: u16,
    /// USB product id the probe reports.
    pub product_id: u16,
}

impl StLinkVersion {
    /// Parses the 6-byte `GET_VERSION` answer: a big-endian word with the generation in
    /// bits 15:12 and two 6-bit fields, then the vendor and product ids.
    pub fn from_get_version(answer: &[u8; 6]) -> Self {
        let word = u16::from_be_bytes([answer[0], answer[1]]);
        let v = (word >> 12) as u8;
        let x = ((word >> 6) & 0x3F) as u8;
        let y = (word & 0x3F) as u8;
        let vendor_id = u16::from_le_bytes([answer[2], answer[3]]);
        let product_id = u16::from_le_bytes([answer[4], answer[5]]);
        let (jtag, swim, msd) = match product_id {
            // On V2-1, the second field is the mass-storage version, unless the probe is
            // an STM8 one with only SWIM.
            pid::V2_1 | pid::V2_1_NO_MSD => {
                if (x <= 22 && y == 7) || (x >= 25 && (7..=12).contains(&y)) {
                    (0, y, x)
                } else {
                    (x, 0, y)
                }
            }
            _ => (x, y, 0),
        };
        Self {
            stlink: v,
            jtag,
            swim,
            msd,
            bridge: 0,
            vendor_id,
            product_id,
        }
    }

    /// Whether the generation reports its versions only through `GET_VERSION_EX`.
    fn needs_extended(answer: &[u8; 6]) -> bool {
        let word = u16::from_be_bytes([answer[0], answer[1]]);
        (word >> 12) >= 3 && word & 0x0FFF == 0
    }

    /// Parses the 12-byte `GET_VERSION_EX` answer of STLINK-V3 and later.
    pub fn from_get_version_ex(answer: &[u8; 12]) -> Self {
        Self {
            stlink: answer[0],
            swim: answer[1],
            jtag: answer[2],
            msd: answer[3],
            bridge: answer[4],
            vendor_id: u16::from_le_bytes([answer[8], answer[9]]),
            product_id: u16::from_le_bytes([answer[10], answer[11]]),
        }
    }

    /// Whether the firmware has what [`StLink`] needs: banked debug-port registers, access
    /// ports other than 0, and memory commands that take `CSW` (V2J32, V3J2, or V3PWR).
    pub fn is_supported(&self) -> bool {
        match self.stlink {
            2 => self.jtag >= 32,
            3 => self.jtag >= 2,
            4.. => true,
            _ => false,
        }
    }

    /// Whether the clock is set with `SET_COM_FREQ` in kHz (V3 and later) instead of a
    /// divisor.
    pub fn sets_clock_in_khz(&self) -> bool {
        self.stlink >= 3
    }

    /// The version as ST writes it, such as `V3J15M7B5S1`.
    pub fn text(&self) -> String {
        let mut text = format!("V{}", self.stlink);
        if self.jtag != 0 || self.msd == 0 {
            text += &format!("J{}", self.jtag);
        }
        if self.msd != 0 {
            text += &format!("M{}", self.msd);
        }
        if self.bridge != 0 {
            text += &format!("B{}", self.bridge);
        }
        if self.swim != 0 || self.msd == 0 {
            text += &format!("S{}", self.swim);
        }
        text
    }
}

/// Why a command failed: an acknowledge the caller reports for the transfer it was
/// running, or another error.
#[derive(Debug)]
enum Failure {
    Ack(Ack),
    Other(Error),
}

impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Failure::Other(e)
    }
}

type Answer<T> = std::result::Result<T, Failure>;

/// Maps an answer's status byte to success or the acknowledge it stands for.
fn check(code: u8) -> Answer<()> {
    use status::*;
    match code {
        OK | JTAG_WRITE_VERIF_ERROR => Ok(()),
        SWD_AP_WAIT | SWD_DP_WAIT => Err(Failure::Ack(Ack::Wait)),
        FAULT
        | SWD_AP_FAULT
        | SWD_DP_FAULT
        | SWD_AP_WDATA_ERROR
        | SWD_AP_STICKY_ERROR
        | SWD_AP_STICKYORUN_ERROR
        | BAD_AP_ERROR => Err(Failure::Ack(Ack::Fault)),
        SWD_AP_PARITY_ERROR | SWD_DP_PARITY_ERROR => Err(Failure::Ack(Ack::ParityError)),
        SWD_AP_ERROR
        | SWD_DP_ERROR
        | NO_DEVICE_CONNECTED
        | JTAG_GET_IDCODE_ERROR
        | JTAG_WRITE_ERROR => Err(Failure::Ack(Ack::NoResponse)),
        UNKNOWN_COMMAND => Err(Failure::Other(Error::Unsupported(
            "the ST-LINK firmware does not know a command it was sent; update it with \
             STM32CubeProgrammer",
        ))),
        other => Err(Failure::Other(Error::Target(format!(
            "the ST-LINK answered with status {other:#04x}"
        )))),
    }
}

/// What the host knows about one access port.
#[derive(Clone, Copy, Debug, Default)]
struct ApState {
    /// Opened with `INIT_AP`.
    open: bool,
    /// Last `CSW` value written by the host.
    csw: Option<u32>,
    /// Whether the access port's `CSW` may differ from [`csw`](Self::csw): the write is
    /// still on the host, or a memory command changed it.
    csw_stale: bool,
}

/// An ST-LINK over a [`StLinkTransport`]. See the [module docs](self).
#[derive(Debug)]
pub struct StLink<T> {
    transport: T,
    version: StLinkVersion,
    product: Option<String>,
    serial_number: Option<String>,
    connected: Option<Wire>,
    /// `SELECT` as the host last wrote it.
    select: u32,
    /// The debug port is DPv3 (ADIv6), whose access ports this probe cannot reach.
    adiv6: bool,
    aps: Box<[ApState; 256]>,
    /// Index, within the running batch, of a single access-port write that the probe has
    /// not yet confirmed.
    unconfirmed_write: Option<usize>,
    /// SWD clock last set, in Hz; `None` until [`set_clock`](Probe::set_clock).
    clock_hz: Option<u32>,
}

/// A run of `DRW` accesses that memory commands carry; see [`StLink::memory_run`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MemoryRun {
    apsel: u8,
    csw: u32,
    /// Address of the first word.
    tar: u32,
    reading: bool,
    /// Operations of the batch the run takes, from its first `TAR` write to its last `DRW`
    /// access.
    len: usize,
}

impl<T: StLinkTransport> StLink<T> {
    /// Opens the protocol on `transport`: reads the firmware version, refuses firmware too
    /// old to drive, and leaves whatever mode the probe was left in (DFU, or debug from a
    /// tool that quit without closing).
    ///
    /// `product` and `serial_number` come from the USB descriptors, for
    /// [`details`](Probe::details).
    pub fn new(
        transport: T,
        product: Option<String>,
        serial_number: Option<String>,
    ) -> Result<Self> {
        let mut link = Self {
            transport,
            version: StLinkVersion::default(),
            product,
            serial_number,
            connected: None,
            select: 0,
            adiv6: false,
            aps: Box::new([ApState::default(); 256]),
            unconfirmed_write: None,
            clock_hz: None,
        };
        link.version = link.read_version()?;
        if !link.version.is_supported() {
            return Err(Error::Unsupported(
                "this ST-LINK's firmware is too old (V2J32 or V3J2 or later is needed); \
                 update it with STM32CubeProgrammer or ST's ST-LINK upgrade tool",
            ));
        }
        link.leave_current_mode()?;
        Ok(link)
    }

    /// The firmware version.
    pub fn version(&self) -> StLinkVersion {
        self.version
    }

    /// The transport.
    pub fn transport(&mut self) -> &mut T {
        &mut self.transport
    }

    /// Returns the transport.
    pub fn into_transport(self) -> T {
        self.transport
    }

    fn read_version(&mut self) -> Result<StLinkVersion> {
        let mut answer = [0u8; 6];
        self.transport
            .command(&block(&[cmd::GET_VERSION]), &[], &mut answer)?;
        if StLinkVersion::needs_extended(&answer) {
            let mut ex = [0u8; 12];
            self.transport
                .command(&block(&[cmd::GET_VERSION_EX]), &[], &mut ex)?;
            return Ok(StLinkVersion::from_get_version_ex(&ex));
        }
        Ok(StLinkVersion::from_get_version(&answer))
    }

    /// The probe's current mode, from `GET_CURRENT_MODE`.
    pub fn current_mode(&mut self) -> Result<u8> {
        let mut answer = [0u8; 2];
        self.transport
            .command(&block(&[cmd::GET_CURRENT_MODE]), &[], &mut answer)?;
        Ok(answer[0])
    }

    fn leave_current_mode(&mut self) -> Result<()> {
        let leave: &[u8] = match self.current_mode()? {
            mode::DFU => &[cmd::DFU, cmd::DFU_EXIT],
            mode::DEBUG => &[cmd::DEBUG, cmd::EXIT],
            mode::SWIM => &[cmd::SWIM, cmd::SWIM_EXIT],
            _ => return Ok(()),
        };
        self.transport.command(&block(leave), &[], &mut [])
    }

    /// Sends a command whose answer starts with a status byte, sending it again while the
    /// answer is WAIT. Returns the answer.
    fn checked(&mut self, command: &[u8], data_out: &[u8], answer_len: usize) -> Answer<Vec<u8>> {
        let mut retries = 0;
        loop {
            match self.checked_once(command, data_out, answer_len) {
                Err(Failure::Ack(Ack::Wait)) if retries < WAIT_RETRIES => {
                    std::thread::sleep(Duration::from_millis(1 << retries));
                    retries += 1;
                }
                outcome => return outcome,
            }
        }
    }

    /// Sends a command whose answer starts with a status byte once. Returns the answer.
    fn checked_once(
        &mut self,
        command: &[u8],
        data_out: &[u8],
        answer_len: usize,
    ) -> Answer<Vec<u8>> {
        let mut answer = vec![0u8; answer_len.max(2)];
        self.transport
            .command(&block(command), data_out, &mut answer)?;
        check(answer[0]).map(|()| answer)
    }

    fn read_dap(&mut self, port: u16, register: u16) -> Answer<u32> {
        let [p0, p1] = port.to_le_bytes();
        let [r0, r1] = register.to_le_bytes();
        let answer = self.checked(&[cmd::DEBUG, cmd::READ_DAP_REG, p0, p1, r0, r1], &[], 8)?;
        Ok(u32::from_le_bytes([
            answer[4], answer[5], answer[6], answer[7],
        ]))
    }

    fn write_dap(&mut self, port: u16, register: u16, value: u32) -> Answer<()> {
        let [p0, p1] = port.to_le_bytes();
        let [r0, r1] = register.to_le_bytes();
        let [v0, v1, v2, v3] = value.to_le_bytes();
        self.checked(
            &[
                cmd::DEBUG,
                cmd::WRITE_DAP_REG,
                p0,
                p1,
                r0,
                r1,
                v0,
                v1,
                v2,
                v3,
            ],
            &[],
            2,
        )
        .map(drop)
    }

    /// Opens access port `apsel` with `INIT_AP` unless it is open.
    fn open_ap(&mut self, apsel: u8) -> Answer<()> {
        if self.aps[usize::from(apsel)].open {
            return Ok(());
        }
        self.checked(&[cmd::DEBUG, cmd::INIT_AP, apsel], &[], 2)?;
        self.aps[usize::from(apsel)] = ApState {
            open: true,
            csw: None,
            csw_stale: false,
        };
        Ok(())
    }

    /// The last memory command's status, from `GETLASTRWSTATUS2`. Never sent twice: the
    /// probe forgets the status once it has answered.
    fn memory_status(&mut self) -> Answer<()> {
        self.checked_once(&[cmd::DEBUG, cmd::GETLASTRWSTATUS2], &[], 12)
            .map(drop)
    }

    /// One debug-port operation. `SELECT` writes stay on the host.
    fn dp_op(&mut self, address: u8, access: Access) -> Answer<Option<u32>> {
        match (address, access) {
            (0x8, Access::Write(value)) => {
                self.select = value;
                Ok(None)
            }
            (0xC, Access::Write(_)) => Err(Failure::Other(Error::Unsupported(
                "an ST-LINK cannot select a debug port on a multi-drop SWD bus",
            ))),
            _ => {
                // Address 0x0 writes reach ABORT and address 0x8 and 0xC reads reach RESEND
                // and RDBUFF whatever the bank; the rest follow DPBANKSEL.
                let banked = address == 0x4 || (address == 0x0 && access == Access::Read);
                let bank = if banked { self.select & 0xF } else { 0 };
                let register = (bank << 4) as u16 | u16::from(address);
                match access {
                    Access::Read => {
                        let value = self.read_dap(cmd::DEBUG_PORT, register)?;
                        if register == 0x0 {
                            // DPIDR: version 3 is ADIv6.
                            self.adiv6 = (value >> 12) & 0xF == 3;
                        }
                        Ok(Some(value))
                    }
                    Access::Write(value) => {
                        let value = if register == 0x4 {
                            value & !CTRL_ORUNDETECT
                        } else {
                            value
                        };
                        self.write_dap(cmd::DEBUG_PORT, register, value)?;
                        Ok(None)
                    }
                }
            }
        }
    }

    fn apsel(&self) -> u8 {
        (self.select >> 24) as u8
    }

    /// The access-port register a transfer at `address` (`A[3:2]`) reaches under the
    /// current `SELECT`.
    fn ap_register(&self, address: u8) -> u16 {
        (self.select & 0xF0) as u16 | u16::from(address & 0xC)
    }

    fn refuse_adiv6(&self) -> Answer<()> {
        if self.adiv6 {
            return Err(Failure::Other(Error::Unsupported(
                "an ST-LINK cannot reach ADIv6 access ports (this debug port is DPv3)",
            )));
        }
        Ok(())
    }

    /// Writes the host's `CSW` to the access port if the port's may differ.
    fn sync_csw(&mut self, apsel: u8) -> Answer<()> {
        let state = self.aps[usize::from(apsel)];
        if let (true, Some(csw)) = (state.csw_stale, state.csw) {
            self.write_dap(u16::from(apsel), AP_CSW, csw)?;
            self.aps[usize::from(apsel)].csw_stale = false;
        }
        Ok(())
    }

    /// One access-port register operation.
    fn ap_op(&mut self, address: u8, access: Access) -> Answer<Option<u32>> {
        self.refuse_adiv6()?;
        let apsel = self.apsel();
        let register = self.ap_register(address);
        if register != AP_IDR {
            self.open_ap(apsel)?;
        }
        let port = u16::from(apsel);
        match (register, access) {
            (AP_CSW, Access::Write(value)) => {
                // Kept until an access needs it: memory commands carry CSW themselves.
                let state = &mut self.aps[usize::from(apsel)];
                state.csw = Some(value);
                state.csw_stale = true;
                Ok(None)
            }
            (_, Access::Read) => {
                if register != AP_IDR {
                    self.sync_csw(apsel)?;
                }
                self.read_dap(port, register).map(Some)
            }
            (_, Access::Write(value)) => {
                self.sync_csw(apsel)?;
                self.write_dap(port, register, value)?;
                Ok(None)
            }
        }
    }

    /// If `ops` starts with a `TAR` write followed by `DRW` accesses that memory commands
    /// can carry (32-bit accesses with single auto-increment), returns that run.
    ///
    /// The run goes on through each later `TAR` write that points at the word after the
    /// run so far and is followed by more `DRW` accesses in the same direction, which is
    /// how a MEM-AP layer crosses a 1 KiB auto-increment boundary: the probe needs no
    /// `TAR` write there (see [`MAX_MEMORY_BYTES`]), so the whole run can go in memory
    /// commands of up to that size instead of one per 1 KiB.
    fn memory_run(&self, ops: &[TransferOp]) -> Option<MemoryRun> {
        let first = ops.first()?;
        if self.adiv6 || first.port != Port::Ap || self.ap_register(first.address) != AP_TAR {
            return None;
        }
        let Access::Write(tar) = first.access else {
            return None;
        };
        let apsel = self.apsel();
        let csw = self.aps[usize::from(apsel)].csw?;
        // Size 32 bits, single auto-increment.
        if csw & 0x7 != 0b010 || (csw >> 4) & 0x3 != 0b01 || tar % 4 != 0 {
            return None;
        }
        let reading = ops.get(1)?.is_read();
        let is_drw = |op: &TransferOp| {
            op.port == Port::Ap && self.ap_register(op.address) == AP_DRW && op.is_read() == reading
        };
        let is_tar = |op: &TransferOp, value: u32| {
            op.port == Port::Ap
                && self.ap_register(op.address) == AP_TAR
                && op.access == Access::Write(value)
        };
        let mut len = 1;
        let mut next = tar;
        loop {
            let count = ops[len..].iter().take_while(|op| is_drw(op)).count();
            if count == 0 {
                break;
            }
            len += count;
            let Some(after) = u32::try_from(4 * count)
                .ok()
                .and_then(|bytes| next.checked_add(bytes))
            else {
                break;
            };
            next = after;
            match ops.get(len..len + 2) {
                Some([t, d]) if is_tar(t, next) && is_drw(d) => len += 1,
                _ => break,
            }
        }
        (len > 1).then_some(MemoryRun {
            apsel,
            csw,
            tar,
            reading,
            len,
        })
    }

    /// Bytes in one memory command: [`MAX_MEMORY_BYTES`], or less at a slow clock, so
    /// that no command keeps the probe busy past [`MEMORY_COMMAND_BUDGET_MS`]; never less
    /// than one 1 KiB block.
    fn memory_command_bytes(&self) -> usize {
        let Some(hz) = self.clock_hz else {
            return MAX_MEMORY_BYTES;
        };
        let words = u64::from(hz) * MEMORY_COMMAND_BUDGET_MS / 1000 / MEMORY_CYCLES_PER_WORD;
        let bytes = usize::try_from(4 * words).unwrap_or(MAX_MEMORY_BYTES);
        bytes.clamp(1024, MAX_MEMORY_BYTES)
    }

    /// Runs `ops`, a run found by [`memory_run`](Self::memory_run), as memory commands.
    ///
    /// On failure, also returns how many of `ops` are done: those up to the first `DRW`
    /// access of the command that failed. The first `TAR` write counts as done, since
    /// every command carries the address.
    fn memory_command(
        &mut self,
        run: MemoryRun,
        ops: &[TransferOp],
        reads: &mut Vec<u32>,
    ) -> std::result::Result<(), (usize, Failure)> {
        // Where the DRW accesses are in `ops`; the TAR writes between them are carried by
        // the commands' addresses.
        let data: Vec<usize> = (1..ops.len())
            .filter(|&i| self.ap_register(ops[i].address) == AP_DRW)
            .collect();
        self.open_ap(run.apsel).map_err(|e| (1, e))?;
        let csw_bytes = (run.csw >> 8).to_le_bytes();
        let mut address = run.tar;
        for chunk in data.chunks(self.memory_command_bytes() / 4) {
            let done = chunk[0];
            let len = chunk.len() * 4;
            let [a0, a1, a2, a3] = address.to_le_bytes();
            let [l0, l1] = (len as u16).to_le_bytes();
            let code = if run.reading {
                cmd::READMEM_32BIT
            } else {
                cmd::WRITEMEM_32BIT
            };
            let command = block(&[
                cmd::DEBUG,
                code,
                a0,
                a1,
                a2,
                a3,
                l0,
                l1,
                run.apsel,
                csw_bytes[0],
                csw_bytes[1],
                csw_bytes[2],
            ]);
            if run.reading {
                let mut bytes = vec![0u8; len];
                self.transport
                    .command(&command, &[], &mut bytes)
                    .map_err(|e| (done, e.into()))?;
                self.aps[usize::from(run.apsel)].csw_stale = true;
                self.memory_status().map_err(|e| (done, e))?;
                reads.extend(
                    bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|b| u32::from_le_bytes(*b)),
                );
            } else {
                let bytes: Vec<u8> = chunk
                    .iter()
                    .flat_map(|&i| match ops[i].access {
                        Access::Write(value) => value.to_le_bytes(),
                        Access::Read => [0; 4],
                    })
                    .collect();
                self.transport
                    .command(&command, &bytes, &mut [])
                    .map_err(|e| (done, e.into()))?;
                self.aps[usize::from(run.apsel)].csw_stale = true;
                self.memory_status().map_err(|e| (done, e))?;
            }
            address = address.wrapping_add(len as u32);
        }
        Ok(())
    }

    /// Runs `ops`, returning how many completed when one fails.
    fn run(
        &mut self,
        ops: &[TransferOp],
        reads: &mut Vec<u32>,
    ) -> std::result::Result<(), (usize, Failure)> {
        let mut i = 0;
        while i < ops.len() {
            let op = ops[i];
            if op.port == Port::Ap
                && let Some(run) = self.memory_run(&ops[i..])
            {
                self.memory_command(run, &ops[i..i + run.len], reads)
                    .map_err(|(done, e)| (i + done, e))?;
                // The memory commands' status covers their writes.
                self.unconfirmed_write = None;
                i += run.len;
                continue;
            }
            let value = match op.port {
                Port::Dp => self.dp_op(op.address, op.access),
                Port::Ap => self.ap_op(op.address, op.access),
            }
            .map_err(|e| (i, e))?;
            if op.port == Port::Ap && !op.is_read() {
                self.unconfirmed_write = Some(i);
            } else if op.port == Port::Ap || (op.port == Port::Dp && op.address == 0xC) {
                // An access-port read, or an RDBUFF read, waits for earlier writes.
                self.unconfirmed_write = None;
            }
            if let Some(value) = value {
                reads.push(value);
            }
            i += 1;
        }
        Ok(())
    }
}

/// Pads a command to the 16-byte block every command is sent as.
fn block(bytes: &[u8]) -> [u8; 16] {
    let mut block = [0u8; 16];
    block[..bytes.len()].copy_from_slice(bytes);
    block
}

impl<T: StLinkTransport> Probe for StLink<T> {
    fn info(&mut self) -> Result<ProbeInfo> {
        Ok(ProbeInfo {
            firmware: FirmwareVersion {
                major: self.version.stlink,
                minor: self.version.jtag,
                patch: 0,
            },
            capabilities: Capabilities::SWD | Capabilities::VOLTAGE_SENSE,
            max_frame_len: u16::MAX,
        })
    }

    fn details(&mut self) -> ProbeDetails {
        ProbeDetails {
            protocol: Some(format!("ST-LINK/V{}", self.version.stlink.min(3))),
            firmware: Some(self.version.text()),
            product: self.product.clone(),
            serial_number: self.serial_number.clone(),
        }
    }

    fn set_clock(&mut self, hz: u32) -> Result<u32> {
        let khz = (hz / 1000).max(1);
        let failed = |e: Failure| match e {
            Failure::Ack(_) => Error::Target("the ST-LINK refused the SWD clock".into()),
            Failure::Other(e) => e,
        };
        if self.version.sets_clock_in_khz() {
            let answer = self
                .checked(&[cmd::DEBUG, cmd::GET_COM_FREQ, 0], &[], 52)
                .map_err(failed)?;
            let count = usize::from(answer[8]).min(10);
            let offered: Vec<u32> = (0..count)
                .map(|i| {
                    let at = 12 + 4 * i;
                    u32::from_le_bytes([answer[at], answer[at + 1], answer[at + 2], answer[at + 3]])
                })
                .filter(|&f| f > 0)
                .collect();
            let chosen = pick_clock(&offered, khz)
                .ok_or(Error::Target("the ST-LINK offered no SWD clocks".into()))?;
            let [f0, f1, f2, f3] = chosen.to_le_bytes();
            self.checked(
                &[cmd::DEBUG, cmd::SET_COM_FREQ, 0, 0, f0, f1, f2, f3],
                &[],
                8,
            )
            .map_err(failed)?;
            self.clock_hz = Some(chosen * 1000);
            Ok(chosen * 1000)
        } else {
            let offered: Vec<u32> = V2_SWD_CLOCKS.iter().map(|&(f, _)| f).collect();
            let chosen = pick_clock(&offered, khz).unwrap_or(4000);
            let divisor = V2_SWD_CLOCKS
                .iter()
                .find(|&&(f, _)| f == chosen)
                .map_or(0, |&(_, d)| d);
            let [d0, d1] = divisor.to_le_bytes();
            self.checked(&[cmd::DEBUG, cmd::SWD_SET_FREQ, d0, d1], &[], 2)
                .map_err(failed)?;
            self.clock_hz = Some(chosen * 1000);
            Ok(chosen * 1000)
        }
    }

    fn connect(&mut self, wire: Wire) -> Result<()> {
        if wire != Wire::Swd {
            return Err(Error::Unsupported("JTAG through an ST-LINK"));
        }
        if self.connected.is_some() {
            // Entering again restarts the probe's SWD state, as a line reset would.
            self.transport
                .command(&block(&[cmd::DEBUG, cmd::EXIT]), &[], &mut [])?;
            self.connected = None;
        }
        *self.aps = [ApState::default(); 256];
        self.select = 0;
        self.adiv6 = false;
        self.unconfirmed_write = None;
        match self.checked(&[cmd::DEBUG, cmd::ENTER, cmd::ENTER_SWD_NO_RESET], &[], 2) {
            Ok(_) => {}
            Err(Failure::Ack(_)) => {
                return Err(Error::NoTarget(
                    "the ST-LINK found no SWD debug port: check that the target is powered and, \
                     on an STM32N6, that BOOT1 selects development boot",
                ));
            }
            Err(Failure::Other(e)) => return Err(e),
        }
        self.connected = Some(wire);
        Ok(())
    }

    fn disconnect(&mut self) -> Result<()> {
        if self.connected.take().is_none() {
            return Ok(());
        }
        for apsel in 0..=255u8 {
            if self.aps[usize::from(apsel)].open {
                // Best effort: the probe closes every access port on exit anyway.
                let _ = self.checked(&[cmd::DEBUG, cmd::CLOSE_AP_DBG, apsel], &[], 2);
            }
        }
        *self.aps = [ApState::default(); 256];
        self.transport
            .command(&block(&[cmd::DEBUG, cmd::EXIT]), &[], &mut [])
    }

    fn swj_sequence(&mut self, bit_count: u16, bits: &[u8]) -> Result<()> {
        if bits.len() < usize::from(bit_count).div_ceil(8) {
            return Err(Error::InvalidArgument(
                "sequence shorter than its bit count",
            ));
        }
        if self.connected.is_none() {
            return Err(Error::ProbeStatus(Status::NotConnected));
        }
        // The probe sends its own line reset and JTAG-to-SWD switch on entering SWD mode
        // and cannot send others; dormant wake-up sequences are lost, which only matters
        // for debug ports that start dormant.
        Ok(())
    }

    fn transfer(&mut self, ops: &[TransferOp], reads: &mut Vec<u32>) -> Result<()> {
        if self.connected.is_none() {
            return Err(Error::ProbeStatus(Status::NotConnected));
        }
        self.unconfirmed_write = None;
        let outcome = self.run(ops, reads);
        // A single access-port write is answered before the target has taken it; reading
        // RDBUFF waits for it and reports its acknowledge.
        let outcome = outcome.and_then(|()| match self.unconfirmed_write.take() {
            Some(index) => self
                .read_dap(cmd::DEBUG_PORT, 0xC)
                .map(drop)
                .map_err(|e| (index, e)),
            None => Ok(()),
        });
        outcome.map_err(|(completed, failure)| match failure {
            Failure::Ack(ack) => Error::Ack {
                ack,
                completed,
                requested: ops.len(),
            },
            Failure::Other(e) => e,
        })
    }

    fn write_targetsel(&mut self, _targetsel: u32) -> Result<()> {
        Err(Error::Unsupported(
            "an ST-LINK cannot select a debug port on a multi-drop SWD bus",
        ))
    }

    fn set_reset(&mut self, asserted: bool) -> Result<()> {
        let level = u8::from(!asserted);
        self.checked(&[cmd::DEBUG, cmd::DRIVE_NRST, level], &[], 2)
            .map(drop)
            .map_err(|e| match e {
                Failure::Ack(_) => Error::Target("the ST-LINK refused to drive NRST".into()),
                Failure::Other(e) => e,
            })
    }

    fn target_voltage(&mut self) -> Result<u16> {
        let mut answer = [0u8; 8];
        self.transport
            .command(&block(&[cmd::GET_TARGET_VOLTAGE]), &[], &mut answer)?;
        let reference = u32::from_le_bytes([answer[0], answer[1], answer[2], answer[3]]);
        let sample = u32::from_le_bytes([answer[4], answer[5], answer[6], answer[7]]);
        if reference == 0 {
            return Err(Error::Target(
                "the ST-LINK reported no voltage reference".into(),
            ));
        }
        // The probe samples half the target voltage against a 1.2 V reference.
        let millivolts = 2 * u64::from(sample) * 1200 / u64::from(reference);
        Ok(u16::try_from(millivolts).unwrap_or(u16::MAX))
    }
}

/// The fastest clock in `offered` (kHz) that does not exceed `khz`, or the slowest one if
/// all do.
fn pick_clock(offered: &[u32], khz: u32) -> Option<u32> {
    offered
        .iter()
        .copied()
        .filter(|&f| f <= khz)
        .max()
        .or_else(|| offered.iter().copied().min())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adi::{ApAddress, DebugPort, DpRegister, MemAp};
    use crate::memory::MemoryAccess;
    use crate::sim::SimTarget;
    use sim::StLinkSim;

    fn probe() -> StLink<StLinkSim<SimTarget>> {
        StLink::new(
            StLinkSim::new(SimTarget::new()),
            Some("STLINK-V3".into()),
            None,
        )
        .unwrap()
    }

    fn connected() -> DebugPort<StLink<StLinkSim<SimTarget>>> {
        let mut dp = DebugPort::new(probe());
        dp.connect_swd().unwrap();
        dp.power_up(Duration::from_millis(100)).unwrap();
        dp
    }

    #[test]
    fn versions_parse_for_each_generation() {
        // V2J37S7 on an ST-LINK/V2: 2 << 12 | 37 << 6 | 7.
        let word = (2u16 << 12) | (37 << 6) | 7;
        let [w0, w1] = word.to_be_bytes();
        let v2 = StLinkVersion::from_get_version(&[w0, w1, 0x83, 0x04, 0x48, 0x37]);
        assert_eq!((v2.stlink, v2.jtag, v2.swim, v2.msd), (2, 37, 7, 0));
        assert_eq!(v2.text(), "V2J37S7");
        assert!(v2.is_supported());

        // V2J40M27 on an ST-LINK/V2-1: the second field is the mass-storage version.
        let word = (2u16 << 12) | (40 << 6) | 27;
        let [w0, w1] = word.to_be_bytes();
        let v21 = StLinkVersion::from_get_version(&[w0, w1, 0x83, 0x04, 0x4B, 0x37]);
        assert_eq!((v21.jtag, v21.msd, v21.swim), (40, 27, 0));
        assert_eq!(v21.text(), "V2J40M27");

        let old = StLinkVersion::from_get_version(&[0x26, 0x47, 0x83, 0x04, 0x48, 0x37]);
        assert!(!old.is_supported(), "{}", old.text());

        assert!(StLinkVersion::needs_extended(&[
            0x30, 0x00, 0x83, 0x04, 0x4E, 0x37
        ]));
        let v3 =
            StLinkVersion::from_get_version_ex(&[3, 1, 15, 7, 5, 0, 0, 0, 0x83, 0x04, 0x4E, 0x37]);
        assert_eq!(v3.text(), "V3J15M7B5S1");
        assert_eq!(v3.product_id, pid::V3E);
        assert!(v3.is_supported());
    }

    #[test]
    fn opening_reads_the_version_and_leaves_debug_mode() {
        let mut sim = StLinkSim::new(SimTarget::new());
        sim.set_mode(mode::DEBUG);
        let mut link = StLink::new(sim, None, Some("0123".into())).unwrap();
        assert_eq!(link.version().stlink, 3);
        assert_eq!(link.current_mode().unwrap(), mode::MASS);
        let details = link.details();
        assert_eq!(details.firmware.as_deref(), Some("V3J15M7B5S1"));
        assert_eq!(details.protocol.as_deref(), Some("ST-LINK/V3"));
        assert_eq!(details.serial_number.as_deref(), Some("0123"));
    }

    #[test]
    fn old_firmware_is_refused() {
        let sim = StLinkSim::with_version(SimTarget::new(), 3, 1);
        let err = StLink::new(sim, None, None).unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)), "{err:?}");
    }

    #[test]
    fn the_clock_is_the_fastest_offered_at_or_below_the_request() {
        let mut link = probe();
        assert_eq!(link.set_clock(10_000_000).unwrap(), 8_000_000);
        assert_eq!(link.transport().clock_khz(), 8000);
        assert_eq!(
            link.set_clock(1_000).unwrap(),
            5_000,
            "slowest when all are faster"
        );
        let mut v2 =
            StLink::new(StLinkSim::with_version(SimTarget::new(), 2, 40), None, None).unwrap();
        assert_eq!(v2.set_clock(1_000_000).unwrap(), 950_000);
    }

    #[test]
    fn debug_port_registers_and_banks_reach_the_probe() {
        let mut dp = connected();
        assert_eq!(dp.idr(), Some(crate::adi::DpIdr(crate::sim::SIM_DPIDR)));
        // SELECT writes stay on the host.
        assert!(
            dp.probe()
                .transport()
                .commands()
                .iter()
                .all(|c| !(c[1] == cmd::WRITE_DAP_REG && c[2..4] == [0xFF, 0xFF] && c[4] == 0x8)),
            "SELECT was sent to the probe"
        );
        // A banked register goes out with its bank in bits 7:4.
        dp.read_dp(DpRegister::DLPIDR).unwrap();
        let last = *dp.probe().transport().commands().last().unwrap();
        assert_eq!(
            &last[..6],
            &[cmd::DEBUG, cmd::READ_DAP_REG, 0xFF, 0xFF, 0x34, 0x00]
        );
    }

    #[test]
    fn word_blocks_move_in_one_memory_command_each_way() {
        let mut dp = connected();
        let data: Vec<u32> = (0..256u32).map(|i| i.wrapping_mul(0x0102_0304)).collect();
        let before = dp.probe().transport().commands().len();
        {
            let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
            mem.write_block_u32(0x2000_0400, &data).unwrap();
            let mut back = vec![0; data.len()];
            mem.read_block_u32(0x2000_0400, &mut back).unwrap();
            assert_eq!(back, data);
        }
        let commands: Vec<u8> = dp.probe().transport().commands()[before..]
            .iter()
            .map(|c| c[1])
            .collect();
        assert_eq!(
            commands,
            [
                cmd::INIT_AP,
                cmd::WRITEMEM_32BIT,
                cmd::GETLASTRWSTATUS2,
                cmd::READMEM_32BIT,
                cmd::GETLASTRWSTATUS2
            ]
        );
    }

    /// The memory commands sent since `before`: their code, address and length.
    fn memory_commands(
        dp: &mut DebugPort<StLink<StLinkSim<SimTarget>>>,
        before: usize,
    ) -> Vec<(u8, u32, u16)> {
        dp.probe().transport().commands()[before..]
            .iter()
            .filter(|c| matches!(c[1], cmd::READMEM_32BIT | cmd::WRITEMEM_32BIT))
            .map(|c| {
                (
                    c[1],
                    u32::from_le_bytes([c[2], c[3], c[4], c[5]]),
                    u16::from_le_bytes([c[6], c[7]]),
                )
            })
            .collect()
    }

    #[test]
    fn runs_across_1kib_boundaries_share_a_memory_command() {
        let mut dp = connected();
        // 6 KiB from 512 bytes into a 1 KiB block: seven auto-increment runs.
        let data: Vec<u32> = (0..1536u32).map(|i| i.wrapping_mul(0x0105_0709)).collect();
        let before = dp.probe().transport().commands().len();
        {
            let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
            mem.write_block_u32(0x2000_0200, &data).unwrap();
            let mut back = vec![0; data.len()];
            mem.read_block_u32(0x2000_0200, &mut back).unwrap();
            assert_eq!(back, data);
        }
        assert_eq!(
            memory_commands(&mut dp, before),
            [
                (cmd::WRITEMEM_32BIT, 0x2000_0200, 6144),
                (cmd::READMEM_32BIT, 0x2000_0200, 6144)
            ]
        );
        // Each word landed where it belongs, across every boundary.
        let sim = dp.probe().transport().probe();
        assert_eq!(sim.peek(0x2000_0400), data[128]);
        assert_eq!(sim.peek(0x2000_19FC), data[1535]);
    }

    #[test]
    fn memory_commands_stop_at_the_probe_buffer() {
        let mut dp = connected();
        let before = dp.probe().transport().commands().len();
        let mut back = vec![0; 3584];
        MemAp::new(&mut dp, ApAddress::V1(0))
            .read_block_u32(0x2000_0000, &mut back)
            .unwrap();
        assert_eq!(
            memory_commands(&mut dp, before),
            [
                (cmd::READMEM_32BIT, 0x2000_0000, 6144),
                (cmd::READMEM_32BIT, 0x2000_1800, 6144),
                (cmd::READMEM_32BIT, 0x2000_3000, 2048)
            ]
        );
    }

    #[test]
    fn a_slow_clock_makes_memory_commands_shorter() {
        let mut dp = connected();
        assert_eq!(dp.probe().set_clock(200_000).unwrap(), 200_000);
        let before = dp.probe().transport().commands().len();
        let data: Vec<u32> = (0..1536u32).map(|i| i ^ 0x3C3C_0000).collect();
        {
            let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
            mem.write_block_u32(0x2000_0000, &data).unwrap();
            let mut back = vec![0; data.len()];
            mem.read_block_u32(0x2000_0000, &mut back).unwrap();
            assert_eq!(back, data);
        }
        // Half a second at 200 kHz is 724 words at 138 cycles each.
        let lengths: Vec<u16> = memory_commands(&mut dp, before)
            .iter()
            .map(|&(_, _, len)| len)
            .collect();
        assert_eq!(lengths, [2896, 2896, 352, 2896, 2896, 352]);
        // Never less than a 1 KiB block, however slow.
        assert_eq!(dp.probe().set_clock(5_000).unwrap(), 5_000);
        assert_eq!(dp.probe().memory_command_bytes(), 1024);
    }

    #[test]
    fn runs_that_do_not_continue_get_their_own_commands() {
        let mut dp = connected();
        let ap = ApAddress::V1(0);
        let words = |tar: u32, n: usize| {
            std::iter::once(crate::adi::ApOp::write(0x4, tar))
                .chain(std::iter::repeat_n(crate::adi::ApOp::read(0xC), n))
        };
        // 32-bit accesses with auto-increment.
        dp.write_ap(ap, 0x0, 0x2300_0012).unwrap();
        let before = dp.probe().transport().commands().len();
        // A gap between the runs, then a run that goes back to an earlier address.
        let ops: Vec<_> = words(0x2000_0000, 4)
            .chain(words(0x2000_0020, 4))
            .chain(words(0x2000_0000, 2))
            .collect();
        let mut reads = Vec::new();
        dp.transfer_ap(ap, &ops, &mut reads).unwrap();
        assert_eq!(reads.len(), 10);
        assert_eq!(
            memory_commands(&mut dp, before),
            [
                (cmd::READMEM_32BIT, 0x2000_0000, 16),
                (cmd::READMEM_32BIT, 0x2000_0020, 16),
                (cmd::READMEM_32BIT, 0x2000_0000, 8)
            ]
        );
    }

    #[test]
    fn the_emulated_probe_refuses_more_than_its_buffer() {
        let mut dp = connected();
        // Open the access port and set CSW through an ordinary read.
        MemAp::new(&mut dp, ApAddress::V1(0))
            .read_u32(0x2000_0000)
            .unwrap();
        let mut answer = vec![0u8; sim::MEMORY_BUFFER + 4];
        let len = (sim::MEMORY_BUFFER as u16 + 4).to_le_bytes();
        let command = block(&[
            cmd::DEBUG,
            cmd::READMEM_32BIT,
            0x00,
            0x00,
            0x00,
            0x20,
            len[0],
            len[1],
            0,
            0x00,
            0x00,
            0x23,
        ]);
        let link = dp.probe();
        link.transport.command(&command, &[], &mut answer).unwrap();
        assert!(link.memory_status().is_err());
    }

    #[test]
    fn byte_accesses_write_csw_before_using_drw() {
        let mut dp = connected();
        let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
        mem.write_u32(0x2000_0020, 0x4433_2211).unwrap();
        mem.write_block_u8(0x2000_0021, &[0xAA, 0xBB]).unwrap();
        assert_eq!(mem.read_u32(0x2000_0020).unwrap(), 0x44BB_AA11);
        let mut bytes = [0u8; 3];
        mem.read_block_u8(0x2000_0021, &mut bytes).unwrap();
        assert_eq!(bytes, [0xAA, 0xBB, 0x44]);
        let mut half = [0u16; 1];
        mem.read_block_u16(0x2000_0022, &mut half).unwrap();
        assert_eq!(half, [0x44BB]);
    }

    #[test]
    fn memory_faults_are_reported_and_clear() {
        let mut dp = connected();
        // An unaligned word access faults and leaves STICKYERR set...
        let ops = [
            TransferOp::ap_write(0x0, 0x2300_0012),
            TransferOp::ap_write(0x4, 0x2000_0002),
            TransferOp::ap_read(0xC),
        ];
        assert!(dp.transfer_raw(&ops, &mut Vec::new()).is_err());
        // ...so a block read, sent as one memory command, faults too until it is cleared.
        let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
        let mut words = [0u32; 8];
        let err = mem.read_block_u32(0x2000_0000, &mut words).unwrap_err();
        assert!(
            matches!(
                err,
                Error::Ack {
                    ack: Ack::Fault,
                    ..
                }
            ),
            "{err:?}"
        );
        assert_eq!(
            dp.probe().transport().commands().last().map(|c| c[1]),
            Some(cmd::GETLASTRWSTATUS2)
        );
        dp.clear_sticky_errors().unwrap();
        let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
        mem.write_u32(0x2000_0000, 7).unwrap();
        assert_eq!(mem.read_u32(0x2000_0000).unwrap(), 7);
    }

    #[test]
    fn access_ports_open_before_use_but_not_for_idr() {
        let mut dp = connected();
        assert_eq!(
            dp.read_ap(ApAddress::V1(0), 0xFC).unwrap(),
            crate::sim::SIM_AP_IDR
        );
        assert!(
            !dp.probe()
                .transport()
                .commands()
                .iter()
                .any(|c| c[1] == cmd::INIT_AP),
            "reading IDR opened the access port"
        );
        dp.read_ap(ApAddress::V1(0), 0xF8).unwrap();
        assert!(
            dp.probe()
                .transport()
                .commands()
                .iter()
                .any(|c| c[1] == cmd::INIT_AP && c[2] == 0)
        );
    }

    #[test]
    fn adiv6_access_ports_are_refused() {
        let mut sim = SimTarget::new();
        sim.set_dpidr(0x6BA0_3477);
        let mut dp = DebugPort::new(StLink::new(StLinkSim::new(sim), None, None).unwrap());
        dp.connect_swd().unwrap();
        let err = dp.read_ap(ApAddress::V1(0), 0xFC).unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)), "{err:?}");
    }

    #[test]
    fn multidrop_is_refused() {
        let mut link = probe();
        link.connect(Wire::Swd).unwrap();
        assert!(matches!(
            link.write_targetsel(0x0100_2927),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn reset_and_voltage() {
        let mut link = probe();
        link.set_reset(true).unwrap();
        link.set_reset(false).unwrap();
        assert_eq!(link.target_voltage().unwrap(), 3300);
        assert!(
            link.info()
                .unwrap()
                .capabilities
                .contains(Capabilities::VOLTAGE_SENSE)
        );
    }

    #[test]
    fn a_failed_single_write_is_reported_by_the_rdbuff_read() {
        let mut dp = connected();
        // Unaligned TAR with a word-sized CSW: the DRW write faults.
        let ops = [
            TransferOp::ap_write(0x0, 0x2300_0012),
            TransferOp::ap_write(0x4, 0x2000_0002),
        ];
        dp.transfer_raw(&ops, &mut Vec::new()).unwrap();
        let err = dp
            .transfer_raw(&[TransferOp::ap_write(0xC, 1)], &mut Vec::new())
            .unwrap_err();
        assert!(
            matches!(
                err,
                Error::Ack {
                    ack: Ack::Fault,
                    completed: 0,
                    requested: 1
                }
            ),
            "{err:?}"
        );
    }

    #[test]
    fn the_clock_pick_prefers_the_fastest_allowed() {
        assert_eq!(pick_clock(&[24000, 8000, 1000], 9000), Some(8000));
        assert_eq!(pick_clock(&[24000, 8000], 100), Some(8000));
        assert_eq!(pick_clock(&[], 100), None);
    }
}
