//! Reading flash algorithms from FLM files.
//!
//! An FLM file is an Arm ELF image with three parts that matter, found by section name:
//!
//! - `PrgCode`: the position-independent code, linked at address 0.
//! - `PrgData`: its read-write data, and possibly a second, zero-initialised `PrgData`
//!   section; the code reaches it through R9.
//! - `DevDscr`: a `FlashDevice` structure (from Keil's `FlashOS.h`) describing the flash:
//!   name, address, size, page size, erased value, time-outs and sector layout.
//!
//! The entry points are found by symbol name: `Init`, `UnInit`, `EraseChip`,
//! `EraseSector` and `ProgramPage`.

use object::{Object, ObjectSection, ObjectSymbol, SectionKind};

use dseg_core::flash::cmsis::{CmsisAlgorithm, Entries, SectorRun};

/// Offsets within the `FlashDevice` structure.
mod device {
    pub const NAME: usize = 2;
    pub const NAME_LEN: usize = 128;
    pub const SIZE: usize = 136;
    pub const PAGE_SIZE: usize = 140;
    pub const ERASED_VALUE: usize = 148;
    pub const PROGRAM_TIMEOUT: usize = 152;
    pub const ERASE_TIMEOUT: usize = 156;
    pub const SECTORS: usize = 160;
}

/// Marks the end of the sector table.
const SECTOR_END: u32 = 0xFFFF_FFFF;

/// Most sector runs read, as a guard against a missing end marker.
const MAX_SECTOR_RUNS: usize = 512;

/// Reads the flash algorithm in `data`, an FLM file.
pub fn parse(data: &[u8]) -> Result<CmsisAlgorithm, String> {
    let file = object::File::parse(data).map_err(|e| format!("not an ELF file: {e}"))?;
    if file.architecture() != object::Architecture::Arm {
        return Err(format!("built for {:?}, not for Arm", file.architecture()));
    }
    fn named<'f, 'd>(
        file: &'f object::File<'d>,
        name: &'static str,
    ) -> impl Iterator<Item = object::Section<'d, 'f>> + 'f {
        file.sections().filter(move |s| s.name() == Ok(name))
    }
    let code = named(&file, "PrgCode")
        .next()
        .ok_or("there is no PrgCode section")?;
    let base = code.address();
    let mut parts = vec![code];
    parts.extend(named(&file, "PrgData"));
    let data_offset = parts
        .get(1)
        .map(|s| s.address())
        .unwrap_or(base + parts[0].size());
    let end = parts
        .iter()
        .map(|s| s.address() + s.size())
        .max()
        .unwrap_or(base);
    if parts.iter().any(|s| s.address() < base) || end - base > 1 << 20 {
        return Err("the PrgCode and PrgData sections are not laid out as expected".into());
    }
    let mut image = vec![0u8; (end - base) as usize];
    for section in &parts {
        if section.kind() == SectionKind::UninitializedData {
            continue;
        }
        let bytes = section
            .data()
            .map_err(|e| format!("cannot read section {:?}: {e}", section.name()))?;
        let at = (section.address() - base) as usize;
        image[at..at + bytes.len()].copy_from_slice(bytes);
    }

    // An entry point's offset in the image, or an error if the symbol lies outside it.
    let entry = |name: &str| -> std::result::Result<Option<u32>, String> {
        let Some(symbol) = file.symbols().find(|s| s.name() == Ok(name)) else {
            return Ok(None);
        };
        match (symbol.address() & !1).checked_sub(base) {
            Some(offset) if offset < image.len() as u64 => Ok(Some(offset as u32)),
            _ => Err(format!("the entry point {name} lies outside PrgCode")),
        }
    };
    let entries = Entries {
        init: entry("Init")?,
        uninit: entry("UnInit")?,
        erase_chip: entry("EraseChip")?,
        erase_sector: entry("EraseSector")?.ok_or("there is no EraseSector function")?,
        program_page: entry("ProgramPage")?.ok_or("there is no ProgramPage function")?,
    };

    let descriptor = named(&file, "DevDscr")
        .next()
        .ok_or("there is no DevDscr section")?
        .data()
        .map_err(|e| format!("cannot read DevDscr: {e}"))?;
    if descriptor.len() < device::SECTORS + 8 {
        return Err("the DevDscr section is too short".into());
    }
    let word = |at: usize| u32::from_le_bytes(descriptor[at..at + 4].try_into().expect("4 bytes"));
    let name_bytes = &descriptor[device::NAME..device::NAME + device::NAME_LEN];
    let name_end = name_bytes
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(name_bytes.len());
    let name = String::from_utf8_lossy(&name_bytes[..name_end])
        .trim()
        .to_owned();
    let size = word(device::SIZE);
    let page_size = word(device::PAGE_SIZE);
    if size == 0 || page_size == 0 {
        return Err("the flash or page size is zero".into());
    }
    let mut sectors = Vec::new();
    let mut at = device::SECTORS;
    while at + 8 <= descriptor.len() && sectors.len() < MAX_SECTOR_RUNS {
        let (sector_size, offset) = (word(at), word(at + 4));
        if sector_size == SECTOR_END && offset == SECTOR_END {
            break;
        }
        if sector_size == 0 {
            return Err(format!("a sector at offset {offset:#x} has size zero"));
        }
        if sectors
            .last()
            .is_some_and(|last: &SectorRun| last.offset >= offset)
        {
            return Err("the sector table is not in increasing address order".into());
        }
        sectors.push(SectorRun {
            offset,
            size: sector_size,
        });
        at += 8;
    }
    if sectors.first().map(|s| s.offset) != Some(0) {
        return Err("the sector table does not start at offset 0".into());
    }
    Ok(CmsisAlgorithm {
        name,
        image,
        data_offset: (data_offset - base) as u32,
        entries,
        size,
        page_size,
        erased_value: descriptor[device::ERASED_VALUE],
        program_timeout_ms: word(device::PROGRAM_TIMEOUT),
        erase_timeout_ms: word(device::ERASE_TIMEOUT),
        sectors,
    })
}
