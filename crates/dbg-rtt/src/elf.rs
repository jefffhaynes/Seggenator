//! What RTT takes from the firmware's ELF file: the control block address, the RAM to scan
//! when the symbol is missing, and the defmt tables.

use std::path::{Path, PathBuf};
#[cfg(feature = "defmt")]
use std::sync::Arc;

use object::{Object, ObjectSection, ObjectSymbol, SectionKind};

use crate::RttError;
use crate::locate::MemRegion;

/// The symbol SEGGER's RTT implementation gives its control block.
pub const RTT_SYMBOL: &str = "_SEGGER_RTT";

/// Facts about a firmware image that RTT uses.
#[derive(Clone, Debug)]
pub struct Firmware {
    /// Where the file was read from, if it came from a file.
    pub path: Option<PathBuf>,
    /// Address of `_SEGGER_RTT`, when the image has the symbol.
    pub rtt_address: Option<u64>,
    /// Writable sections (`.data`, `.bss` and the like), merged where they touch. Scanning
    /// these finds the control block even when its symbol was renamed or stripped.
    pub ram: Vec<MemRegion>,
    /// The defmt tables, when the image logs with defmt.
    #[cfg(feature = "defmt")]
    pub defmt: Option<Arc<crate::decode::defmt::DefmtTable>>,
}

impl Firmware {
    /// Reads an ELF file.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, RttError> {
        let path = path.as_ref();
        let bytes = std::fs::read(path)
            .map_err(|e| RttError::Elf(format!("cannot read {}: {e}", path.display())))?;
        let mut firmware = Self::parse(&bytes)
            .map_err(|e| RttError::Elf(format!("{}: {e}", path.display())))?;
        firmware.path = Some(path.to_owned());
        Ok(firmware)
    }

    /// Parses ELF bytes.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let file = object::File::parse(bytes).map_err(|e| format!("not an ELF file: {e}"))?;
        let rtt_address = file
            .symbols()
            .find(|s| s.name() == Ok(RTT_SYMBOL))
            .map(|s| s.address());
        let mut ram: Vec<MemRegion> = file
            .sections()
            .filter(|s| {
                matches!(
                    s.kind(),
                    SectionKind::Data | SectionKind::UninitializedData
                ) && s.size() > 0
            })
            .map(|s| MemRegion::new(s.address(), s.size()))
            .collect();
        ram.sort_by_key(|r| r.start);
        let mut merged: Vec<MemRegion> = Vec::new();
        for r in ram {
            match merged.last_mut() {
                Some(last) if r.start <= last.end() + 16 => {
                    last.len = last.len.max(r.end() - last.start);
                }
                _ => merged.push(r),
            }
        }
        Ok(Self {
            path: None,
            rtt_address,
            ram: merged,
            #[cfg(feature = "defmt")]
            defmt: crate::decode::defmt::DefmtTable::from_elf(bytes)?.map(Arc::new),
        })
    }

    /// Whether the image logs with defmt.
    pub fn has_defmt(&self) -> bool {
        #[cfg(feature = "defmt")]
        {
            self.defmt.is_some()
        }
        #[cfg(not(feature = "defmt"))]
        {
            false
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use object::write::{Object as WObject, Symbol, SymbolSection};
    use object::{
        Architecture, BinaryFormat, Endianness, SectionKind, SymbolFlags, SymbolKind,
        SymbolScope,
    };

    /// A small Arm ELF with a `.data` and a `.bss` section and, optionally, `_SEGGER_RTT`.
    pub(crate) fn test_elf(with_symbol: bool) -> Vec<u8> {
        let mut obj = WObject::new(BinaryFormat::Elf, Architecture::Arm, Endianness::Little);
        let data = obj.add_section(Vec::new(), b".data".to_vec(), SectionKind::Data);
        obj.append_section_data(data, &[0u8; 64], 4);
        let bss = obj.add_section(Vec::new(), b".bss".to_vec(), SectionKind::UninitializedData);
        let offset = obj.append_section_bss(bss, 1024, 4);
        if with_symbol {
            obj.add_symbol(Symbol {
                name: RTT_SYMBOL.as_bytes().to_vec(),
                value: offset + 0x100,
                size: 120,
                kind: SymbolKind::Data,
                scope: SymbolScope::Dynamic,
                weak: false,
                section: SymbolSection::Section(bss),
                flags: SymbolFlags::None,
            });
        }
        obj.write().unwrap()
    }

    #[test]
    fn finds_the_symbol_and_the_ram_sections() {
        let fw = Firmware::parse(&test_elf(true)).unwrap();
        // Relocatable objects place sections at address 0, so the symbol is its offset.
        assert_eq!(fw.rtt_address, Some(0x100));
        assert!(!fw.ram.is_empty());
        assert!(!fw.has_defmt());
        let fw = Firmware::parse(&test_elf(false)).unwrap();
        assert_eq!(fw.rtt_address, None);
    }

    #[test]
    fn rejects_files_that_are_not_elf() {
        assert!(Firmware::parse(b"not an elf file at all").is_err());
    }
}
