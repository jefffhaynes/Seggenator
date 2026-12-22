//! RTT on a `dseg-engine` session.
//!
//! [`start`] runs an [`RttService`] on the session's blocking memory access, so RTT shares
//! the probe with every other client of the engine: an agent can debug while a person
//! watches the console. Triggers halt the core through the engine, and resets the engine
//! sees are marked on the timeline even when they happen between two polls.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake};

use dseg_engine::{CoreId, EventKind, MemoryKind, Session, TargetInfo};
use tokio::sync::broadcast::error::TryRecvError;

use crate::elf::Firmware;
use crate::locate::{Locate, MemRegion};
use crate::log::RttLog;
use crate::service::{RttService, ServiceHooks};
use crate::session::SessionConfig;

/// Most bytes scanned per RAM region. Chips the engine does not recognise report the whole
/// architectural SRAM range (512 MiB); the control block sits in `.bss`, near the start.
pub const MAX_SCAN_PER_REGION: u64 = 1024 * 1024;

/// The target's RAM, from the engine's memory map, capped for scanning.
pub fn ram_regions(target: &TargetInfo) -> Vec<MemRegion> {
    target
        .memory
        .iter()
        .filter(|r| r.kind == MemoryKind::Ram && r.size > 0)
        .map(|r| MemRegion::new(r.start, r.size.min(MAX_SCAN_PER_REGION)))
        .collect()
}

/// The best way to find the control block: the ELF symbol, else the ELF's RAM sections,
/// else the target's RAM.
pub fn locate(target: &TargetInfo, firmware: Option<&Firmware>) -> Locate {
    if let Some(address) = firmware.and_then(|f| f.rtt_address) {
        return Locate::Address(address);
    }
    match firmware.map(|f| f.ram.clone()).filter(|r| !r.is_empty()) {
        Some(ram) => Locate::Scan(ram),
        None => Locate::Scan(ram_regions(target)),
    }
}

/// Runs a future to completion on the calling thread. The engine's calls complete when its
/// worker thread answers, so no runtime is needed.
pub fn block_on<F: Future>(future: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Arc::new(Unpark(std::thread::current())).into();
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(v) = future.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::park();
    }
}

/// Starts RTT on an engine session. Triggers halt core 0 through the engine.
pub fn start(session: &Session, config: SessionConfig, log: RttLog) -> RttService {
    let halt_session = session.clone();
    let mut events = session.subscribe();
    let id = session.id();
    let hooks = ServiceHooks {
        halt: Some(Box::new(move || {
            block_on(halt_session.halt(CoreId(0)))
                .map(|_| ())
                .map_err(|e| e.to_string())
        })),
        resets: Some(Box::new(move || {
            loop {
                match events.try_recv() {
                    Ok(e) if e.session == Some(id) => {
                        if let EventKind::Reset { kind } = e.kind {
                            return Some(match kind {
                                Some(k) => format!("{k:?} reset by a client"),
                                None => "the target reset itself".into(),
                            });
                        }
                    }
                    Ok(_) => {}
                    Err(TryRecvError::Lagged(_)) => {}
                    Err(_) => return None,
                }
            }
        })),
    };
    RttService::start(session.blocking_memory(), config, log, hooks)
}
