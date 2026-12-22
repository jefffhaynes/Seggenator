//! J-Link: SEGGER's debug probes, driven natively over USB through the command protocol
//! SEGGER documents in its "Reference manual for J-Link USB Protocol" (RM08001), without
//! SEGGER's J-Link software.
//!
//! The host writes a one-byte command and its parameters on the probe's bulk OUT endpoint
//! and reads the reply, if the command has one, from its bulk IN endpoint; numbers are
//! little-endian. This module builds and parses those commands over any
//! [`JLinkTransport`]; `usb_jlink` (feature `usb`) carries them over USB, and [`sim`]
//! emulates a J-Link for tests.
//!
//! [`JLink`] implements [`Probe`] for SWD. A J-Link does not run SWD transfers itself: its
//! `HW_JTAG3` command clocks a run of cycles, driving SWDIO where the host asks and
//! sampling it in every cycle. Requests, turnarounds, acknowledges, posted reads and WAIT
//! answers are therefore handled on the host, by [`SwdHost`] (see [`crate::swd`]), with
//! as many transfers in one command as the probe's buffer takes.
//!
//! Commands used:
//!
//! | command | code | used for |
//! |---|---|---|
//! | `GET_CAPS`, `GET_CAPS_EX` | `0xE8`, `0xED` | which commands the probe has |
//! | `VERSION` | `0x01` | the firmware string, such as `J-Link V11 compiled ...` |
//! | `GET_HW_VERSION` | `0xF0` | hardware type and version |
//! | `SELECT_IF` | `0xC7` | listing interfaces and selecting SWD or JTAG |
//! | `GET_SPEEDS`, `SET_SPEED` | `0xC0`, `0x05` | the SWD clock |
//! | `GET_MAX_MEM_BLOCK` | `0xD4` | the largest command the probe buffers |
//! | `HW_JTAG3` | `0xCF` | SWD cycles, and JTAG cycles (TMS, TDI and TDO) |
//! | `HW_RESET0`, `HW_RESET1` | `0xDC`, `0xDD` | driving and releasing nRESET |
//! | `GET_STATE` | `0x07` | the target voltage on VTref |
//!
//! With JTAG selected, [`Probe::jtag_sequence`] clocks raw JTAG cycles through the same
//! `HW_JTAG3` command, its two arrays then holding TMS and TDI, and its reply TDO; the
//! scans themselves are built by [`crate::jtag`]. Debug-port transfers still need SWD.
//!
//! Not supported yet: SWO capture, and switching target power.

use dseg_proto::{Capabilities, FirmwareVersion, ProbeInfo, Status, TransferOp, Wire};

use crate::jtag::{JtagRun, bit, bit_slice, set_bit};
use crate::probe::ProbeDetails;
use crate::swd::{Cycles, MIN_IO_CYCLES, SwdHost, SwdIo};
use crate::{Error, Probe, Result};

pub mod sim;

/// Moves J-Link commands and replies between the host and a probe.
pub trait JLinkTransport {
    /// Sends one command with its parameters.
    fn write(&mut self, command: &[u8]) -> Result<()>;

    /// Reads exactly `reply.len()` bytes of reply.
    fn read(&mut self, reply: &mut [u8]) -> Result<()>;
}

impl<T: JLinkTransport + ?Sized> JLinkTransport for &mut T {
    fn write(&mut self, command: &[u8]) -> Result<()> {
        (**self).write(command)
    }
    fn read(&mut self, reply: &mut [u8]) -> Result<()> {
        (**self).read(reply)
    }
}

impl<T: JLinkTransport + ?Sized> JLinkTransport for Box<T> {
    fn write(&mut self, command: &[u8]) -> Result<()> {
        (**self).write(command)
    }
    fn read(&mut self, reply: &mut [u8]) -> Result<()> {
        (**self).read(reply)
    }
}

/// Command codes.
#[allow(missing_docs)]
pub mod cmd {
    pub const VERSION: u8 = 0x01;
    pub const SET_SPEED: u8 = 0x05;
    pub const GET_STATE: u8 = 0x07;
    pub const GET_SPEEDS: u8 = 0xC0;
    pub const SELECT_IF: u8 = 0xC7;
    pub const HW_JTAG3: u8 = 0xCF;
    pub const GET_MAX_MEM_BLOCK: u8 = 0xD4;
    pub const HW_RESET0: u8 = 0xDC;
    pub const HW_RESET1: u8 = 0xDD;
    pub const GET_CAPS: u8 = 0xE8;
    pub const GET_CAPS_EX: u8 = 0xED;
    pub const GET_HW_VERSION: u8 = 0xF0;

    /// `SELECT_IF` argument that lists the interfaces as a bit mask.
    pub const SELECT_IF_LIST: u8 = 0xFF;
    /// `SELECT_IF` argument that returns the selected interface.
    pub const SELECT_IF_CURRENT: u8 = 0xFE;
}

/// Capability bit numbers, as `GET_CAPS` and `GET_CAPS_EX` report them.
#[allow(missing_docs)]
pub mod cap {
    pub const GET_HW_VERSION: u8 = 1;
    pub const ADAPTIVE_CLOCKING: u8 = 3;
    pub const SPEED_INFO: u8 = 9;
    pub const GET_MAX_BLOCK_SIZE: u8 = 11;
    pub const GET_HW_INFO: u8 = 12;
    pub const SET_KS_POWER: u8 = 13;
    pub const SELECT_IF: u8 = 17;
    pub const SWO: u8 = 23;
    pub const GET_CAPS_EX: u8 = 31;
}

/// Interface numbers of `SELECT_IF`.
pub mod interface {
    /// JTAG.
    pub const JTAG: u8 = 0;
    /// Serial Wire Debug.
    pub const SWD: u8 = 1;
}

/// SEGGER's USB vendor id. Every J-Link, J-Trace and Flasher uses it, with product ids
/// that differ by model and USB configuration.
pub const VENDOR_ID: u16 = 0x1366;

/// Whether a USB device with these ids may be a J-Link. Only opening it tells for sure:
/// the J-Link interface is the vendor-specific one with a bulk endpoint each way.
pub fn is_jlink(vendor_id: u16, _product_id: u16) -> bool {
    vendor_id == VENDOR_ID
}

/// What `GET_CAPS` (32 bits) or `GET_CAPS_EX` (256 bits) reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct JLinkCapabilities(pub [u8; 32]);

impl JLinkCapabilities {
    /// From the 32-bit `GET_CAPS` reply.
    pub fn from_caps(caps: u32) -> Self {
        let mut bytes = [0u8; 32];
        bytes[..4].copy_from_slice(&caps.to_le_bytes());
        Self(bytes)
    }

    /// Whether capability bit `bit` is set.
    pub fn has(&self, bit: u8) -> bool {
        self.0[usize::from(bit / 8)] & (1 << (bit % 8)) != 0
    }
}

/// Kind and version of a J-Link's hardware, from `GET_HW_VERSION`, whose reply is a number
/// whose decimal digits read `TTMMmmrr`: type, major, minor and revision.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct HardwareVersion {
    /// 0 J-Link, 1 J-Trace, 2 Flasher, 3 J-Link Pro.
    pub kind: u8,
    /// Major version, such as 11 for a J-Link V11.
    pub major: u8,
    /// Minor version.
    pub minor: u8,
    /// Revision.
    pub revision: u8,
}

impl HardwareVersion {
    /// Decodes the `GET_HW_VERSION` reply.
    pub fn from_u32(raw: u32) -> Self {
        let digits = |div: u32| ((raw / div) % 100) as u8;
        Self {
            kind: digits(1_000_000),
            major: digits(10_000),
            minor: digits(100),
            revision: digits(1),
        }
    }

    /// The hardware's name, such as `J-Link`.
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            0 => "J-Link",
            1 => "J-Trace",
            2 => "Flasher",
            3 => "J-Link Pro",
            _ => "J-Link (unknown type)",
        }
    }

    /// The version as SEGGER writes it, such as `J-Link V11.00`.
    pub fn text(&self) -> String {
        format!("{} V{}.{:02}", self.kind_name(), self.major, self.minor)
    }
}

/// The probe's SWD clock: a base frequency and the smallest divider, from `GET_SPEEDS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SpeedInfo {
    /// Base frequency in Hz.
    pub base_hz: u32,
    /// Smallest divider of the base frequency.
    pub min_divider: u16,
}

impl SpeedInfo {
    /// The fastest clock, in Hz.
    pub fn max_hz(&self) -> u32 {
        self.base_hz / u32::from(self.min_divider.max(1))
    }

    /// The clock a whole divider of the base frequency gives that is nearest to `hz`
    /// without going over (or the slowest one past the largest divider).
    pub fn nearest_at_or_below(&self, hz: u32) -> u32 {
        let hz = hz.max(1);
        let divider = self
            .base_hz
            .div_ceil(hz)
            .max(u32::from(self.min_divider.max(1)));
        self.base_hz / divider
    }
}

/// SWD clock set on connecting when none was asked for, in kHz: what SEGGER's tools use.
const DEFAULT_KHZ: u16 = 4000;

/// Bytes a `HW_JTAG3` command takes beyond its two bit arrays.
const JTAG3_OVERHEAD: usize = 4;

/// Most cycles one `HW_JTAG3` command clocks when the probe cannot say how much it
/// buffers: little enough for any J-Link that speaks SWD.
const DEFAULT_MAX_CYCLES: usize = 2048;

/// Most cycles one `HW_JTAG3` command clocks: its count is 16 bits.
const MAX_CYCLES: usize = 0xFFF8;

/// Status byte of a successful `HW_JTAG3` command.
const JTAG3_OK: u8 = 0;

/// A J-Link over a [`JLinkTransport`]. See the [module docs](self).
#[derive(Debug)]
pub struct JLink<T> {
    transport: T,
    caps: JLinkCapabilities,
    firmware: String,
    hardware: Option<HardwareVersion>,
    interfaces: u32,
    speeds: Option<SpeedInfo>,
    /// Most cycles the probe's buffer takes in one `HW_JTAG3` command.
    buffer_cycles: usize,
    /// SWD clock asked for, in kHz.
    clock_khz: Option<u16>,
    connected: bool,
    /// Whether the probe is connected with JTAG rather than SWD.
    jtag: bool,
    swd: SwdHost,
    /// SWDIO as the J-Link sampled it after the last rising edge of the last `HW_JTAG3`
    /// command: the level of the cycle that follows. See [`Jtag3`].
    swdio_after_last: bool,
    product: Option<String>,
    serial_number: Option<String>,
}

impl<T: JLinkTransport> JLink<T> {
    /// Opens the protocol on `transport`: reads the capabilities, the firmware string, the
    /// hardware version, the interfaces, the clock range and the buffer size, and refuses a
    /// J-Link that cannot do SWD.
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
            caps: JLinkCapabilities::default(),
            firmware: String::new(),
            hardware: None,
            interfaces: 0,
            speeds: None,
            buffer_cycles: DEFAULT_MAX_CYCLES,
            clock_khz: None,
            connected: false,
            jtag: false,
            swd: SwdHost::new(),
            swdio_after_last: true,
            product,
            serial_number,
        };
        let caps = link.command_u32(&[cmd::GET_CAPS])?;
        link.caps = JLinkCapabilities::from_caps(caps);
        if link.caps.has(cap::GET_CAPS_EX) {
            let mut ex = [0u8; 32];
            link.transport.write(&[cmd::GET_CAPS_EX])?;
            link.transport.read(&mut ex)?;
            link.caps = JLinkCapabilities(ex);
        }
        link.firmware = link.read_firmware()?;
        if link.caps.has(cap::GET_HW_VERSION) {
            let raw = link.command_u32(&[cmd::GET_HW_VERSION])?;
            link.hardware = Some(HardwareVersion::from_u32(raw));
        }
        if !link.caps.has(cap::SELECT_IF) {
            return Err(Error::Unsupported(
                "this J-Link cannot switch to SWD (it has no SELECT_IF command)",
            ));
        }
        link.interfaces = link.command_u32(&[cmd::SELECT_IF, cmd::SELECT_IF_LIST])?;
        if link.interfaces & (1 << interface::SWD) == 0 {
            return Err(Error::Unsupported("this J-Link has no SWD interface"));
        }
        if link.caps.has(cap::SPEED_INFO) {
            let mut reply = [0u8; 6];
            link.transport.write(&[cmd::GET_SPEEDS])?;
            link.transport.read(&mut reply)?;
            let base_hz = u32::from_le_bytes([reply[0], reply[1], reply[2], reply[3]]);
            let min_divider = u16::from_le_bytes([reply[4], reply[5]]);
            if base_hz > 0 && min_divider > 0 {
                link.speeds = Some(SpeedInfo {
                    base_hz,
                    min_divider,
                });
            }
        }
        if link.caps.has(cap::GET_MAX_BLOCK_SIZE) {
            let block = link.command_u32(&[cmd::GET_MAX_MEM_BLOCK])? as usize;
            // A HW_JTAG3 command is 4 bytes and two arrays of one bit per cycle.
            let cycles = block.saturating_sub(JTAG3_OVERHEAD) / 2 * 8;
            link.buffer_cycles = cycles.clamp(MIN_IO_CYCLES, MAX_CYCLES);
        }
        Ok(link)
    }

    /// The capabilities the probe reports.
    pub fn capabilities(&self) -> JLinkCapabilities {
        self.caps
    }

    /// The firmware string, such as `J-Link V11 compiled Mar 14 2024 10:08:25`.
    pub fn firmware(&self) -> &str {
        &self.firmware
    }

    /// The hardware version, if the probe reports one.
    pub fn hardware_version(&self) -> Option<HardwareVersion> {
        self.hardware
    }

    /// The interfaces the probe offers, one bit per [`interface`] number.
    pub fn interfaces(&self) -> u32 {
        self.interfaces
    }

    /// The probe's clock range, if it reports one.
    pub fn speeds(&self) -> Option<SpeedInfo> {
        self.speeds
    }

    /// The SWD layer, for its counters.
    pub fn swd(&self) -> &SwdHost {
        &self.swd
    }

    /// The SWD layer, to change how it works.
    pub fn swd_mut(&mut self) -> &mut SwdHost {
        &mut self.swd
    }

    /// The transport.
    pub fn transport(&mut self) -> &mut T {
        &mut self.transport
    }

    /// Returns the transport.
    pub fn into_transport(self) -> T {
        self.transport
    }

    fn command_u32(&mut self, command: &[u8]) -> Result<u32> {
        let mut reply = [0u8; 4];
        self.transport.write(command)?;
        self.transport.read(&mut reply)?;
        Ok(u32::from_le_bytes(reply))
    }

    /// `VERSION`: a 16-bit length, then the string, padded with NULs.
    fn read_firmware(&mut self) -> Result<String> {
        let mut length = [0u8; 2];
        self.transport.write(&[cmd::VERSION])?;
        self.transport.read(&mut length)?;
        let mut text = vec![0u8; usize::from(u16::from_le_bytes(length))];
        self.transport.read(&mut text)?;
        let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
        Ok(String::from_utf8_lossy(&text[..end]).trim().to_owned())
    }

    /// The clock `khz` gives on this probe, in Hz.
    fn effective_hz(&self, khz: u16) -> u32 {
        let hz = u32::from(khz) * 1000;
        match self.speeds {
            Some(speeds) => speeds.nearest_at_or_below(hz),
            None => hz,
        }
    }

    /// Most cycles in one `HW_JTAG3` command: what the buffer takes, and no more than half
    /// a second's worth at the current clock, so that no command outlasts the USB timeout.
    fn max_cycles(&self) -> usize {
        let hz = self.effective_hz(self.clock_khz.unwrap_or(DEFAULT_KHZ));
        let by_time = (hz / 2) as usize;
        self.buffer_cycles.min(by_time).max(MIN_IO_CYCLES)
    }

    fn set_speed(&mut self, khz: u16) -> Result<()> {
        let [k0, k1] = khz.to_le_bytes();
        self.transport.write(&[cmd::SET_SPEED, k0, k1])
    }

    fn require_connected(&self) -> Result<()> {
        if self.connected {
            Ok(())
        } else {
            Err(Error::ProbeStatus(Status::NotConnected))
        }
    }

    fn require_swd(&self) -> Result<()> {
        self.require_connected()?;
        if self.jtag {
            Err(Error::Unsupported(
                "SWD transfers while the J-Link is connected with JTAG",
            ))
        } else {
            Ok(())
        }
    }

    /// Clocks `count` JTAG cycles through `HW_JTAG3`, TMS and TDI taken from the packed
    /// arrays, and returns TDO as sampled in each cycle. Runs longer than the probe's
    /// buffer go in several commands, split on byte boundaries.
    fn jtag_io(&mut self, tms: &[u8], tdi: &[u8], count: usize) -> Result<Vec<u8>> {
        let step = (self.max_cycles() / 8).max(1) * 8;
        let mut tdo = vec![0u8; count.div_ceil(8)];
        let mut done = 0;
        while done < count {
            let n = (count - done).min(step);
            let bytes = n.div_ceil(8);
            let mut command = Vec::with_capacity(JTAG3_OVERHEAD + 2 * bytes);
            command.extend_from_slice(&[cmd::HW_JTAG3, 0]);
            command.extend_from_slice(&(n as u16).to_le_bytes());
            command.extend(bit_slice(tms, done, n));
            command.extend(bit_slice(tdi, done, n));
            self.transport.write(&command)?;
            let mut reply = vec![0u8; bytes + 1];
            self.transport.read(&mut reply)?;
            let status = reply.pop().unwrap_or(0xFF);
            if status != JTAG3_OK {
                return Err(Error::Target(format!(
                    "the J-Link failed a run of {n} JTAG cycles with status {status:#04x}"
                )));
            }
            // In JTAG mode the J-Link samples TDO on the rising edge, where the target
            // holds it from the falling edge before: each sample belongs to its own cycle.
            for i in 0..n {
                set_bit(&mut tdo, done + i, bit(&reply, i));
            }
            done += n;
        }
        Ok(tdo)
    }

    /// The SWD layer and the probe as one [`SwdIo`].
    fn split(&mut self) -> (&mut SwdHost, Jtag3<'_, T>) {
        let max_cycles = self.max_cycles();
        (
            &mut self.swd,
            Jtag3 {
                transport: &mut self.transport,
                max_cycles,
                swdio_after_last: &mut self.swdio_after_last,
            },
        )
    }
}

/// SWD cycles through `HW_JTAG3`: the command, a padding byte, the cycle count, the
/// direction bits (1 drives SWDIO) and the levels to drive; the reply is SWDIO as sampled
/// in every cycle, then a status byte, 0 on success.
///
/// A J-Link samples SWDIO just after each rising edge of SWCLK, once the target has
/// already put out its next bit, so a target's bit shows up in the reply one cycle
/// earlier than [`SwdIo`] counts it: the first acknowledge bit of a transfer arrives in
/// the turnaround cycle, and the last sample of a command holds the level of the cycle
/// after it. [`swd_io`](SwdIo::swd_io) moves every sample one cycle later and starts the
/// run with the last sample of the command before, which is what the line held while
/// the clock was stopped between the two.
struct Jtag3<'a, T> {
    transport: &'a mut T,
    max_cycles: usize,
    swdio_after_last: &'a mut bool,
}

impl<T: JLinkTransport> SwdIo for Jtag3<'_, T> {
    fn max_cycles(&self) -> usize {
        self.max_cycles
    }

    fn swd_io(&mut self, cycles: &Cycles) -> Result<Vec<u8>> {
        let count = u16::try_from(cycles.len())
            .map_err(|_| Error::InvalidArgument("too many SWD cycles for one command"))?;
        let bytes = cycles.len().div_ceil(8);
        let mut command = Vec::with_capacity(JTAG3_OVERHEAD + 2 * bytes);
        command.extend_from_slice(&[cmd::HW_JTAG3, 0]);
        command.extend_from_slice(&count.to_le_bytes());
        command.extend_from_slice(cycles.drive());
        command.extend_from_slice(cycles.levels());
        self.transport.write(&command)?;
        let mut reply = vec![0u8; bytes + 1];
        self.transport.read(&mut reply)?;
        let status = reply.pop().unwrap_or(0xFF);
        if status != JTAG3_OK {
            return Err(Error::Target(format!(
                "the J-Link failed a run of {} SWD cycles with status {status:#04x}",
                cycles.len()
            )));
        }
        Ok(sampled_before_rising_edges(
            &reply,
            cycles.len(),
            self.swdio_after_last,
        ))
    }
}

/// Turns `count` samples taken just after each rising edge (packed least significant bit
/// first) into the levels just before each rising edge: sample `i` moves to cycle `i + 1`,
/// and cycle 0 takes `carry`, the last sample of the run before. `carry` becomes the last
/// sample of this run.
fn sampled_before_rising_edges(after: &[u8], count: usize, carry: &mut bool) -> Vec<u8> {
    let mut before = vec![0u8; count.div_ceil(8)];
    let mut level = *carry;
    for i in 0..count {
        if level {
            before[i / 8] |= 1 << (i % 8);
        }
        level = crate::swd::bit(after, i);
    }
    if count > 0 {
        *carry = level;
    }
    before
}

impl<T: JLinkTransport> Probe for JLink<T> {
    fn info(&mut self) -> Result<ProbeInfo> {
        let hardware = self.hardware.unwrap_or_default();
        Ok(ProbeInfo {
            firmware: FirmwareVersion {
                major: hardware.major,
                minor: hardware.minor,
                patch: hardware.revision,
            },
            capabilities: if self.interfaces & (1 << interface::JTAG) != 0 {
                Capabilities::SWD | Capabilities::JTAG | Capabilities::VOLTAGE_SENSE
            } else {
                Capabilities::SWD | Capabilities::VOLTAGE_SENSE
            },
            max_frame_len: u16::MAX,
        })
    }

    fn details(&mut self) -> ProbeDetails {
        ProbeDetails {
            protocol: Some(
                self.hardware
                    .map_or_else(|| "J-Link".to_owned(), |h| h.text()),
            ),
            firmware: (!self.firmware.is_empty()).then(|| self.firmware.clone()),
            product: self.product.clone(),
            serial_number: self.serial_number.clone(),
        }
    }

    fn set_clock(&mut self, hz: u32) -> Result<u32> {
        let max_hz = self.speeds.map_or(u32::MAX, |s| s.max_hz());
        // SET_SPEED takes kHz; 0xFFFF asks for adaptive clocking, which SWD lacks.
        let khz = (hz.min(max_hz) / 1000).clamp(1, 0xFFFE) as u16;
        self.clock_khz = Some(khz);
        if self.connected {
            self.set_speed(khz)?;
        }
        Ok(self.effective_hz(khz))
    }

    fn connect(&mut self, wire: Wire) -> Result<()> {
        let selected = match wire {
            Wire::Swd => interface::SWD,
            Wire::Jtag => {
                if self.interfaces & (1 << interface::JTAG) == 0 {
                    return Err(Error::Unsupported("this J-Link has no JTAG interface"));
                }
                interface::JTAG
            }
        };
        // Returns the interface selected before.
        self.command_u32(&[cmd::SELECT_IF, selected])?;
        // Selecting an interface resets the clock.
        self.set_speed(self.clock_khz.unwrap_or(DEFAULT_KHZ))?;
        self.swd.reset();
        // Nothing drives SWDIO yet, and it has a pull-up.
        self.swdio_after_last = true;
        self.jtag = wire == Wire::Jtag;
        self.connected = true;
        Ok(())
    }

    fn disconnect(&mut self) -> Result<()> {
        // The probe has no command to release the pins; it stops clocking.
        self.connected = false;
        Ok(())
    }

    /// With JTAG selected, the bits go out on TMS with TDI low, as CMSIS-DAP's
    /// `DAP_SWJ_Sequence` sends them.
    fn swj_sequence(&mut self, bit_count: u16, bits: &[u8]) -> Result<()> {
        self.require_connected()?;
        if self.jtag {
            let count = usize::from(bit_count);
            self.jtag_io(bits, &vec![0u8; count.div_ceil(8)], count)?;
            return Ok(());
        }
        let (swd, mut io) = self.split();
        swd.sequence(&mut io, bit_count, bits)
    }

    fn transfer(&mut self, ops: &[TransferOp], reads: &mut Vec<u32>) -> Result<()> {
        self.require_swd()?;
        let (swd, mut io) = self.split();
        swd.transfer(&mut io, ops, reads)
    }

    fn write_targetsel(&mut self, targetsel: u32) -> Result<()> {
        self.require_swd()?;
        let (swd, mut io) = self.split();
        swd.write_targetsel(&mut io, targetsel)
    }

    fn set_reset(&mut self, asserted: bool) -> Result<()> {
        let command = if asserted {
            cmd::HW_RESET0
        } else {
            cmd::HW_RESET1
        };
        self.transport.write(&[command])
    }

    fn jtag_sequence(&mut self, runs: &[JtagRun]) -> Result<Vec<Vec<u8>>> {
        self.require_connected()?;
        if !self.jtag {
            return Err(Error::Unsupported(
                "JTAG cycles while the J-Link is connected with SWD",
            ));
        }
        // One array of TMS and one of TDI for every cycle of every run, clocked together.
        let count: usize = runs.iter().map(|run| run.cycles).sum();
        let mut tms = vec![0u8; count.div_ceil(8)];
        let mut tdi = vec![0u8; count.div_ceil(8)];
        let mut at = 0;
        for run in runs {
            for i in 0..run.cycles {
                set_bit(&mut tms, at + i, run.tms);
                set_bit(&mut tdi, at + i, run.tdi_bit(i));
            }
            at += run.cycles;
        }
        let tdo = self.jtag_io(&tms, &tdi, count)?;
        let mut at = 0;
        Ok(runs
            .iter()
            .map(|run| {
                let out = if run.capture {
                    bit_slice(&tdo, at, run.cycles)
                } else {
                    Vec::new()
                };
                at += run.cycles;
                out
            })
            .collect())
    }

    fn target_voltage(&mut self) -> Result<u16> {
        // VTref in mV, then the levels of TCK, TDI, TDO, TMS, nRESET and nTRST.
        let mut reply = [0u8; 8];
        self.transport.write(&[cmd::GET_STATE])?;
        self.transport.read(&mut reply)?;
        Ok(u16::from_le_bytes([reply[0], reply[1]]))
    }
}

#[cfg(test)]
mod tests;
