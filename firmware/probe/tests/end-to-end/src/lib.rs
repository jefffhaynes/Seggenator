//! The probe firmware, compiled for this computer, as something our CMSIS-DAP client and our
//! client for dseg's own protocol can talk to.
//!
//! [`Firmware`] is the whole C++ firmware, from the USB packets down to the chip's registers, on
//! a simulated probe (`tests/simulator`). The pins of that probe are wired to [`SwdWire`], a
//! debug port that follows the SWD protocol clock by clock, with a simulated chip behind it, or
//! to a [`SimChain`] of JTAG devices. So a test sees what a user would: our debugger, the
//! packets, the firmware, its timing at the pins, and a target.

use std::collections::VecDeque;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::NonNull;

use dseg_core::cmsis_dap::DapTransport;
use dseg_core::sim::SharedSim;
use dseg_core::sim::jtag::SimChain;
use dseg_core::swd::sim::SwdWire;
use dseg_core::{Error, Probe, Result, Transport};

/// The target's debug port, with a simulated chip behind it.
pub type Wire = SwdWire<SharedSim>;

/// "Nobody drives the line", next to 0 and 1.
const RELEASED: c_int = -1;

/// The simulated probe on the C++ side, which only that side can look into.
#[repr(C)]
struct SimulatedProbe {
    _private: [u8; 0],
}

/// `CallbackTarget::Callbacks` in `bridge.cpp`.
#[repr(C)]
struct Callbacks {
    context: *mut c_void,
    clock_rose: unsafe extern "C" fn(*mut c_void, c_int),
    driving: unsafe extern "C" fn(*mut c_void) -> c_int,
    reset_changed: unsafe extern "C" fn(*mut c_void, c_int),
}

/// `CallbackChain::Callbacks` in `bridge.cpp`.
#[repr(C)]
struct ChainCallbacks {
    context: *mut c_void,
    clock_rose: unsafe extern "C" fn(*mut c_void, c_int, c_int),
    data_out: unsafe extern "C" fn(*mut c_void) -> c_int,
    reset_changed: unsafe extern "C" fn(*mut c_void, c_int),
}

unsafe extern "C" {
    fn probe_create(target: Callbacks) -> *mut SimulatedProbe;
    fn probe_create_jtag(target: ChainCallbacks) -> *mut SimulatedProbe;
    fn probe_destroy(probe: *mut SimulatedProbe);
    fn probe_exchange(
        probe: *mut SimulatedProbe,
        request: *const u8,
        request_length: usize,
        response: *mut u8,
        response_size: usize,
    ) -> isize;
    fn probe_exchange_native(
        probe: *mut SimulatedProbe,
        request: *const u8,
        request_length: usize,
        response: *mut u8,
        response_size: usize,
    ) -> isize;
    fn probe_error(probe: *const SimulatedProbe) -> *const c_char;
    fn probe_set_round_trip(probe: *mut SimulatedProbe, cycles: u64);
    fn probe_now(probe: *const SimulatedProbe) -> u64;
}

/// `probe_exchange` or `probe_exchange_native`.
type Exchange =
    unsafe extern "C" fn(*mut SimulatedProbe, *const u8, usize, *mut u8, usize) -> isize;

/// # Safety
///
/// `context` must be the pointer in [`Firmware::target`], with no reference to it alive.
unsafe extern "C" fn clock_rose(context: *mut c_void, probe: c_int) {
    // SAFETY: the caller's promise.
    let wire = unsafe { &mut *context.cast::<Wire>() };
    wire.clock_cycle((probe != RELEASED).then_some(probe != 0));
}

/// # Safety
///
/// As for [`clock_rose`].
unsafe extern "C" fn driving(context: *mut c_void) -> c_int {
    // SAFETY: the caller's promise.
    let wire = unsafe { &*context.cast::<Wire>() };
    wire.driving().map_or(RELEASED, c_int::from)
}

/// # Safety
///
/// As for [`clock_rose`].
unsafe extern "C" fn reset_changed(context: *mut c_void, asserted: c_int) {
    // SAFETY: the caller's promise.
    let wire = unsafe { &mut *context.cast::<Wire>() };
    // The simulated chip has no way to refuse its reset line.
    let _ = wire.probe().set_reset(asserted != 0);
}

/// # Safety
///
/// As for [`clock_rose`], with a [`SimChain`] as the target.
unsafe extern "C" fn chain_clock_rose(context: *mut c_void, tms: c_int, tdi: c_int) {
    // SAFETY: the caller's promise.
    let chain = unsafe { &mut *context.cast::<SimChain>() };
    chain.clock_cycle(tms != 0, tdi != 0);
}

/// # Safety
///
/// As for [`chain_clock_rose`].
unsafe extern "C" fn chain_data_out(context: *mut c_void) -> c_int {
    // SAFETY: the caller's promise.
    let chain = unsafe { &*context.cast::<SimChain>() };
    c_int::from(chain.tdo())
}

/// # Safety
///
/// As for [`chain_clock_rose`].
unsafe extern "C" fn chain_reset_changed(context: *mut c_void, asserted: c_int) {
    // SAFETY: the caller's promise.
    let chain = unsafe { &mut *context.cast::<SimChain>() };
    // The simulated chain has no way to refuse its reset line.
    let _ = chain.set_reset(asserted != 0);
}

/// The firmware on a simulated probe, connected to a simulated target: a [`Wire`] or a
/// [`SimChain`].
#[derive(Debug)]
pub struct Firmware<T = Wire> {
    probe: NonNull<SimulatedProbe>,
    /// Owned by this object, and lent to the C++ side while [`run`](Self::run) runs.
    target: NonNull<T>,
    responses: VecDeque<Vec<u8>>,
}

impl Firmware<Wire> {
    /// A probe that has just started, with `sim` on its cable.
    pub fn new(sim: SharedSim) -> Self {
        let target = NonNull::from(Box::leak(Box::new(SwdWire::new(sim))));
        // SAFETY: the callbacks take the type that `context` points to, which stays alive until
        // the probe has been destroyed.
        let probe = unsafe {
            probe_create(Callbacks {
                context: target.as_ptr().cast(),
                clock_rose,
                driving,
                reset_changed,
            })
        };
        Self::connected(probe, target)
    }
}

impl Firmware<SimChain> {
    /// A probe that has just started, with `chain` on its cable.
    pub fn on_chain(chain: SimChain) -> Self {
        let target = NonNull::from(Box::leak(Box::new(chain)));
        // SAFETY: as in `new`.
        let probe = unsafe {
            probe_create_jtag(ChainCallbacks {
                context: target.as_ptr().cast(),
                clock_rose: chain_clock_rose,
                data_out: chain_data_out,
                reset_changed: chain_reset_changed,
            })
        };
        Self::connected(probe, target)
    }
}

impl<T> Firmware<T> {
    fn connected(probe: *mut SimulatedProbe, target: NonNull<T>) -> Self {
        Self {
            probe: NonNull::new(probe).expect("a simulated probe"),
            target,
            responses: VecDeque::new(),
        }
    }

    /// The target's end of the cable.
    pub fn wire(&mut self) -> &mut T {
        // SAFETY: the C++ side only uses the target inside `run`, which borrows `self` as this
        // does.
        unsafe { self.target.as_mut() }
    }

    /// Sends the firmware a request with `exchange`, copies its answer to `response` and returns
    /// the answer's length, or 0 if there is none.
    fn run(&mut self, exchange: Exchange, request: &[u8], response: &mut [u8]) -> usize {
        // SAFETY: the pointers and lengths describe live buffers, and no reference to the
        // target is alive, because one would borrow `self`.
        let length = unsafe {
            exchange(
                self.probe.as_ptr(),
                request.as_ptr(),
                request.len(),
                response.as_mut_ptr(),
                response.len(),
            )
        };
        usize::try_from(length).unwrap_or_else(|_| {
            // SAFETY: the probe keeps the message, which ends in a zero, until the next call.
            let message = unsafe { CStr::from_ptr(probe_error(self.probe.as_ptr())) };
            panic!(
                "the firmware misused the probe: {}",
                message.to_string_lossy()
            );
        })
    }

    /// How long the target's data takes to reach the probe's input after a clock edge, in
    /// cycles of the probe's 144 MHz clock.
    pub fn set_round_trip(&mut self, cycles: u64) {
        // SAFETY: the probe is alive as long as `self`.
        unsafe { probe_set_round_trip(self.probe.as_ptr(), cycles) }
    }

    /// Seconds that have passed on the simulated probe.
    pub fn seconds(&self) -> f64 {
        // SAFETY: the probe is alive as long as `self`.
        let cycles = unsafe { probe_now(self.probe.as_ptr()) };
        cycles as f64 / 144e6
    }
}

impl<T> Drop for Firmware<T> {
    fn drop(&mut self) {
        // SAFETY: both came from `new` or `on_chain`, and nothing uses them after this. The probe goes first,
        // because it lets go of the target's lines as it goes.
        unsafe {
            probe_destroy(self.probe.as_ptr());
            drop(Box::from_raw(self.target.as_ptr()));
        }
    }
}

impl<T> DapTransport for Firmware<T> {
    fn write_packet(&mut self, packet: &[u8]) -> Result<()> {
        let mut response = vec![0; 512];
        let length = self.run(probe_exchange, packet, &mut response);
        response.truncate(length);
        if length > 0 {
            self.responses.push_back(response);
        }
        Ok(())
    }

    fn read_packet(&mut self, buf: &mut [u8]) -> Result<usize> {
        let response = self
            .responses
            .pop_front()
            .ok_or_else(|| Error::Transport("the probe did not answer".into()))?;
        buf[..response.len()].copy_from_slice(&response);
        Ok(response.len())
    }
}

/// Frames of dseg's own protocol, over its USB interface.
impl<T> Transport for Firmware<T> {
    fn exchange(&mut self, request: &[u8], response: &mut [u8]) -> Result<usize> {
        match self.run(probe_exchange_native, request, response) {
            0 => Err(Error::Transport("the probe did not answer".into())),
            length => Ok(length),
        }
    }
}
