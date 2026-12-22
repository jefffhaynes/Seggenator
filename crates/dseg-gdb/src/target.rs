//! What GDB is told about the target: its registers (the target description) and its
//! memory map, both built from chip.info.

use dseg_api::methods::chip::{ChipDetail, CoreInfo};

/// One register as GDB numbers it.
#[derive(Clone, Debug)]
pub(crate) struct Reg {
    /// GDB's name for it.
    pub name: String,
    /// Width in bits: 32, or 64 for the double-precision `d` registers of a Cortex-M and
    /// for every register of an RV64 hart.
    pub bits: u32,
    /// The debug API's registers that hold it, least significant first: one, or the two
    /// single-precision halves of a `d` register.
    pub api: Vec<String>,
    /// Whether the `g` packet carries it. The floating-point registers are left to `p`
    /// packets, so that every stop does not read 33 more registers.
    pub in_g: bool,
}

impl Reg {
    pub fn bytes(&self) -> usize {
        (self.bits / 8) as usize
    }

    /// Bytes of each of the debug API's registers in [`api`](Self::api).
    pub fn api_bytes(&self) -> usize {
        self.bytes() / self.api.len().max(1)
    }
}

/// GDB's names for the RISC-V integer registers `x0` to `x31`: their ABI names, which
/// the debug API takes too.
const RISCV_GPRS: [&str; 32] = [
    "zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2", "a3", "a4",
    "a5", "a6", "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4",
    "t5", "t6",
];

/// The register width of a RISC-V hart, from its architecture as chip.info names it
/// (`rv32` or `rv64`); `None` for any other core.
fn riscv_xlen(arch: &str) -> Option<u32> {
    match arch {
        "rv32" => Some(32),
        "rv64" => Some(64),
        _ => None,
    }
}

/// The target as GDB sees it.
#[derive(Clone, Debug)]
pub(crate) struct Target {
    /// Chip name, such as "STM32F407VG".
    pub chip: String,
    /// The core served, as chip.info describes it.
    pub core: CoreInfo,
    /// Registers in GDB's numbering.
    pub regs: Vec<Reg>,
    /// The target description, `target.xml`.
    pub description: String,
    /// The memory map, or `None` when nothing about the memory is known. GDB refuses
    /// addresses outside a map it is given, so an empty one would shut it out of memory.
    pub memory_map: Option<String>,
}

impl Target {
    /// The target behind `chip`, serving the core with index `core`.
    pub fn new(chip: &ChipDetail, core: u8) -> Option<Target> {
        let info = chip.cores.iter().find(|c| c.index == core)?.clone();
        let (regs, description, memory_map) = match riscv_xlen(&info.arch) {
            Some(xlen) => {
                let regs = riscv_registers(xlen);
                let description = riscv_description(&regs, xlen);
                (regs, description, memory_map(chip, &[]))
            }
            None => {
                let regs = registers(&info);
                let description = description(&regs);
                (regs, description, memory_map(chip, &ARCHITECTURE_WINDOWS))
            }
        };
        Some(Target {
            chip: chip.name.clone(),
            description,
            memory_map,
            core: info,
            regs,
        })
    }

    /// Whether the core is a Cortex-M, whose programs start from a vector table.
    pub fn is_arm(&self) -> bool {
        riscv_xlen(&self.core.arch).is_none()
    }

    /// The registers the `g` packet carries, in order.
    pub fn g_regs(&self) -> impl Iterator<Item = &Reg> {
        self.regs.iter().filter(|r| r.in_g)
    }

    /// One line about the core, such as "STM32F407VG core 0 (armv7e-m with FPU)".
    pub fn describe(&self) -> String {
        format!(
            "{} core {} ({}{})",
            self.chip,
            self.core.index,
            self.core.arch,
            if self.core.fpu { " with FPU" } else { "" }
        )
    }
}

/// Whether an architecture, as chip.info names it, has the Main Extension and with it
/// BASEPRI and FAULTMASK.
fn has_main_extension(arch: &str) -> bool {
    matches!(arch, "armv7-m" | "armv7e-m" | "armv8-m.main")
}

fn registers(core: &CoreInfo) -> Vec<Reg> {
    let plain = |name: &str, in_g: bool| Reg {
        name: name.to_owned(),
        bits: 32,
        api: vec![name.to_owned()],
        in_g,
    };
    let mut regs: Vec<Reg> = (0..13).map(|n| plain(&format!("r{n}"), true)).collect();
    for name in ["sp", "lr", "pc", "xpsr", "msp", "psp", "primask"] {
        regs.push(plain(name, true));
    }
    if has_main_extension(&core.arch) {
        regs.push(plain("basepri", true));
        regs.push(plain("faultmask", true));
    }
    regs.push(plain("control", true));
    if core.fpu {
        for n in 0..16 {
            regs.push(Reg {
                name: format!("d{n}"),
                bits: 64,
                api: vec![format!("s{}", 2 * n), format!("s{}", 2 * n + 1)],
                in_g: false,
            });
        }
        regs.push(plain("fpscr", false));
    }
    regs
}

/// The registers of a RISC-V hart: `x0` to `x31` and `pc`, in the numbering GDB's RISC-V
/// support expects. Floating-point registers and CSRs are left out; the debug API reads
/// them by name.
fn riscv_registers(xlen: u32) -> Vec<Reg> {
    RISCV_GPRS
        .iter()
        .chain(&["pc"])
        .map(|name| Reg {
            name: (*name).to_owned(),
            bits: xlen,
            api: vec![(*name).to_owned()],
            in_g: true,
        })
        .collect()
}

/// The target description of a RISC-V hart, numbered in the order of `regs`.
fn riscv_description(regs: &[Reg], xlen: u32) -> String {
    let mut xml = format!(
        "<?xml version=\"1.0\"?>\n<!DOCTYPE target SYSTEM \"gdb-target.dtd\">\n<target version=\"1.0\">\n  <architecture>riscv:rv{xlen}</architecture>\n  <feature name=\"org.gnu.gdb.riscv.cpu\">\n"
    );
    for (num, r) in regs.iter().enumerate() {
        let ty = match r.name.as_str() {
            "sp" | "gp" | "tp" | "s0" => "data_ptr",
            "ra" | "pc" => "code_ptr",
            _ => "int",
        };
        xml.push_str(&format!(
            "    <reg name=\"{}\" bitsize=\"{}\" regnum=\"{num}\" type=\"{ty}\" group=\"general\"/>\n",
            r.name, r.bits
        ));
    }
    xml.push_str("  </feature>\n</target>\n");
    xml
}

/// The target description. Registers are numbered in the order they appear, which is the
/// order of the `g` packet.
fn description(regs: &[Reg]) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\"?>\n<!DOCTYPE target SYSTEM \"gdb-target.dtd\">\n<target version=\"1.0\">\n  <architecture>arm</architecture>\n",
    );
    let feature = |name: &str| format!("  <feature name=\"{name}\">\n");
    let reg = |r: &Reg, num: usize, ty: &str, group: &str| {
        format!(
            "    <reg name=\"{}\" bitsize=\"{}\" regnum=\"{num}\" type=\"{ty}\" group=\"{group}\"/>\n",
            r.name, r.bits
        )
    };
    xml.push_str(&feature("org.gnu.gdb.arm.m-profile"));
    let mut section = "m-profile";
    for (num, r) in regs.iter().enumerate() {
        let next = match r.name.as_str() {
            "msp" => "m-system",
            n if n.starts_with('d') && r.bits == 64 && section != "vfp" => "vfp",
            _ => section,
        };
        if next != section {
            xml.push_str("  </feature>\n");
            xml.push_str(&feature(&format!("org.gnu.gdb.arm.{next}")));
            section = next;
        }
        // The system registers are in the general group too, so that `info registers`
        // shows the stack pointers and interrupt masks beside the core registers.
        let (ty, group) = match r.name.as_str() {
            "sp" | "msp" | "psp" => ("data_ptr", "general"),
            "pc" => ("code_ptr", "general"),
            "primask" | "basepri" | "faultmask" | "control" => ("uint32", "general"),
            "fpscr" => ("int", "float"),
            _ if r.bits == 64 => ("ieee_double", "float"),
            _ => ("int", "general"),
        };
        xml.push_str(&reg(r, num, ty, group));
    }
    xml.push_str("  </feature>\n</target>\n");
    xml
}

/// Size of the blocks GDB is told flash erases in. The server programs flash with
/// flash.program, which erases only the sectors an image touches and keeps their other
/// bytes, so GDB's erase requests are not passed on and the size only has to be valid.
const FLASH_BLOCK: u64 = 0x400;

/// The address-space windows every Cortex-M has for peripherals (0x4000_0000 to
/// 0x5FFF_FFFF) and for the system (0xE000_0000 up: the SCB, NVIC and debug registers),
/// whether or not a chip's description lists them. CMSIS-Pack descriptions often list only
/// flash and RAM.
const ARCHITECTURE_WINDOWS: [(u64, u64); 2] = [(0x4000_0000, 0x6000_0000), (0xE000_0000, 1 << 32)];

/// The memory map: the chip's regions as `chip.info` lists them, plus the architecture's
/// peripheral and system windows (`windows`) where the chip lists nothing, and nothing
/// else; `None` when that leaves nothing. Flash and ROM are listed as such, so that GDB
/// loads flash with vFlash packets and uses hardware breakpoints there; RAM and
/// peripherals are RAM to GDB.
///
/// GDB refuses to touch addresses outside the map, so its stack unwinder's stray reads of
/// garbage addresses never reach the target. That matters on chips whose model leaves out
/// memory that is unsafe to read, such as the STM32N6's SRAM banks that need power first,
/// where one read can stall the bus until a power cycle. `set mem
/// inaccessible-by-default off` in GDB reaches the rest.
fn memory_map(chip: &ChipDetail, windows: &[(u64, u64)]) -> Option<String> {
    const TOP: u64 = 1 << 32;
    let mut regions: Vec<(&str, u64, u64)> = chip
        .memory
        .iter()
        .map(|m| {
            let start = m.start.0.min(TOP);
            (
                m.kind.as_str(),
                start,
                start.saturating_add(m.size).min(TOP),
            )
        })
        .filter(|(_, start, end)| end > start)
        .collect();
    let mut gaps = Vec::new();
    for &(start, end) in windows {
        gaps.extend(
            uncovered(start, end, &regions)
                .into_iter()
                .map(|(s, e)| ("peripheral", s, e)),
        );
    }
    regions.extend(gaps);
    if regions.is_empty() {
        return None;
    }
    regions.sort_by_key(|&(_, start, _)| start);
    let mut xml = String::from(
        "<?xml version=\"1.0\"?>\n<!DOCTYPE memory-map PUBLIC \"+//IDN gnu.org//DTD GDB Memory Map V1.0//EN\" \"http://sourceware.org/gdb/gdb-memory-map.dtd\">\n<memory-map>\n",
    );
    let mut cursor = 0u64;
    for (kind, start, end) in regions {
        // GDB rejects a map whose regions overlap: the earlier region keeps the overlap.
        let start = start.max(cursor);
        if end <= start {
            continue;
        }
        let length = end - start;
        match kind {
            "flash" => xml.push_str(&format!(
                "  <memory type=\"flash\" start=\"{start:#x}\" length=\"{length:#x}\">\n    <property name=\"blocksize\">{:#x}</property>\n  </memory>\n",
                FLASH_BLOCK.min(length)
            )),
            "rom" => xml.push_str(&format!(
                "  <memory type=\"rom\" start=\"{start:#x}\" length=\"{length:#x}\"/>\n"
            )),
            _ => xml.push_str(&format!(
                "  <memory type=\"ram\" start=\"{start:#x}\" length=\"{length:#x}\"/>\n"
            )),
        }
        cursor = end;
    }
    xml.push_str("</memory-map>\n");
    Some(xml)
}

/// The parts of `[start, end)` that none of `regions` covers.
fn uncovered(start: u64, end: u64, regions: &[(&str, u64, u64)]) -> Vec<(u64, u64)> {
    let mut covered: Vec<(u64, u64)> = regions
        .iter()
        .filter(|&&(_, s, e)| s < end && e > start)
        .map(|&(_, s, e)| (s.max(start), e.min(end)))
        .collect();
    covered.sort_unstable();
    let mut gaps = Vec::new();
    let mut cursor = start;
    for (s, e) in covered {
        if s > cursor {
            gaps.push((cursor, s));
        }
        cursor = cursor.max(e);
    }
    if cursor < end {
        gaps.push((cursor, end));
    }
    gaps
}

#[cfg(test)]
mod tests {
    use super::*;
    use dseg_api::methods::chip::{DebugFeatures, MemoryRegion};
    use dseg_api::values::Addr;

    fn chip(arch: &str, fpu: bool) -> ChipDetail {
        ChipDetail {
            name: "Test chip".into(),
            vendor: None,
            cores: vec![CoreInfo {
                index: 0,
                arch: arch.into(),
                fpu,
                trustzone: false,
            }],
            memory: vec![
                MemoryRegion {
                    name: "FLASH".into(),
                    kind: "flash".into(),
                    start: Addr(0x0800_0000),
                    size: 0x10_0000,
                },
                MemoryRegion {
                    name: "SRAM".into(),
                    kind: "ram".into(),
                    start: Addr(0x2000_0000),
                    size: 0x2_0000,
                },
                MemoryRegion {
                    name: "SYSTEM".into(),
                    kind: "rom".into(),
                    start: Addr(0x1FFF_0000),
                    size: 0x7800,
                },
                MemoryRegion {
                    name: "Cortex-M system".into(),
                    kind: "peripheral".into(),
                    start: Addr(0xE000_0000),
                    size: 0x2000_0000,
                },
            ],
            debug: DebugFeatures {
                breakpoints: 6,
                watchpoints: 4,
                background_reads: true,
                swo: false,
            },
            source: None,
        }
    }

    #[test]
    fn a_cortex_m4f_has_system_and_vfp_registers() {
        let t = Target::new(&chip("armv7e-m", true), 0).unwrap();
        let names: Vec<&str> = t.regs.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names[15], "pc");
        assert_eq!(names[16], "xpsr");
        assert!(names.contains(&"basepri") && names.contains(&"d15"));
        assert_eq!(t.g_regs().count(), 23);
        assert!(t.description.contains("org.gnu.gdb.arm.m-profile"));
        assert!(t.description.contains("org.gnu.gdb.arm.m-system"));
        assert!(t.description.contains("org.gnu.gdb.arm.vfp"));
        assert!(t.description.contains("<reg name=\"d0\" bitsize=\"64\""));
    }

    #[test]
    fn a_cortex_m0_has_no_basepri_or_fpu() {
        let t = Target::new(&chip("armv6-m", false), 0).unwrap();
        let names: Vec<&str> = t.regs.iter().map(|r| r.name.as_str()).collect();
        assert!(!names.contains(&"basepri") && !names.contains(&"faultmask"));
        assert!(!t.description.contains("vfp"));
        assert_eq!(t.regs.len(), 21);
    }

    #[test]
    fn the_memory_map_lists_only_the_chips_regions() {
        let t = Target::new(&chip("armv7e-m", true), 0).unwrap();
        let map = t.memory_map.as_deref().unwrap();
        assert!(map.contains("<memory type=\"flash\" start=\"0x8000000\" length=\"0x100000\">"));
        assert!(map.contains("<property name=\"blocksize\">0x400</property>"));
        assert!(map.contains("<memory type=\"rom\" start=\"0x1fff0000\" length=\"0x7800\"/>"));
        assert!(map.contains("<memory type=\"ram\" start=\"0x20000000\" length=\"0x20000\"/>"));
        // Peripherals and the system region are readable, as RAM.
        assert!(map.contains("<memory type=\"ram\" start=\"0xe0000000\" length=\"0x20000000\"/>"));
        assert!(map.contains("<memory type=\"ram\" start=\"0x40000000\" length=\"0x20000000\"/>"));
        // Nothing else: no region at 0, none after the SRAM.
        assert!(!map.contains("start=\"0x0\""));
        assert!(!map.contains("start=\"0x20020000\""));
        assert_eq!(map.matches("<memory ").count(), 5, "{map}");
    }

    #[test]
    fn the_architecture_windows_fill_in_around_listed_regions() {
        let mut c = chip("armv7e-m", true);
        c.memory.retain(|m| m.kind != "peripheral");
        c.memory.push(MemoryRegion {
            name: "Some peripheral RAM".into(),
            kind: "ram".into(),
            start: Addr(0x4800_0000),
            size: 0x1000,
        });
        let map = Target::new(&c, 0).unwrap().memory_map.unwrap();
        for region in [
            "<memory type=\"ram\" start=\"0x40000000\" length=\"0x8000000\"/>",
            "<memory type=\"ram\" start=\"0x48000000\" length=\"0x1000\"/>",
            "<memory type=\"ram\" start=\"0x48001000\" length=\"0x17fff000\"/>",
            "<memory type=\"ram\" start=\"0xe0000000\" length=\"0x20000000\"/>",
        ] {
            assert!(map.contains(region), "{region} not in {map}");
        }
    }

    #[test]
    fn overlapping_regions_are_trimmed() {
        let mut c = chip("armv7e-m", true);
        c.memory.push(MemoryRegion {
            name: "SRAM alias".into(),
            kind: "ram".into(),
            start: Addr(0x2001_0000),
            size: 0x2_0000,
        });
        let map = Target::new(&c, 0).unwrap().memory_map.unwrap();
        assert!(
            map.contains("<memory type=\"ram\" start=\"0x20020000\" length=\"0x10000\"/>"),
            "{map}"
        );
    }

    #[test]
    fn a_riscv_hart_has_its_integer_registers_and_pc() {
        let mut c = chip("rv32", false);
        c.memory.retain(|m| m.kind == "ram");
        let t = Target::new(&c, 0).unwrap();
        assert!(!t.is_arm());
        let names: Vec<&str> = t.regs.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names.len(), 33);
        assert_eq!(
            (names[0], names[2], names[10], names[32]),
            ("zero", "sp", "a0", "pc")
        );
        assert!(t.regs.iter().all(|r| r.bits == 32 && r.in_g));
        assert!(
            t.description
                .contains("<architecture>riscv:rv32</architecture>")
        );
        assert!(t.description.contains("org.gnu.gdb.riscv.cpu"));
        assert!(
            t.description
                .contains("<reg name=\"pc\" bitsize=\"32\" regnum=\"32\" type=\"code_ptr\"")
        );
        // Only the chip's own regions: the Cortex-M windows mean nothing on RISC-V.
        let map = t.memory_map.unwrap();
        assert_eq!(map.matches("<memory ").count(), 1, "{map}");

        let mut c = chip("rv64", false);
        c.memory.clear();
        let t = Target::new(&c, 0).unwrap();
        assert!(t.regs.iter().all(|r| r.bits == 64));
        assert!(t.description.contains("riscv:rv64"));
        // Nothing known about memory: no map, so that GDB does not refuse every address.
        assert!(t.memory_map.is_none());
    }

    #[test]
    fn an_unknown_core_has_no_target() {
        assert!(Target::new(&chip("armv7e-m", true), 1).is_none());
    }
}
