//! ST-LINK over USB bulk endpoints.
//!
//! An ST-LINK takes 16-byte commands on interface 0: on a bulk OUT endpoint (0x02 on an
//! ST-LINK/V2, 0x01 on later ones), then any data the command writes on the same
//! endpoint, and answers on bulk IN endpoint 0x81. On Windows, ST's ST-LINK driver binds
//! WinUSB to that interface, which is what this transport opens; on Linux, the device
//! needs a udev rule like any other probe.

use std::time::{Duration, Instant};

use nusb::transfer::{Buffer, Bulk, In, Out, TransferError};
use nusb::{Endpoint, Interface, MaybeFuture};

use crate::stlink::{StLink, StLinkTransport, VENDOR_ID, is_stlink, pid};
use crate::{Error, Result};

/// How long one command or answer may take before the probe is considered gone. Entering
/// SWD mode with a slow clock is the slowest command.
const TIMEOUT: Duration = Duration::from_secs(3);

/// The debug interface.
const INTERFACE: u8 = 0;

/// The endpoint answers arrive on.
const IN_ENDPOINT: u8 = 0x81;

/// How long each read waits for leftover answer data when the probe is opened. A healthy
/// ST-LINK has nothing to send, so one wait this long is what emptying costs on each open.
const DRAIN_TIMEOUT: Duration = Duration::from_millis(50);

/// The most leftover answer data read when the probe is opened, which is more than any
/// one answer.
const DRAIN_LIMIT: usize = 64 * 1024;

/// How long a reset ST-LINK has to come back on the bus.
const REENUMERATE_TIMEOUT: Duration = Duration::from_secs(5);

/// An ST-LINK's command endpoints.
pub struct UsbStLink {
    _interface: Interface,
    out: Endpoint<Bulk, Out>,
    input: Endpoint<Bulk, In>,
    in_packet: usize,
}

impl std::fmt::Debug for UsbStLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsbStLink")
            .field("out", &self.out.endpoint_address())
            .field("in", &self.input.endpoint_address())
            .finish()
    }
}

fn usb(context: &str, e: impl std::fmt::Display) -> Error {
    Error::Usb(format!("{context}: {e}"))
}

/// A failed transfer is a lost transport: commands and answers can no longer be matched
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

impl UsbStLink {
    /// Opens the debug interface of the ST-LINK with this product id and, if given, this
    /// serial number.
    pub fn open(product_id: u16, serial_number: Option<&str>) -> Result<Self> {
        Self::open_device(product_id, serial_number).map(|(link, _)| link)
    }

    /// Opens the ST-LINK with this product id and, if given, this serial number, and
    /// starts the protocol on it.
    ///
    /// A program that ends in the middle of a command can leave an ST-LINK waiting to
    /// finish it, and it then ignores new commands. Opening reads and discards any answer
    /// left behind; if the probe still does not answer, it is reset where the operating
    /// system allows (not on Windows, where WinUSB cannot reset a device), its endpoints
    /// are reset, and the protocol is started once more.
    pub fn open_probe(product_id: u16, serial_number: Option<&str>) -> Result<StLink<Self>> {
        let (link, (product, serial)) = Self::open_device(product_id, serial_number)?;
        let first = match StLink::new(link, product.clone(), serial.clone()) {
            Err(Error::Transport(e)) => e,
            other => return other,
        };
        let serial_number = serial.as_deref().or(serial_number);
        Self::reset_device(product_id, serial_number);
        let (mut link, _) = Self::open_device(product_id, serial_number)?;
        link.clear_halts();
        link.drain()?;
        StLink::new(link, product, serial).map_err(|e| match e {
            Error::Transport(again) => Error::Transport(format!(
                "the ST-LINK is not answering ({again}; before recovery: {first}). A \
                 program may have stopped in the middle of a command: unplug the ST-LINK \
                 and plug it back in"
            )),
            other => other,
        })
    }

    /// Finds the ST-LINK with this product id and, if given, this serial number.
    fn find(product_id: u16, serial_number: Option<&str>) -> Result<nusb::DeviceInfo> {
        nusb::list_devices()
            .wait()
            .map_err(|e| usb("listing USB devices", e))?
            .find(|d| {
                d.vendor_id() == VENDOR_ID
                    && d.product_id() == product_id
                    && serial_number.is_none_or(|s| d.serial_number() == Some(s))
            })
            .ok_or_else(|| Error::Usb("the probe is no longer connected".into()))
    }

    /// Resets the ST-LINK through the operating system, which restarts its firmware, and
    /// waits for it to come back on the bus. Does nothing where resetting is not
    /// supported, such as on Windows.
    fn reset_device(product_id: u16, serial_number: Option<&str>) {
        let Ok(device) = Self::find(product_id, serial_number).and_then(|info| {
            info.open()
                .wait()
                .map_err(|e| usb("opening the ST-LINK", e))
        }) else {
            return;
        };
        if device.reset().wait().is_err() {
            return;
        }
        drop(device);
        // The device leaves the bus and enumerates again, which takes most of a second.
        std::thread::sleep(Duration::from_secs(1));
        let deadline = Instant::now() + REENUMERATE_TIMEOUT;
        while Self::find(product_id, serial_number).is_err() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    #[allow(clippy::type_complexity)]
    fn open_device(
        product_id: u16,
        serial_number: Option<&str>,
    ) -> Result<(Self, (Option<String>, Option<String>))> {
        if !is_stlink(VENDOR_ID, product_id) {
            return Err(Error::InvalidArgument("not an ST-LINK product id"));
        }
        let info = Self::find(product_id, serial_number)?;
        let names = (
            info.product_string().map(str::to_owned),
            info.serial_number().map(str::to_owned),
        );
        let device = info.open().wait().map_err(|e| {
            usb(
                "opening the ST-LINK (on Windows, install ST's ST-LINK USB driver; on Linux, \
                 check the udev rules)",
                e,
            )
        })?;
        let interface = device.claim_interface(INTERFACE).wait().map_err(|e| {
            usb(
                "claiming the ST-LINK (is STM32CubeIDE, STM32CubeProgrammer or another tool \
                 using it?)",
                e,
            )
        })?;
        let out_address = if product_id == pid::V2 { 0x02 } else { 0x01 };
        let out = interface
            .endpoint::<Bulk, Out>(out_address)
            .map_err(|e| usb("opening the command endpoint", e))?;
        let input = interface
            .endpoint::<Bulk, In>(IN_ENDPOINT)
            .map_err(|e| usb("opening the answer endpoint", e))?;
        let in_packet = input.max_packet_size().max(1);
        let mut link = Self {
            _interface: interface,
            out,
            input,
            in_packet,
        };
        link.drain()?;
        Ok((link, names))
    }

    /// Reads and discards any answer the ST-LINK still holds for a command whose program
    /// ended before reading it: until that answer is read, the ST-LINK takes no new
    /// commands.
    fn drain(&mut self) -> Result<()> {
        let chunk = (8192 / self.in_packet).max(1) * self.in_packet;
        let mut drained = 0;
        while drained < DRAIN_LIMIT {
            let completion = self
                .input
                .transfer_blocking(Buffer::new(chunk), DRAIN_TIMEOUT);
            drained += completion.actual_len;
            match completion.status {
                // A zero-length packet ends an answer that filled whole packets.
                Ok(()) if completion.actual_len == 0 => return Ok(()),
                Ok(()) => {}
                // Nothing more arrived in time: the endpoint is empty.
                Err(TransferError::Cancelled) if completion.actual_len == 0 => return Ok(()),
                Err(TransferError::Cancelled) => {}
                Err(TransferError::Stall) => {
                    let _ = self.input.clear_halt().wait();
                    return Ok(());
                }
                Err(e) => return Err(transfer_error("emptying the answer endpoint", e)),
            }
        }
        Ok(())
    }

    /// Clears a halt on both endpoints, which also resets their data toggles on the host
    /// and on the probe, in case a transfer cut off in the middle left them out of step.
    fn clear_halts(&mut self) {
        let _ = self.out.clear_halt().wait();
        let _ = self.input.clear_halt().wait();
    }

    fn send(&mut self, bytes: &[u8], context: &str) -> Result<()> {
        let mut buffer = Buffer::new(bytes.len());
        buffer.extend_from_slice(bytes);
        self.out
            .transfer_blocking(buffer, TIMEOUT)
            .status
            .map_err(|e| transfer_error(context, e))
    }
}

impl StLinkTransport for UsbStLink {
    fn command(&mut self, command: &[u8; 16], data_out: &[u8], data_in: &mut [u8]) -> Result<()> {
        self.send(command, "sending a command")?;
        if !data_out.is_empty() {
            self.send(data_out, "sending data")?;
        }
        if data_in.is_empty() {
            return Ok(());
        }
        // Ask for whole USB packets: a short packet ends the answer early.
        let len = data_in.len().div_ceil(self.in_packet) * self.in_packet;
        let completion = self.input.transfer_blocking(Buffer::new(len), TIMEOUT);
        completion
            .status
            .map_err(|e| transfer_error("reading an answer", e))?;
        let n = completion.actual_len.min(data_in.len());
        if n < data_in.len() {
            return Err(Error::Transport(format!(
                "the ST-LINK answered {n} bytes where {} were expected",
                data_in.len()
            )));
        }
        data_in.copy_from_slice(&completion.buffer[..n]);
        Ok(())
    }
}
