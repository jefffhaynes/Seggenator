//! CMSIS-DAP v2 over USB bulk endpoints.
//!
//! A CMSIS-DAP v2 probe has a vendor-specific interface whose string contains
//! `CMSIS-DAP`, with a bulk OUT endpoint for commands, a bulk IN endpoint for responses,
//! and optionally a second bulk IN endpoint for SWO. On Windows, MS OS 2.0 descriptors
//! bind WinUSB to it, so no driver install is needed.

use std::time::Duration;

use nusb::transfer::{Buffer, Bulk, In, Out, TransferError};
use nusb::{Endpoint, Interface, MaybeFuture};

use crate::cmsis_dap::DapTransport;
use crate::{Error, Result};

/// How long one packet may take before the probe is considered gone.
const TIMEOUT: Duration = Duration::from_secs(2);

/// Interface class code for vendor-specific interfaces.
const CLASS_VENDOR: u8 = 0xFF;

/// A CMSIS-DAP v2 probe's bulk endpoints.
pub struct UsbDap {
    _interface: Interface,
    out: Endpoint<Bulk, Out>,
    input: Endpoint<Bulk, In>,
    in_len: usize,
}

impl std::fmt::Debug for UsbDap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsbDap")
            .field("out", &self.out.endpoint_address())
            .field("in", &self.input.endpoint_address())
            .finish()
    }
}

fn usb(context: &str, e: impl std::fmt::Display) -> Error {
    Error::Usb(format!("{context}: {e}"))
}

impl UsbDap {
    /// Opens the CMSIS-DAP v2 interface of the device with these ids and, if given, this
    /// serial number.
    pub fn open(vendor_id: u16, product_id: u16, serial_number: Option<&str>) -> Result<Self> {
        let info = nusb::list_devices()
            .wait()
            .map_err(|e| usb("listing USB devices", e))?
            .find(|d| {
                d.vendor_id() == vendor_id
                    && d.product_id() == product_id
                    && serial_number.is_none_or(|s| d.serial_number() == Some(s))
            })
            .ok_or_else(|| Error::Usb("the probe is no longer connected".into()))?;
        let candidates: Vec<u8> = info
            .interfaces()
            .filter(|i| {
                i.class() == CLASS_VENDOR
                    && i.interface_string().is_none_or(|s| s.contains("CMSIS-DAP"))
            })
            .map(|i| i.interface_number())
            .collect();
        let device = info.open().wait().map_err(|e| {
            usb(
                "opening the probe (on Linux, check the udev rules; on Windows, that WinUSB is bound)",
                e,
            )
        })?;
        let config = device
            .active_configuration()
            .map_err(|e| usb("reading the configuration", e))?;
        for group in config.interfaces() {
            let number = group.interface_number();
            if !candidates.is_empty() && !candidates.contains(&number) {
                continue;
            }
            let alt = group.first_alt_setting();
            if alt.class() != CLASS_VENDOR {
                continue;
            }
            // When the OS did not cache the interface string, read it from the device.
            if candidates.is_empty() {
                let name = alt.string_index().and_then(|index| {
                    device
                        .get_string_descriptor(index, 0x0409, TIMEOUT)
                        .wait()
                        .ok()
                });
                if !name.is_some_and(|n| n.contains("CMSIS-DAP")) {
                    continue;
                }
            }
            let bulk: Vec<_> = alt
                .endpoints()
                .filter(|e| e.transfer_type() == nusb::descriptors::TransferType::Bulk)
                .collect();
            // The first bulk IN carries responses; a second one, if present, carries SWO.
            let out = bulk
                .iter()
                .find(|e| e.direction() == nusb::transfer::Direction::Out);
            let input = bulk
                .iter()
                .find(|e| e.direction() == nusb::transfer::Direction::In);
            let (Some(out), Some(input)) = (out, input) else {
                continue;
            };
            let (out_address, in_address, in_mps) =
                (out.address(), input.address(), input.max_packet_size());
            let interface = device.claim_interface(number).wait().map_err(|e| {
                usb(
                    "claiming the CMSIS-DAP interface (is another tool using the probe?)",
                    e,
                )
            })?;
            let out = interface
                .endpoint::<Bulk, Out>(out_address)
                .map_err(|e| usb("opening the command endpoint", e))?;
            let input = interface
                .endpoint::<Bulk, In>(in_address)
                .map_err(|e| usb("opening the response endpoint", e))?;
            // Responses are at most one DAP packet, never more than 1024 bytes; ask for a
            // whole number of USB packets.
            let in_len = 1024usize.div_ceil(in_mps.max(1)) * in_mps.max(1);
            return Ok(Self {
                _interface: interface,
                out,
                input,
                in_len,
            });
        }
        Err(Error::Usb(
            "the device has no CMSIS-DAP v2 interface (CMSIS-DAP v1 over HID is not supported)"
                .into(),
        ))
    }
}

/// A failed packet transfer is a [`Error::Transport`] failure, not a USB enumeration
/// error: the probe is gone, or commands already sent may still be answered later, so the
/// command and response streams can no longer be matched up and the connection must not
/// be used again.
fn transfer_error(context: &str, e: TransferError) -> Error {
    match e {
        TransferError::Disconnected => Error::Transport("the probe was unplugged".into()),
        TransferError::Cancelled => {
            Error::Transport(format!("{context}: the probe did not answer in time"))
        }
        other => Error::Transport(format!("{context}: {other}")),
    }
}

impl DapTransport for UsbDap {
    fn write_packet(&mut self, packet: &[u8]) -> Result<()> {
        let mut buffer = Buffer::new(packet.len());
        buffer.extend_from_slice(packet);
        let completion = self.out.transfer_blocking(buffer, TIMEOUT);
        completion
            .status
            .map_err(|e| transfer_error("sending a command", e))
    }

    fn read_packet(&mut self, buf: &mut [u8]) -> Result<usize> {
        let completion = self
            .input
            .transfer_blocking(Buffer::new(self.in_len), TIMEOUT);
        completion
            .status
            .map_err(|e| transfer_error("reading a response", e))?;
        let n = completion.actual_len.min(buf.len());
        buf[..n].copy_from_slice(&completion.buffer[..n]);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_packet_transfers_are_transport_errors() {
        // Every failure, an unplug included, must read as a lost transport so that the
        // engine marks the session's probe as lost instead of reusing the connection.
        for e in [
            TransferError::Disconnected,
            TransferError::Cancelled,
            TransferError::Stall,
            TransferError::Fault,
        ] {
            let err = transfer_error("reading a response", e);
            assert!(matches!(err, Error::Transport(_)), "{err:?}");
        }
    }
}
