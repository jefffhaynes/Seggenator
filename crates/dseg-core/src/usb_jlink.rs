//! J-Link over USB bulk endpoints.
//!
//! A J-Link's command interface is its vendor-specific USB interface (class, subclass and
//! protocol 0xFF) with one bulk OUT endpoint for commands and one bulk IN endpoint for
//! replies; the rest of its interfaces (a virtual COM port, on most models) are left
//! alone. On Windows, J-Links SEGGER ships now use WinUSB ("driverless mode"), which is
//! what this transport opens; older ones that still use SEGGER's own driver are switched
//! with `WinUSBEnable` in J-Link Commander. On Linux, the device needs a udev rule, which
//! dseg's packages and `install.sh` install (`packaging/linux/60-dseg.rules`), and so does
//! SEGGER's software package.

use std::collections::VecDeque;
use std::time::Duration;

use nusb::descriptors::TransferType;
use nusb::transfer::{Buffer, Bulk, Direction, In, Out, TransferError};
use nusb::{Endpoint, Interface, MaybeFuture};

use crate::jlink::{JLink, VENDOR_ID, cmd};
use crate::{Error, Result};

/// How long one command or reply may take before the probe is considered gone. SEGGER's
/// manual gives every USB operation 5 seconds.
const TIMEOUT: Duration = Duration::from_secs(5);

/// How long the first command of a session may wait to be taken. A J-Link takes no
/// command until the reply to the previous one is read, so one that a program left with
/// an unread reply refuses commands until it gives up on it.
const OPEN_WRITE_TIMEOUT: Duration = Duration::from_millis(500);

/// How many times the first command is tried, emptying the reply endpoint in between.
const OPEN_ATTEMPTS: usize = 8;

/// How long the reply endpoint must stay silent to count as empty.
const DRAIN_IDLE: Duration = Duration::from_millis(50);

/// The most leftover reply data read when the probe is opened.
const DRAIN_LIMIT: usize = 256 * 1024;

/// Interface class, subclass and protocol of the J-Link command interface.
const CLASS_VENDOR: u8 = 0xFF;

/// A J-Link's command endpoints.
pub struct UsbJLink {
    _interface: Interface,
    out: Endpoint<Bulk, Out>,
    input: Endpoint<Bulk, In>,
    in_packet: usize,
    /// Reply bytes received and not read yet: a reply can arrive in fewer or more
    /// transfers than it is read in.
    pending: VecDeque<u8>,
}

impl std::fmt::Debug for UsbJLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsbJLink")
            .field("out", &self.out.endpoint_address())
            .field("in", &self.input.endpoint_address())
            .finish()
    }
}

fn usb(context: &str, e: impl std::fmt::Display) -> Error {
    Error::Usb(format!("{context}: {e}"))
}

/// A failed transfer is a lost transport: commands and replies can no longer be matched
/// up, so the connection must not be used again.
fn transfer_error(context: &str, e: TransferError) -> Error {
    match e {
        TransferError::Disconnected => Error::Transport("the probe was unplugged".into()),
        TransferError::Cancelled => {
            Error::Transport(format!("{context}: the probe did not answer in time"))
        }
        other => Error::Transport(format!("{context}: {other}")),
    }
}

/// What to do when the operating system will not open the J-Link.
const OPEN_HELP: &str = "on Windows, the J-Link must use the WinUSB driver: current J-Links do \
    out of the box, and older ones switch with the WinUSBEnable command in SEGGER's J-Link \
    Commander; on Linux, install dseg's udev rules (its .deb, .rpm and install.sh do) or \
    SEGGER's";

impl UsbJLink {
    /// Opens the J-Link with this product id and, if given, this serial number, and starts
    /// the protocol on it.
    ///
    /// A program that ends between a command and its reply leaves the J-Link refusing new
    /// commands until it gives up on that reply. Opening reads and discards any reply left
    /// behind, and tries the first command again until the probe takes it.
    pub fn open_probe(product_id: u16, serial_number: Option<&str>) -> Result<JLink<Self>> {
        let (mut link, (product, serial)) = Self::open_device(product_id, serial_number)?;
        link.settle()?;
        JLink::new(link, product, serial)
    }

    #[allow(clippy::type_complexity)]
    fn open_device(
        product_id: u16,
        serial_number: Option<&str>,
    ) -> Result<(Self, (Option<String>, Option<String>))> {
        let info = nusb::list_devices()
            .wait()
            .map_err(|e| usb("listing USB devices", e))?
            .find(|d| {
                d.vendor_id() == VENDOR_ID
                    && d.product_id() == product_id
                    && serial_number.is_none_or(|s| d.serial_number() == Some(s))
            })
            .ok_or_else(|| Error::Usb("the probe is no longer connected".into()))?;
        let names = (
            info.product_string().map(str::to_owned),
            info.serial_number().map(str::to_owned),
        );
        let device = info
            .open()
            .wait()
            .map_err(|e| usb(&format!("opening the J-Link ({OPEN_HELP})"), e))?;
        let config = device
            .active_configuration()
            .map_err(|e| usb("reading the J-Link's configuration", e))?;
        // The vendor-specific interface with exactly one bulk endpoint each way; one with
        // subclass and protocol 0xFF too wins over one without.
        let mut found: Option<(bool, u8, u8, u8, usize)> = None;
        for group in config.interfaces() {
            let alt = group.first_alt_setting();
            if alt.class() != CLASS_VENDOR {
                continue;
            }
            let endpoints: Vec<_> = alt.endpoints().collect();
            if endpoints.len() != 2
                || endpoints
                    .iter()
                    .any(|e| e.transfer_type() != TransferType::Bulk)
            {
                continue;
            }
            let out = endpoints.iter().find(|e| e.direction() == Direction::Out);
            let input = endpoints.iter().find(|e| e.direction() == Direction::In);
            let (Some(out), Some(input)) = (out, input) else {
                continue;
            };
            let exact = alt.subclass() == CLASS_VENDOR && alt.protocol() == CLASS_VENDOR;
            if found.is_none_or(|(best, ..)| exact && !best) {
                found = Some((
                    exact,
                    group.interface_number(),
                    out.address(),
                    input.address(),
                    input.max_packet_size(),
                ));
            }
        }
        let Some((_, number, out_address, in_address, in_packet)) = found else {
            return Err(Error::Usb(
                "the device has no J-Link command interface (a vendor-specific interface \
                 with a bulk endpoint each way)"
                    .into(),
            ));
        };
        let interface = device.claim_interface(number).wait().map_err(|e| {
            usb(
                "claiming the J-Link (is J-Link Commander, a GDB server or another tool \
                 using it?)",
                e,
            )
        })?;
        let out = interface
            .endpoint::<Bulk, Out>(out_address)
            .map_err(|e| usb("opening the command endpoint", e))?;
        let input = interface
            .endpoint::<Bulk, In>(in_address)
            .map_err(|e| usb("opening the reply endpoint", e))?;
        Ok((
            Self {
                _interface: interface,
                out,
                input,
                in_packet: in_packet.max(1),
                pending: VecDeque::new(),
            },
            names,
        ))
    }

    /// Empties the reply endpoint and sends `GET_CAPS` until the probe takes it, then
    /// reads its reply, so that the J-Link is ready for [`JLink::new`].
    fn settle(&mut self) -> Result<()> {
        self.drain()?;
        let mut last = None;
        for _ in 0..OPEN_ATTEMPTS {
            match self.send(&[cmd::GET_CAPS], OPEN_WRITE_TIMEOUT) {
                Ok(()) => {
                    let mut caps = [0u8; 4];
                    return crate::jlink::JLinkTransport::read(self, &mut caps);
                }
                Err(Error::Transport(e)) => {
                    last = Some(e);
                    self.drain()?;
                }
                Err(other) => return Err(other),
            }
        }
        Err(Error::Transport(format!(
            "the J-Link is not taking commands ({}). A program may have stopped in the \
             middle of a command: unplug the J-Link and plug it back in",
            last.unwrap_or_default()
        )))
    }

    /// Reads and discards whatever the probe sends until it stays silent.
    fn drain(&mut self) -> Result<()> {
        self.pending.clear();
        let chunk = (8192 / self.in_packet).max(1) * self.in_packet;
        let mut drained = 0;
        while drained < DRAIN_LIMIT {
            let completion = self.input.transfer_blocking(Buffer::new(chunk), DRAIN_IDLE);
            drained += completion.actual_len;
            match completion.status {
                Ok(()) => {}
                Err(TransferError::Cancelled) if completion.actual_len == 0 => return Ok(()),
                Err(TransferError::Cancelled) => {}
                Err(TransferError::Stall) => {
                    let _ = self.input.clear_halt().wait();
                    return Ok(());
                }
                Err(e) => return Err(transfer_error("emptying the reply endpoint", e)),
            }
        }
        Ok(())
    }

    fn send(&mut self, bytes: &[u8], timeout: Duration) -> Result<()> {
        let mut buffer = Buffer::new(bytes.len());
        buffer.extend_from_slice(bytes);
        self.out
            .transfer_blocking(buffer, timeout)
            .status
            .map_err(|e| transfer_error("sending a command", e))
    }
}

impl crate::jlink::JLinkTransport for UsbJLink {
    fn write(&mut self, command: &[u8]) -> Result<()> {
        self.send(command, TIMEOUT)
    }

    fn read(&mut self, reply: &mut [u8]) -> Result<()> {
        while self.pending.len() < reply.len() {
            // Ask for whole USB packets: a short packet (or a zero-length one after a
            // reply that fills whole packets) ends a transfer early, and the loop asks
            // again for what is still missing.
            let missing = reply.len() - self.pending.len();
            let len = missing.div_ceil(self.in_packet) * self.in_packet;
            let completion = self.input.transfer_blocking(Buffer::new(len), TIMEOUT);
            completion
                .status
                .map_err(|e| transfer_error("reading a reply", e))?;
            self.pending
                .extend(&completion.buffer[..completion.actual_len]);
        }
        for byte in reply.iter_mut() {
            *byte = self.pending.pop_front().unwrap_or(0);
        }
        Ok(())
    }
}
