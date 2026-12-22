//! Simulated boards to try the server without hardware. Each is one of the engine's
//! simulated probes and targets, with demo firmware that writes RTT logs into its RAM in
//! real time and, in the demo scenario, hard-faults every twelve seconds and is reset by
//! its watchdog once the core runs again.
//!
//! - [`Demo::start`]: a generic Cortex-M4F. Logs, faults and resets, but no symbols.
//! - [`Demo::stm32f4`]: a simulated STM32F407 whose flash holds the dseg-sym test
//!   firmware, with its ELF and source files written to a directory and loaded when a
//!   session opens, so functions, source lines, backtraces and variables work too.
//!
//! ```no_run
//! # async fn demo() {
//! let demo = dseg_server::sim::Demo::start(dseg_server::sim::Scenario::Demo);
//! let server = dseg_server::Server::new(demo.engine.clone(), Default::default());
//! # }
//! ```

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use dseg_engine::sim::{SharedSim, SimChip, SimTarget, Stm32F4Sim};
use dseg_engine::{Engine, EngineConfig, Simulator};
use dseg_rtt::sim::DemoFirmware;
use dseg_sym::Symbols;

pub use dseg_rtt::sim::Scenario;

/// An engine with one simulated probe and target running demo firmware. The firmware stops
/// when this is dropped, and files written for the board are removed.
#[derive(Debug)]
pub struct Demo {
    /// The engine.
    pub engine: Engine,
    /// The simulated probe, and direct access to its target for tests.
    pub simulator: Simulator,
    /// The firmware ELF the board runs, when it has one: pass it to the server with
    /// [`ServerConfig::images`](crate::ServerConfig::images) so sessions load it.
    pub image: Option<PathBuf>,
    stop: Arc<AtomicBool>,
    fault: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    files: Option<PathBuf>,
}

impl Demo {
    /// Starts an engine without USB probes, with a generic simulated board.
    pub fn start(scenario: Scenario) -> Demo {
        Self::with_engine(
            Engine::new(EngineConfig {
                usb: false,
                ..Default::default()
            }),
            scenario,
        )
    }

    /// Adds a generic simulated board to an existing engine, which may also find real
    /// probes.
    pub fn with_engine(engine: Engine, scenario: Scenario) -> Demo {
        let simulator = engine.add_simulator(SimTarget::free_running());
        Self::run(engine, simulator, Board::Generic, scenario, None, None)
    }

    /// Adds a simulated STM32F407 running the dseg-sym test firmware to an existing
    /// engine, writing its ELF and sources into `dir`, which is created and, when the
    /// demo is dropped, removed.
    ///
    /// The firmware is a motor control loop whose `motor_step` calls `ratio()` with a
    /// zero divisor; the demo scenario's fault is that division by zero, with the
    /// registers and stack of the real firmware at that instruction. While it runs,
    /// `g_ticks` counts milliseconds.
    pub fn stm32f4(engine: Engine, scenario: Scenario, dir: &Path) -> std::io::Result<Demo> {
        std::fs::create_dir_all(dir)?;
        for (name, bytes) in FIRMWARE_FILES {
            std::fs::write(dir.join(name), bytes)?;
        }
        let elf = dir.join(FIRMWARE_FILES[0].0);
        let board = Stm32Board::new().map_err(std::io::Error::other)?;
        let simulator = engine.add_simulator(SimTarget::with_chip(SimChip::Stm32F4(
            Stm32F4Sim::stm32f407(),
        )));
        {
            let mut target = simulator.sim.lock();
            if let SimChip::Stm32F4(chip) = target.chip_mut() {
                for (address, bytes) in &board.segments {
                    chip.flash.load(*address, bytes);
                }
            }
        }
        Ok(Self::run(
            engine,
            simulator,
            Board::Stm32F4(Box::new(board)),
            scenario,
            Some(elf),
            Some(dir.to_owned()),
        ))
    }

    fn run(
        engine: Engine,
        simulator: Simulator,
        board: Board,
        scenario: Scenario,
        image: Option<PathBuf>,
        files: Option<PathBuf>,
    ) -> Demo {
        let stop = Arc::new(AtomicBool::new(false));
        let fault = Arc::new(AtomicBool::new(false));
        let thread = {
            let (sim, stop, fault) = (simulator.sim.clone(), stop.clone(), fault.clone());
            std::thread::Builder::new()
                .name("demo-firmware".into())
                .spawn(move || run_firmware(&sim, board, scenario, &stop, &fault))
                .ok()
        };
        Demo {
            engine,
            simulator,
            image,
            stop,
            fault,
            thread,
            files,
        }
    }

    /// Makes the firmware hard-fault now instead of at its next scheduled fault, in any
    /// scenario.
    pub fn fault_now(&self) {
        self.fault.store(true, Ordering::Relaxed);
    }
}

impl Drop for Demo {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let Some(dir) = &self.files {
            for (name, _) in FIRMWARE_FILES {
                let _ = std::fs::remove_file(dir.join(name));
            }
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// The dseg-sym test firmware built for an STM32F407, and its sources. The ELF comes
/// first. The DWARF names the sources relative to the build directory, so they are
/// written beside the ELF, where the server looks for them.
const FIRMWARE_FILES: [(&str, &[u8]); 5] = [
    (
        "firmware-stm32f4.elf",
        include_bytes!("../../dseg-sym/tests/fixture/firmware-stm32f4.elf"),
    ),
    (
        "main.c",
        include_bytes!("../../dseg-sym/tests/fixture/main.c"),
    ),
    (
        "util.c",
        include_bytes!("../../dseg-sym/tests/fixture/util.c"),
    ),
    (
        "motor.h",
        include_bytes!("../../dseg-sym/tests/fixture/motor.h"),
    ),
    (
        "startup.c",
        include_bytes!("../../dseg-sym/tests/fixture/startup.c"),
    ),
];
/// The firmware's registers and RAM, captured at the instruction that divides by zero.
const SNAPSHOT: &str = include_str!("../../dseg-sym/tests/fixture/snapshot-stm32f4.json");

const AIRCR: u32 = 0xE000_ED0C;
const AIRCR_SYSRESETREQ: u32 = (0x05FA << 16) | (1 << 2);
const VTOR: u32 = 0xE000_ED08;
const CFSR: u32 = 0xE000_ED28;
const CFSR_DIVBYZERO: u32 = 1 << 25;
const HFSR: u32 = 0xE000_ED2C;
const HFSR_FORCED: u32 = 1 << 30;
const HARD_FAULT: u16 = 3;
const USAGE_FAULT: u16 = 6;

/// What the simulated core does at boot, at the firmware's fault and while it runs.
enum Board {
    Generic,
    Stm32F4(Box<Stm32Board>),
}

/// The generic board's vector table, at the start of flash: initial stack pointer, then
/// the handlers for reset, NMI, HardFault, MemManage, BusFault and UsageFault. There is no
/// code behind them; they give the core plausible addresses to be at.
const GENERIC_VECTORS: [u32; 7] = [
    0x2002_0000,
    0x0000_0201,
    0x0000_0241,
    0x0000_0251,
    0x0000_0261,
    0x0000_0271,
    0x0000_0281,
];
/// Where the generic board's division by zero happens.
const GENERIC_FAULT_PC: u32 = 0x0000_1A2C;

impl Board {
    fn fault_message(&self) -> &'static str {
        match self {
            Board::Generic => "UsageFault DIVBYZERO in pid_update (pid.c:88)",
            Board::Stm32F4(_) => "UsageFault DIVBYZERO in ratio (util.c:8)",
        }
    }

    /// Resets the chip, as the watchdog or power-on would, and lets the firmware run to
    /// its main loop.
    fn boot(&self, target: &mut SimTarget) {
        match self {
            Board::Generic => {
                for (i, word) in GENERIC_VECTORS.iter().enumerate() {
                    target.poke(4 * i as u32, *word);
                }
                target.bus_write(AIRCR, AIRCR_SYSRESETREQ);
            }
            Board::Stm32F4(b) => {
                target.bus_write(AIRCR, AIRCR_SYSRESETREQ);
                b.restore(target);
            }
        }
        // A system reset clears the fault status registers.
        target.poke(CFSR, 0);
        target.poke(HFSR, 0);
    }

    fn fault(&self, target: &mut SimTarget) {
        match self {
            Board::Generic => {
                target.raise_fault(HARD_FAULT, GENERIC_FAULT_PC, CFSR_DIVBYZERO, HFSR_FORCED);
            }
            Board::Stm32F4(b) => {
                b.restore(target);
                target.raise_fault(USAGE_FAULT, b.pc, CFSR_DIVBYZERO, 0);
            }
        }
    }

    /// Lets `ms` milliseconds of firmware time pass.
    fn tick(&self, target: &mut SimTarget, ms: u32) {
        if let Board::Stm32F4(b) = self
            && let Some(at) = b.ticks
        {
            let now = target.peek(at);
            target.poke(at, now.wrapping_add(ms));
        }
    }
}

/// The STM32F407 board's firmware: what goes in flash, and the state to put the core in.
struct Stm32Board {
    /// Loadable segments, as (address, bytes).
    segments: Vec<(u32, Vec<u8>)>,
    /// Core registers by DCRSR selector at the division by zero, except the PC.
    registers: Vec<(usize, u32)>,
    /// RAM contents at the division by zero, as (address, bytes).
    memory: Vec<(u32, Vec<u8>)>,
    /// The instruction that divides by zero.
    pc: u32,
    /// A vector table in RAM, where VTOR points, as (address, [(exception, handler)]).
    /// The simulator reads a fault's handler from it; it cannot read flash that way.
    vectors: (u32, Vec<(u16, u32)>),
    /// The address of `g_ticks`.
    ticks: Option<u32>,
}

impl Stm32Board {
    fn new() -> Result<Self, String> {
        let symbols = Symbols::parse(FIRMWARE_FILES[0].1.to_vec()).map_err(|e| e.to_string())?;
        let segments = symbols
            .summary()
            .segments
            .into_iter()
            .map(|s| (s.address as u32, s.data))
            .collect();
        let address_of = |name: &str| {
            let (matches, _) = symbols.lookup(name, 4);
            matches
                .into_iter()
                .find(|m| m.name == name)
                .map(|m| m.address as u32)
        };
        let handler = |name: &str| address_of(name).map_or(0, |a| a | 1);
        let vectors = (
            0x2001_0000,
            vec![
                (HARD_FAULT, handler("HardFault_Handler")),
                (USAGE_FAULT, handler("UsageFault_Handler")),
            ],
        );
        let ticks = address_of("g_ticks");

        let snapshot: serde_json::Value =
            serde_json::from_str(SNAPSHOT).map_err(|e| e.to_string())?;
        let hex = |v: &serde_json::Value| {
            v.as_str()
                .and_then(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok())
                .unwrap_or(0)
        };
        let regs = &snapshot["registers"];
        let mut registers: Vec<(usize, u32)> =
            (0..13).map(|i| (i, hex(&regs[format!("r{i}")]))).collect();
        registers.extend([
            (13, hex(&regs["sp"])),
            (14, hex(&regs["lr"])),
            (16, hex(&regs["xpsr"])),
            (17, hex(&regs["sp"])),
        ]);
        let memory = snapshot["memory"]
            .as_array()
            .map(|regions| {
                regions
                    .iter()
                    .map(|r| {
                        let text = r["hex"].as_str().unwrap_or("");
                        let bytes = (0..text.len() / 2)
                            .filter_map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok())
                            .collect();
                        (hex(&r["address"]), bytes)
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Stm32Board {
            segments,
            registers,
            memory,
            pc: hex(&regs["pc"]),
            vectors,
            ticks,
        })
    }

    /// Puts RAM and the core registers where the firmware is about to divide by zero.
    fn restore(&self, target: &mut SimTarget) {
        for (address, bytes) in &self.memory {
            target.poke_bytes(*address, bytes);
        }
        for &(selector, value) in &self.registers {
            target.set_core_register(selector, value);
        }
        target.set_core_register(15, self.pc);
        let (table, handlers) = &self.vectors;
        for &(exception, handler) in handlers {
            target.poke(table + 4 * u32::from(exception), handler);
        }
        target.poke(VTOR, *table);
    }
}

/// Runs the demo firmware against the simulated target until `stop` is set.
///
/// Firmware time advances only while the core runs, so a halted core logs nothing, as on
/// a real board. When the firmware hard-faults, the core takes the fault, which halts it
/// if a debugger has set vector catch; when the firmware's watchdog fires, the chip
/// resets and boots again.
fn run_firmware(
    sim: &SharedSim,
    board: Board,
    scenario: Scenario,
    stop: &AtomicBool,
    fault: &AtomicBool,
) {
    let mut firmware = DemoFirmware::new(scenario, 7).with_fault_message(board.fault_message());
    board.boot(&mut sim.lock());
    let mut clock = 1;
    let mut last = Instant::now();
    let mut in_fault = false;
    let mut ticked = 0;
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(2));
        let now = Instant::now();
        let elapsed = now - last;
        last = now;
        let mut target = sim.lock();
        if target.is_halted() {
            continue;
        }
        if fault.swap(false, Ordering::Relaxed) {
            firmware.fault_now();
        }
        clock += elapsed.as_micros() as u64;
        firmware.run_until(&mut *target, clock);
        let ms = (clock / 1000) as u32;
        if !in_fault {
            board.tick(&mut target, ms.wrapping_sub(ticked));
        }
        ticked = ms;
        match (in_fault, firmware.in_fault()) {
            (false, true) => board.fault(&mut target),
            (true, false) => board.boot(&mut target),
            _ => {}
        }
        in_fault = firmware.in_fault();
    }
}
