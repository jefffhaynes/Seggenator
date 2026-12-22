//! An attached target: its debug port, its cores and its memory map.
//!
//! [`Target::attach`] connects to the debug port, powers up the debug domain, finds the
//! cores and identifies the chip. Chip knowledge (names, memory maps, irreversible
//! registers, flash) lives in [`crate::chips`]; a chip that no family recognises is still
//! usable as a generic Cortex-M with the architectural memory map.

use std::time::Duration;

use std::sync::Arc;

use crate::adi::{ApAddress, DebugPort, DpIdr, MemAp};
use crate::chips::{self, ChipDefinition};
use crate::cortex_m::{Arch, CoreRegister, CortexM, CpuId, VectorCatch, dwt, fpb};
use crate::flash::cmsis::CmsisFlashRegion;
use crate::memory::MemoryAccess;
use crate::{Error, Probe, Result};

/// What a memory region holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MemoryKind {
    /// Read-write memory.
    Ram,
    /// Non-volatile memory programmed through a flash controller.
    Flash,
    /// Read-only memory, such as a boot ROM.
    Rom,
    /// Memory-mapped peripherals.
    Peripheral,
}

/// One region of a target's address space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryRegion {
    /// Name, such as `SRAM` or `FLASH`.
    pub name: String,
    /// What the region holds.
    pub kind: MemoryKind,
    /// First address.
    pub start: u64,
    /// Size in bytes.
    pub size: u64,
    /// For flash, the size of the smallest erasable unit, when it is uniform.
    pub erase_size: Option<u32>,
}

impl MemoryRegion {
    /// A region with no erase size.
    pub fn new(name: &str, kind: MemoryKind, start: u64, size: u64) -> Self {
        Self {
            name: name.to_owned(),
            kind,
            start,
            size,
            erase_size: None,
        }
    }

    /// One past the last address.
    pub fn end(&self) -> u64 {
        self.start.saturating_add(self.size)
    }

    /// Whether `address` lies in the region.
    pub fn contains(&self, address: u64) -> bool {
        address >= self.start && address < self.end()
    }
}

/// An address range whose writes cannot be undone, such as option bytes or a debug lock.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GuardedRange {
    /// First address.
    pub start: u64,
    /// Size in bytes.
    pub size: u64,
    /// What lives there, such as `STM32F4 option bytes`.
    pub what: String,
    /// What a write can make impossible, in plain words.
    pub consequence: String,
}

impl GuardedRange {
    /// Whether `[address, address + len)` overlaps the range.
    pub fn overlaps(&self, address: u64, len: u64) -> bool {
        len > 0
            && address < self.start.saturating_add(self.size)
            && self.start < address.saturating_add(len)
    }
}

/// How a core is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CoreAccess {
    /// The MEM-AP that reaches the core's System Control Space.
    pub ap: ApAddress,
    /// For multi-drop SWD, the `TARGETSEL` value that selects the core's debug port.
    pub targetsel: Option<u32>,
}

/// What attach found out about one core.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoreDescription {
    /// Name within the chip, such as `core0`.
    pub name: String,
    /// How the core is reached.
    pub access: CoreAccess,
    /// `CPUID`.
    pub cpuid: CpuId,
    /// Architecture.
    pub arch: Arch,
    /// Core type, such as `Cortex-M4`, or `Cortex-M` when the part number is unknown.
    pub core_type: &'static str,
    /// Whether the core has a floating-point unit.
    pub has_fpu: bool,
    /// FPB revision: 1 or 2.
    pub fpb_revision: u8,
    /// Number of hardware breakpoint comparators.
    pub breakpoints: u8,
    /// Number of data watchpoint comparators.
    pub watchpoints: u8,
}

/// Everything known about an attached chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetDescription {
    /// Chip name, such as `nRF52840`, or a generic name such as `Cortex-M4 (unknown chip)`.
    pub name: String,
    /// Chip family key, such as `nrf52`, when the chip was recognised.
    pub family: Option<String>,
    /// Silicon vendor, when the chip was recognised.
    pub vendor: Option<String>,
    /// `DPIDR` of the (first) debug port.
    pub dpidr: DpIdr,
    /// The cores, in index order.
    pub cores: Vec<CoreDescription>,
    /// The memory map, sorted by start address.
    pub memory: Vec<MemoryRegion>,
    /// Ranges whose writes are irreversible.
    pub guarded: Vec<GuardedRange>,
    /// CMSIS flash algorithms that program the flash, for chips described by a
    /// CMSIS-Pack rather than a built-in family.
    pub flash_algorithms: Vec<CmsisFlashRegion>,
    /// Where the description came from when not from a built-in family, such as
    /// `CMSIS-Pack Keil.STM32F4xx_DFP 3.0.0`.
    pub source: Option<String>,
}

/// Options for [`Target::attach`].
#[derive(Clone, Debug, Default)]
pub struct AttachOptions {
    /// SWD clock in Hz; `None` leaves the probe's default.
    pub clock_hz: Option<u32>,
    /// Chip name to use instead of detection, such as `nRF52840`.
    pub chip: Option<String>,
    /// A description of the chip from outside the built-in families, such as one read
    /// from a CMSIS-Pack. It takes the place of identification: the chip is only checked
    /// to have the core the description names.
    pub definition: Option<Arc<ChipDefinition>>,
    /// Hold the reset line while connecting, for targets whose firmware disables the debug
    /// pins or sleeps too deeply to attach.
    pub connect_under_reset: bool,
}

/// A connected target.
#[derive(Debug)]
pub struct Target<P> {
    dp: DebugPort<P>,
    description: TargetDescription,
    /// `TARGETSEL` of the debug port currently selected on a multi-drop bus.
    selected: Option<u32>,
}

/// How long to wait for the debug power domain.
const POWER_UP_TIMEOUT: Duration = Duration::from_millis(500);

/// How long to leave a chip after releasing its reset line before talking to it again.
const RESET_SETTLE: Duration = Duration::from_millis(10);

impl<P: Probe> Target<P> {
    /// Connects through `probe`, finds the cores and identifies the chip.
    ///
    /// If any step fails, the board is let go as it was found before the error is
    /// returned: a reset held for the connection is released, cores already found are
    /// detached (so none is left halted), the debug power requests are withdrawn and the
    /// probe disconnects.
    pub fn attach(mut probe: P, options: &AttachOptions) -> Result<Self> {
        if let Some(hz) = options.clock_hz {
            probe.set_clock(hz)?;
        }
        let names_stm32n6 = options
            .chip
            .as_deref()
            .and_then(|chip| chip.get(..7))
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("STM32N6"));
        if options.connect_under_reset && names_stm32n6 {
            return Err(Error::Target(
                "connecting under reset would close the STM32N6's debug access until the \
                 board is power-cycled; attach without a reset instead"
                    .into(),
            ));
        }
        if options.connect_under_reset {
            probe.set_reset(true)?;
        }
        let mut target = Self {
            dp: DebugPort::new(probe),
            description: TargetDescription {
                name: String::new(),
                family: None,
                vendor: None,
                dpidr: DpIdr(0),
                cores: Vec::new(),
                memory: Vec::new(),
                guarded: Vec::new(),
                flash_algorithms: Vec::new(),
                source: None,
            },
            selected: None,
        };
        match target.connect(options) {
            Ok(()) => Ok(target),
            Err(e) => {
                target.abandon(options.connect_under_reset);
                Err(e)
            }
        }
    }

    /// The steps of [`attach`](Self::attach) after the probe is set up.
    fn connect(&mut self, options: &AttachOptions) -> Result<()> {
        let (idr, selected) = chips::connect(&mut self.dp)?;
        self.description.dpidr = idr;
        self.selected = selected;
        self.dp.power_up(POWER_UP_TIMEOUT)?;
        let definition = options.definition.as_deref();
        if let Err(e) = self.find_cores(options.chip.as_deref(), definition) {
            return Err(chips::explain_core_fault(self, e));
        }
        if options.connect_under_reset {
            self.release_reset_halted()?;
        }
        let identity = match definition {
            Some(definition) => chips::identify_defined(self, definition)?,
            None => chips::identify(self, options.chip.as_deref())?,
        };
        self.description.name = identity.name;
        self.description.family = identity.family;
        self.description.vendor = identity.vendor;
        self.description.memory = identity.memory;
        self.description.guarded = identity.guarded;
        self.description.flash_algorithms = identity.flash_algorithms;
        self.description.source = identity.source;
        self.description.memory.sort_by_key(|region| region.start);
        Ok(())
    }

    /// Connects again to a target that stopped answering: resets the wire protocol, which
    /// one garbled transfer is enough to need, and requests debug power, which a target
    /// that lost its own power has forgotten. Fails if another chip answers.
    ///
    /// A target that lost power has also lost the state of its cores' debug registers,
    /// which this leaves to the caller to set again.
    pub fn reconnect(&mut self) -> Result<()> {
        const OTHER_CHIP: &str = "the chip that answers now is not the one the session was \
                                  opened on; close the session and open a new one";
        let (idr, selected) = chips::connect(&mut self.dp)?;
        self.selected = selected;
        if idr != self.description.dpidr {
            return Err(Error::Target(OTHER_CHIP.into()));
        }
        self.dp.power_up(POWER_UP_TIMEOUT)?;
        for index in 0..self.description.cores.len() {
            let CoreDescription { access, cpuid, .. } = self.description.cores[index];
            if access.targetsel.is_some() && access.targetsel != self.selected {
                self.select(access.targetsel)?;
                self.dp.power_up(POWER_UP_TIMEOUT)?;
            }
            if self.core(index)?.cpuid()? != cpuid {
                return Err(Error::Target(OTHER_CHIP.into()));
            }
        }
        Ok(())
    }

    /// Lets go of a target whose attach failed part way, ignoring further errors: the
    /// target may be what failed.
    fn abandon(&mut self, reset_held: bool) {
        if reset_held {
            let _ = self.dp.probe().set_reset(false);
            std::thread::sleep(RESET_SETTLE);
            let _ = self.dp.clear_sticky_errors();
        }
        if self.description.cores.is_empty() {
            let _ = self.dp.power_down();
        } else {
            let _ = self.detach(false);
        }
        let _ = self.dp.probe().disconnect();
    }

    /// Wraps a debug port that is already connected and powered, with a known description.
    /// Used by tests and by callers that bring their own description.
    pub fn from_parts(dp: DebugPort<P>, description: TargetDescription) -> Self {
        Self {
            dp,
            description,
            selected: None,
        }
    }

    /// What attach found.
    pub fn description(&self) -> &TargetDescription {
        &self.description
    }

    /// The debug port.
    pub fn debug_port(&mut self) -> &mut DebugPort<P> {
        &mut self.dp
    }

    /// The probe.
    pub fn probe(&mut self) -> &mut P {
        self.dp.probe()
    }

    /// Returns the probe.
    pub fn into_probe(self) -> P {
        self.dp.into_probe()
    }

    /// System memory, as seen through the first core's access port.
    pub fn memory(&mut self) -> Result<MemAp<'_, P>> {
        let access = self
            .description
            .cores
            .first()
            .map(|c| c.access)
            .unwrap_or(CoreAccess {
                ap: ApAddress::V1(0),
                targetsel: self.selected,
            });
        self.select(access.targetsel)?;
        Ok(MemAp::new(&mut self.dp, access.ap))
    }

    /// Run control of core `index`.
    pub fn core(&mut self, index: usize) -> Result<CortexM<MemAp<'_, P>>> {
        let access = self
            .description
            .cores
            .get(index)
            .ok_or(Error::InvalidArgument("no core with that index"))?
            .access;
        self.select(access.targetsel)?;
        Ok(CortexM::new(MemAp::new(&mut self.dp, access.ap)))
    }

    /// On a multi-drop bus, the `TARGETSEL` of the debug port currently selected.
    pub fn multidrop_target(&self) -> Option<u32> {
        self.selected
    }

    /// Whether a debug port answers to `targetsel` on the multi-drop bus. One that answers
    /// has its debug domain powered up. Afterwards the previously selected port is
    /// selected again.
    pub fn probe_multidrop(&mut self, targetsel: u32) -> Result<bool> {
        let found = match self.dp.select_multidrop(targetsel) {
            Ok(_) => {
                self.dp.power_up(POWER_UP_TIMEOUT)?;
                true
            }
            Err(Error::Ack { .. }) => false,
            Err(e) => return Err(e),
        };
        match self.selected {
            Some(previous) => {
                self.dp.select_multidrop(previous)?;
            }
            None if found => self.selected = Some(targetsel),
            None => {}
        }
        Ok(found)
    }

    /// Memory through a given access path, selecting its debug port first.
    pub fn memory_via(&mut self, access: CoreAccess) -> Result<MemAp<'_, P>> {
        self.select(access.targetsel)?;
        Ok(MemAp::new(&mut self.dp, access.ap))
    }

    /// Selects the debug port with `targetsel` on a multi-drop bus. `None` means the bus has
    /// a single debug port.
    fn select(&mut self, targetsel: Option<u32>) -> Result<()> {
        match targetsel {
            Some(sel) if self.selected != Some(sel) => {
                self.dp.select_multidrop(sel)?;
                self.dp.clear_sticky_errors()?;
                self.selected = Some(sel);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Finds the cores and describes each, into the description.
    fn find_cores(
        &mut self,
        chip: Option<&str>,
        definition: Option<&ChipDefinition>,
    ) -> Result<()> {
        let layout = match definition.and_then(|d| d.access_port) {
            Some(apsel) if self.selected.is_none() && self.description.dpidr.version() < 3 => {
                vec![CoreAccess {
                    ap: ApAddress::V1(apsel),
                    targetsel: None,
                }]
            }
            _ => chips::core_layout(self, chip)?,
        };
        for (index, access) in layout.into_iter().enumerate() {
            let core = self.describe_core(index, access)?;
            self.description.cores.push(core);
        }
        Ok(())
    }

    fn describe_core(&mut self, index: usize, access: CoreAccess) -> Result<CoreDescription> {
        let mut mem = self.memory_via(access)?;
        let mut core = CortexM::new(&mut mem);
        let cpuid = core.cpuid()?;
        let has_fpu = core.has_fpu()?;
        let mem = core.memory();
        let fpb = fpb::info(mem)?;
        let watchpoints = dwt::comparator_count(mem)?;
        let (core_type, arch) = match cpuid.core() {
            Some(known) => known,
            None => (
                "Cortex-M",
                cpuid.arch_given_dwt_devarch(self.dwt_devarch(access)?),
            ),
        };
        Ok(CoreDescription {
            name: format!("core{index}"),
            access,
            cpuid,
            arch,
            core_type,
            has_fpu,
            fpb_revision: fpb.revision,
            breakpoints: fpb.code_comparators,
            watchpoints,
        })
    }

    /// Reads `DWT_DEVARCH` of the core behind `access`, or 0 where the read faults (the
    /// register is reserved before ARMv8-M).
    fn dwt_devarch(&mut self, access: CoreAccess) -> Result<u32> {
        let read = self
            .memory_via(access)
            .and_then(|mut m| m.read_u32(u64::from(dwt::DWT_DEVARCH)));
        match read {
            Ok(value) => Ok(value),
            Err(Error::Ack { .. }) => {
                self.dp.clear_sticky_errors()?;
                Ok(0)
            }
            Err(e) => Err(e),
        }
    }

    /// Reads a word through the first core's access port.
    pub fn read_u32(&mut self, address: u64) -> Result<u32> {
        self.memory()?.read_u32(address)
    }

    /// Releases a reset held during attach with every core halted on its first
    /// instruction, so that no firmware runs before the debugger is in control. Firmware
    /// that turns off the debug pins or sleeps right after reset is the reason to connect
    /// under reset, and letting it run even briefly would cut the connection again.
    ///
    /// The cores are armed while reset is still held. A core whose debug registers do not
    /// answer during reset gets a plain halt request as soon as reset is released instead.
    fn release_reset_halted(&mut self) -> Result<()> {
        let mut saved = Vec::with_capacity(self.description.cores.len());
        for index in 0..self.description.cores.len() {
            let armed = self.core(index).and_then(|mut core| core.arm_reset_catch());
            if armed.is_err() {
                self.dp.clear_sticky_errors()?;
            }
            saved.push(armed.ok());
        }
        self.dp.probe().set_reset(false)?;
        // Accesses made while the chip comes out of reset can fault on some parts.
        std::thread::sleep(RESET_SETTLE);
        self.dp.clear_sticky_errors()?;
        for (index, demcr) in saved.into_iter().enumerate() {
            let mut core = self.core(index)?;
            match demcr {
                Some(demcr) => {
                    if core.wait_for_halt().is_err() {
                        core.halt()?;
                    }
                    core.disarm_reset_catch(demcr)?;
                }
                None => core.halt()?,
            }
        }
        Ok(())
    }

    /// Hands the target back to its firmware before the probe lets go: clears every
    /// breakpoint and watchpoint comparator, turns off the FPB and vector catch, lets
    /// halted cores run (unless `leave_halted`), turns halting debug off on the cores that
    /// run, and withdraws the debug power requests. Without this a later fault or `BKPT`
    /// in the firmware halts a core with no debugger attached, and the board looks frozen
    /// until it is power-cycled.
    ///
    /// With `leave_halted`, a halted core stays halted with halting debug enabled, and the
    /// debug ports stay powered so that the halt holds for the next debugger.
    ///
    /// Every core is attempted even if one fails; the first error is returned.
    pub fn detach(&mut self, leave_halted: bool) -> Result<()> {
        let mut first_error = None;
        let mut any_left_halted = false;
        for index in 0..self.description.cores.len() {
            match self.detach_core(index, leave_halted) {
                Ok(left_halted) => any_left_halted |= left_halted,
                Err(e) => {
                    first_error.get_or_insert(e);
                }
            }
        }
        // Some chips close debug access when the debug domain powers down.
        if !any_left_halted && !chips::keeps_debug_powered(&self.description) {
            let mut ports: Vec<Option<u32>> = self
                .description
                .cores
                .iter()
                .map(|c| c.access.targetsel)
                .collect();
            ports.dedup();
            if ports.is_empty() {
                ports.push(None);
            }
            for port in ports {
                if let Err(e) = self.select(port).and_then(|()| self.dp.power_down()) {
                    first_error.get_or_insert(e);
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Detaches one core; see [`detach`](Self::detach). Returns whether it was left halted.
    /// One halted at a `BKPT` in the firmware is let run past it: without a debugger the
    /// instruction would raise a HardFault.
    fn detach_core(&mut self, index: usize, leave_halted: bool) -> Result<bool> {
        let watchpoints = self.description.cores[index].watchpoints;
        let mut core = self.core(index)?;
        let info = fpb::info(core.memory())?;
        for slot in 0..info.code_comparators {
            fpb::clear_comparator(core.memory(), &info, slot)?;
        }
        fpb::set_enabled(core.memory(), false)?;
        for slot in 0..watchpoints {
            dwt::clear_watchpoint(core.memory(), slot)?;
        }
        core.set_vector_catch(VectorCatch::default())?;
        if core.status()?.halted {
            if leave_halted {
                return Ok(true);
            }
            let skipped = core
                .read_core_reg(CoreRegister::Pc)
                .and_then(|pc| core.skip_bkpt(pc));
            if skipped.is_err() {
                // The code at PC can't be read, which is no reason to keep the core halted.
                self.dp.clear_sticky_errors()?;
            }
        }
        self.core(index)?.disable_debug()?;
        Ok(false)
    }
}
