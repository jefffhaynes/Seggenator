//! USB probes: listing and opening CMSIS-DAP probes, ST-LINKs and J-Links.

use dseg_core::discovery::{self, UsbDevice};

use dseg_core::usb_dap::UsbDap;
use dseg_core::usb_jlink::UsbJLink;
use dseg_core::usb_stlink::UsbStLink;
use dseg_core::{jlink, stlink};

use crate::error::{Error, Result};
use crate::types::{ProbeDescriptor, ProbeId, ProbeKind};
use crate::worker::{BoxProbe, BoxTransport};

/// Short prefix for probe ids, by product.
fn prefix(device: &UsbDevice) -> &'static str {
    let product = device.product.as_deref().unwrap_or("");
    match (device.vendor_id, device.product_id) {
        _ if product.contains("probe-hs") => "hs",
        _ if product.contains("probe-lite") => "lite",
        (0x2E8A, 0x000C) => "rpi",
        (0x0D28, 0x0204) => "daplink",
        (vid, pid) if stlink::is_stlink(vid, pid) => "stlink",
        (vid, pid) if jlink::is_jlink(vid, pid) => "jlink",
        _ => "dap",
    }
}

/// The stable id of a USB probe: a product prefix and the serial number, or the USB
/// location when the probe has no serial number.
pub(crate) fn probe_id(device: &UsbDevice) -> ProbeId {
    let tail = match &device.serial_number {
        Some(serial) if !serial.is_empty() => serial.clone(),
        _ => format!("at-{}", device.location),
    };
    ProbeId(format!("{}-{}", prefix(device), tail))
}

/// CMSIS-DAP probes, ST-LINKs and J-Links on USB.
pub(crate) fn list_probes() -> Result<Vec<ProbeDescriptor>> {
    let devices = discovery::list_usb_devices()?;
    Ok(devices
        .iter()
        .filter_map(|d| {
            let kind = if stlink::is_stlink(d.vendor_id, d.product_id) {
                ProbeKind::StLink
            } else if jlink::is_jlink(d.vendor_id, d.product_id) {
                ProbeKind::JLink
            } else if d.is_debug_probe() && is_cmsis_dap(d) {
                ProbeKind::CmsisDap
            } else {
                return None;
            };
            Some((d, kind))
        })
        .map(|(d, kind)| ProbeDescriptor {
            id: probe_id(d),
            name: d
                .product
                .clone()
                .or_else(|| d.known.map(|k| k.name.to_owned()))
                .unwrap_or_else(|| match kind {
                    ProbeKind::StLink => "ST-LINK".into(),
                    ProbeKind::JLink => "J-Link".into(),
                    _ => "CMSIS-DAP probe".into(),
                }),
            kind,
            vendor_id: Some(d.vendor_id),
            product_id: Some(d.product_id),
            serial_number: d.serial_number.clone(),
            location: Some(d.location.clone()),
            session: None,
        })
        .collect())
}

fn is_cmsis_dap(device: &UsbDevice) -> bool {
    device
        .product
        .as_deref()
        .is_some_and(|p| p.contains("CMSIS-DAP"))
        || device.known.is_some_and(|k| k.name.contains("CMSIS-DAP"))
}

/// Opens a CMSIS-DAP v2 probe's USB endpoints.
pub(crate) fn open(descriptor: &ProbeDescriptor) -> Result<BoxTransport> {
    let (Some(vid), Some(pid)) = (descriptor.vendor_id, descriptor.product_id) else {
        return Err(Error::ProbeNotFound(descriptor.id.clone()));
    };
    let dap = UsbDap::open(vid, pid, descriptor.serial_number.as_deref())?;
    Ok(Box::new(dap))
}

/// Opens an ST-LINK and starts its protocol.
pub(crate) fn open_stlink(descriptor: &ProbeDescriptor) -> Result<BoxProbe> {
    let Some(pid) = descriptor.product_id else {
        return Err(Error::ProbeNotFound(descriptor.id.clone()));
    };
    let link = UsbStLink::open_probe(pid, descriptor.serial_number.as_deref())?;
    Ok(Box::new(link))
}

/// Opens a J-Link and reads what it is and what it can do.
pub(crate) fn open_jlink(descriptor: &ProbeDescriptor) -> Result<BoxProbe> {
    let Some(pid) = descriptor.product_id else {
        return Err(Error::ProbeNotFound(descriptor.id.clone()));
    };
    let link = UsbJLink::open_probe(pid, descriptor.serial_number.as_deref())?;
    Ok(Box::new(link))
}
