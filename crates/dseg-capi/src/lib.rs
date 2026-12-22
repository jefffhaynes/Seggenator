//! C ABI over `dseg-core`.
//!
//! Every exported symbol starts with `dseg_`. The header `include/dseg.h` is generated from
//! this file by the build script.
//!
//! Conventions:
//!
//! - Functions that can fail return `DSEG_OK` (zero) or a negative `DSEG_ERR_*` code, and
//!   leave a message for `dseg_last_error` on the calling thread.
//! - Objects returned through an out-pointer are owned by the caller and released with the
//!   matching `_free` function. Pointers into an object stay valid until it is freed.
//! - Strings are NUL-terminated UTF-8.

use std::cell::RefCell;
use std::ffi::{CString, c_char};
use std::ptr;

use dseg_core::discovery::{self, DeviceKind, UsbDevice};

/// The call succeeded.
pub const DSEG_OK: i32 = 0;
/// An argument was NULL or out of range.
pub const DSEG_ERR_INVALID_ARGUMENT: i32 = -1;
/// USB enumeration failed.
pub const DSEG_ERR_USB: i32 = -2;

const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "\0");

thread_local! {
    static LAST_ERROR: RefCell<Option<CString>> = const { RefCell::new(None) };
}

fn set_last_error(message: &str) {
    let message = CString::new(message.replace('\0', " ")).unwrap_or_default();
    LAST_ERROR.with(|e| *e.borrow_mut() = Some(message));
}

/// What a USB device was recognised as.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DsegDeviceKind {
    /// Not recognised.
    Unknown = 0,
    /// A debug probe.
    DebugProbe = 1,
    /// A logic analyzer.
    LogicAnalyzer = 2,
    /// A USB-to-serial or USB-to-MPSSE bridge.
    SerialAdapter = 3,
}

impl From<Option<DeviceKind>> for DsegDeviceKind {
    fn from(kind: Option<DeviceKind>) -> Self {
        match kind {
            None => DsegDeviceKind::Unknown,
            Some(DeviceKind::DebugProbe) => DsegDeviceKind::DebugProbe,
            Some(DeviceKind::LogicAnalyzer) => DsegDeviceKind::LogicAnalyzer,
            Some(DeviceKind::SerialAdapter) => DsegDeviceKind::SerialAdapter,
        }
    }
}

/// One USB device. String fields are NULL when the device reports nothing for them.
#[repr(C)]
#[derive(Debug)]
pub struct DsegUsbDevice {
    /// Vendor ID.
    pub vendor_id: u16,
    /// Product ID.
    pub product_id: u16,
    /// What the device was recognised as.
    pub kind: DsegDeviceKind,
    /// Name of the recognised device family, or NULL.
    pub known_name: *const c_char,
    /// Manufacturer string, or NULL.
    pub manufacturer: *const c_char,
    /// Product string, or NULL.
    pub product: *const c_char,
    /// Serial number, or NULL.
    pub serial_number: *const c_char,
    /// Bus and port path, such as "1-8".
    pub location: *const c_char,
}

/// A list of USB devices, from `dseg_usb_list`.
#[derive(Debug)]
pub struct DsegUsbDeviceList {
    devices: Vec<DsegUsbDevice>,
    /// Owns the strings the devices point to.
    _strings: Vec<CString>,
}

impl DsegUsbDeviceList {
    fn new(devices: &[UsbDevice]) -> Self {
        let mut strings = Vec::new();
        let mut keep = |s: Option<&str>| -> *const c_char {
            match s.and_then(|s| CString::new(s).ok()) {
                Some(s) => {
                    // The pointer targets the string's heap buffer, which does not move
                    // when the `CString` itself is moved into the vector.
                    let p = s.as_ptr();
                    strings.push(s);
                    p
                }
                None => ptr::null(),
            }
        };
        let devices = devices
            .iter()
            .map(|d| DsegUsbDevice {
                vendor_id: d.vendor_id,
                product_id: d.product_id,
                kind: d.known.map(|k| k.kind).into(),
                known_name: keep(d.known.map(|k| k.name)),
                manufacturer: keep(d.manufacturer.as_deref()),
                product: keep(d.product.as_deref()),
                serial_number: keep(d.serial_number.as_deref()),
                location: keep(Some(&d.location)),
            })
            .collect();
        Self {
            devices,
            _strings: strings,
        }
    }
}

/// Library version, such as "0.1.0". The string is static.
#[unsafe(no_mangle)]
pub extern "C" fn dseg_version() -> *const c_char {
    VERSION.as_ptr().cast()
}

/// Message describing the last failure on the calling thread, or NULL if there was none.
/// The string stays valid until the next failing call on the same thread.
#[unsafe(no_mangle)]
pub extern "C" fn dseg_last_error() -> *const c_char {
    LAST_ERROR.with(|e| e.borrow().as_ref().map_or(ptr::null(), |s| s.as_ptr()))
}

/// Enumerates USB devices, recognised debug probes first, and stores a new list in `*out`.
/// On failure `*out` is set to NULL.
///
/// # Safety
///
/// `out` must be NULL or point to writable storage for one pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dseg_usb_list(out: *mut *mut DsegUsbDeviceList) -> i32 {
    if out.is_null() {
        set_last_error("dseg_usb_list: out is NULL");
        return DSEG_ERR_INVALID_ARGUMENT;
    }
    let (list, code) = match discovery::list_usb_devices() {
        Ok(devices) => (
            Box::into_raw(Box::new(DsegUsbDeviceList::new(&devices))),
            DSEG_OK,
        ),
        Err(e) => {
            set_last_error(&e.to_string());
            (ptr::null_mut(), DSEG_ERR_USB)
        }
    };
    // SAFETY: `out` is non-null and the caller guarantees it is writable.
    unsafe { out.write(list) };
    code
}

/// Number of devices in `list`; 0 when `list` is NULL.
///
/// # Safety
///
/// `list` must be NULL or a list from `dseg_usb_list` that has not been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dseg_usb_list_len(list: *const DsegUsbDeviceList) -> usize {
    // SAFETY: the caller guarantees `list` is NULL or valid.
    unsafe { list.as_ref() }.map_or(0, |l| l.devices.len())
}

/// Device `index` of `list`, or NULL when `list` is NULL or `index` is out of range. The
/// device stays valid until the list is freed.
///
/// # Safety
///
/// `list` must be NULL or a list from `dseg_usb_list` that has not been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dseg_usb_list_get(
    list: *const DsegUsbDeviceList,
    index: usize,
) -> *const DsegUsbDevice {
    // SAFETY: the caller guarantees `list` is NULL or valid.
    unsafe { list.as_ref() }
        .and_then(|l| l.devices.get(index))
        .map_or(ptr::null(), ptr::from_ref)
}

/// Frees a list from `dseg_usb_list`. NULL is ignored.
///
/// # Safety
///
/// `list` must be NULL or a list from `dseg_usb_list` that has not been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dseg_usb_list_free(list: *mut DsegUsbDeviceList) {
    if !list.is_null() {
        // SAFETY: the list was created by `Box::into_raw` in `dseg_usb_list` and, by the
        // caller's guarantee, has not been freed.
        drop(unsafe { Box::from_raw(list) });
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::CStr;

    use super::*;
    use dseg_core::discovery::identify;

    fn c_str(p: *const c_char) -> Option<String> {
        // SAFETY: the pointers under test are NULL or point into a live list.
        (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
    }

    #[test]
    fn version_matches_the_crate() {
        assert_eq!(
            c_str(dseg_version()).as_deref(),
            Some(env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn list_entries_point_at_owned_strings() {
        let devices = [UsbDevice {
            vendor_id: 0x1366,
            product_id: 0x1020,
            manufacturer: None,
            product: Some("J-Link".into()),
            serial_number: Some("000123456789".into()),
            location: "1-8".into(),
            known: identify(0x1366, 0x1020, Some("J-Link")),
        }];
        let list = Box::into_raw(Box::new(DsegUsbDeviceList::new(&devices)));
        // SAFETY: `list` is a live list created above, freed at the end of the test.
        unsafe {
            assert_eq!(dseg_usb_list_len(list), 1);
            assert!(dseg_usb_list_get(list, 1).is_null());
            let d = &*dseg_usb_list_get(list, 0);
            assert_eq!((d.vendor_id, d.product_id), (0x1366, 0x1020));
            assert_eq!(d.kind, DsegDeviceKind::DebugProbe);
            assert_eq!(c_str(d.known_name).as_deref(), Some("SEGGER J-Link"));
            assert_eq!(c_str(d.manufacturer), None);
            assert_eq!(c_str(d.serial_number).as_deref(), Some("000123456789"));
            assert_eq!(c_str(d.location).as_deref(), Some("1-8"));
            dseg_usb_list_free(list);
        }
    }

    #[test]
    fn null_arguments_are_handled() {
        // SAFETY: NULL is allowed for every pointer argument of these functions.
        unsafe {
            assert_eq!(dseg_usb_list(ptr::null_mut()), DSEG_ERR_INVALID_ARGUMENT);
            assert!(c_str(dseg_last_error()).unwrap().contains("NULL"));
            assert_eq!(dseg_usb_list_len(ptr::null()), 0);
            assert!(dseg_usb_list_get(ptr::null(), 0).is_null());
            dseg_usb_list_free(ptr::null_mut());
        }
    }
}
