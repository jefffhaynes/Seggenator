//! Reading the ELF file and indexing its DWARF: functions, globals and the line table.

use std::collections::HashMap;
use std::sync::Arc;

use gimli::{AttributeValue, DebuggingInformationEntry, Reader, UnitOffset, constants};
use object::{Object, ObjectSection, ObjectSymbol, SymbolKind};

use crate::R;
use crate::error::{Error, Result};
use crate::lines::{Row, Sequence};
use crate::regs::Arch;

/// A debugging information entry: which unit, and where in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct DieRef {
    pub unit: usize,
    pub offset: UnitOffset<usize>,
}

/// A function of the image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Function {
    /// Name, qualified with namespaces where the language has them (`app::motor::step`).
    pub name: String,
    /// Address of the first instruction, without the Thumb bit.
    pub address: u64,
    /// Size of its code in bytes; 0 when unknown.
    pub size: u64,
    /// Source file of its definition.
    pub file: Option<String>,
    /// Source line of its definition.
    pub line: Option<u32>,
    pub(crate) die: Option<DieRef>,
}

/// A global or static variable of the image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Global {
    /// Name, qualified with namespaces where the language has them.
    pub name: String,
    /// Address.
    pub address: u64,
    /// Size in bytes, when known.
    pub size: Option<u64>,
    /// Source file of its declaration.
    pub file: Option<String>,
    /// Source line of its declaration.
    pub line: Option<u32>,
    /// The function it is a `static` local of, if any.
    pub function: Option<String>,
    /// Whether it is visible to other files (not `static`).
    pub external: bool,
    /// The compilation unit's source file, used for `file.c::name` scoping.
    pub(crate) unit_file: Option<String>,
    pub(crate) die: Option<DieRef>,
    pub(crate) ty: Option<DieRef>,
}

/// A loadable segment of the image: bytes and the address they are programmed at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    /// Load (physical) address.
    pub address: u64,
    /// Contents.
    pub data: Vec<u8>,
}

pub(crate) struct Index {
    pub data: Arc<[u8]>,
    pub dwarf: gimli::Dwarf<R>,
    pub units: Vec<gimli::Unit<R>>,
    pub unit_files: Vec<Option<String>>,
    pub languages: Vec<Option<gimli::DwLang>>,
    pub debug_frame: Option<gimli::DebugFrame<R>>,
    pub functions: Vec<Function>,
    /// Code ranges, sorted by start: (start, end, index into `functions`).
    pub ranges: Vec<(u64, u64, usize)>,
    pub globals: Vec<Global>,
    pub sequences: Vec<Sequence>,
    pub files: Vec<String>,
    pub segments: Vec<Segment>,
    pub entry: u64,
    pub has_debug_info: bool,
    /// The register set of the cores the image is built for.
    pub arch: Arch,
}

/// Addresses lld writes for code that the linker discarded.
fn is_tombstone(address: u64) -> bool {
    address >= 0xFFFF_FFFE || address == u64::MAX - 1
}

impl Index {
    pub fn build(data: Arc<[u8]>) -> Result<Self> {
        let file = object::File::parse(&*data)
            .map_err(|e| Error::format(format!("not an ELF file this tool reads: {e}")))?;
        if file.format() != object::BinaryFormat::Elf {
            return Err(Error::format("not an ELF file"));
        }
        let endian = if file.is_little_endian() {
            gimli::RunTimeEndian::Little
        } else {
            gimli::RunTimeEndian::Big
        };
        let section = |name: &str| -> R {
            let bytes: Arc<[u8]> = file
                .section_by_name(name)
                .and_then(|s| s.uncompressed_data().ok())
                .map(|d| Arc::from(&*d))
                .unwrap_or_else(|| Arc::from(&[][..]));
            gimli::EndianArcSlice::new(bytes, endian)
        };
        let dwarf = gimli::Dwarf::load(|id| -> std::result::Result<R, gimli::Error> {
            Ok(section(id.name()))
        })?;
        let debug_frame = file.section_by_name(".debug_frame").map(|_| {
            let mut frame = gimli::DebugFrame::from(section(".debug_frame"));
            frame.set_address_size(if file.is_64() { 8 } else { 4 });
            frame
        });

        let arch = match file.architecture() {
            object::Architecture::Riscv32 => Arch::RiscV32,
            object::Architecture::Riscv64 => Arch::RiscV64,
            _ => Arch::CortexM,
        };
        let mut index = Index {
            arch,
            data: data.clone(),
            dwarf,
            units: Vec::new(),
            unit_files: Vec::new(),
            languages: Vec::new(),
            debug_frame,
            functions: Vec::new(),
            ranges: Vec::new(),
            globals: Vec::new(),
            sequences: Vec::new(),
            files: Vec::new(),
            segments: load_segments(&data),
            entry: file.entry() & !1,
            has_debug_info: false,
        };

        let mut headers = index.dwarf.units();
        while let Some(header) = headers.next()? {
            let unit = index.dwarf.unit(header)?;
            let name = unit
                .name
                .as_ref()
                .and_then(|n| n.to_string_lossy().ok().map(|s| s.into_owned()));
            let language = {
                let mut entries = unit.entries();
                entries
                    .next_dfs()?
                    .and_then(|root| root.attr_value(constants::DW_AT_language))
                    .and_then(|v| match v {
                        AttributeValue::Language(l) => Some(l),
                        _ => None,
                    })
            };
            index.unit_files.push(name);
            index.languages.push(language);
            index.units.push(unit);
        }

        let mut file_ids: HashMap<String, u32> = HashMap::new();
        for u in 0..index.units.len() {
            index.index_unit(u)?;
            index.index_lines(u, &mut file_ids)?;
        }
        index.has_debug_info = !index.functions.is_empty();
        index.add_elf_symbols(&file);

        index
            .functions
            .sort_by(|a, b| a.address.cmp(&b.address).then(a.name.cmp(&b.name)));
        index
            .functions
            .dedup_by(|a, b| a.address == b.address && a.name == b.name);
        index.ranges.clear();
        for (i, f) in index.functions.iter().enumerate() {
            index.ranges.push((f.address, f.address + f.size.max(1), i));
        }
        index.ranges.sort();
        index
            .globals
            .sort_by(|a, b| a.address.cmp(&b.address).then(a.name.cmp(&b.name)));
        index.sequences.sort_by_key(|s| s.start);
        for i in 0..index.globals.len() {
            if index.globals[i].size.is_none() {
                let ty = index.globals[i].ty;
                index.globals[i].size = ty.and_then(|t| crate::types::size_of(&index, t));
            }
        }
        Ok(index)
    }

    /// Indexes the functions and variables of one unit.
    fn index_unit(&mut self, u: usize) -> Result<()> {
        // Names of the enclosing namespaces, types and functions, by depth.
        let mut scopes: Vec<(isize, Scope)> = Vec::new();
        let mut functions = Vec::new();
        let mut globals = Vec::new();
        {
            let unit = &self.units[u];
            let mut entries = unit.entries();
            while let Some(entry) = entries.next_dfs()? {
                let depth = entry.depth();
                while scopes.last().is_some_and(|(d, _)| *d >= depth) {
                    scopes.pop();
                }
                let tag = entry.tag();
                match tag {
                    constants::DW_TAG_namespace
                    | constants::DW_TAG_structure_type
                    | constants::DW_TAG_class_type
                    | constants::DW_TAG_union_type
                    | constants::DW_TAG_enumeration_type => {
                        let name = self.die_name(u, entry).unwrap_or_default();
                        scopes.push((depth, Scope::Namespace(name)));
                    }
                    constants::DW_TAG_subprogram => {
                        let name = self.die_name(u, entry);
                        let qualified = name.as_ref().map(|n| qualify(&scopes, n));
                        scopes.push((
                            depth,
                            Scope::Function(qualified.clone().unwrap_or_default()),
                        ));
                        if entry.attr_value(constants::DW_AT_declaration).is_some() {
                            continue;
                        }
                        let mut ranges = Vec::new();
                        let mut iter = self.dwarf.die_ranges(unit, entry)?;
                        while let Some(r) = iter.next()? {
                            if r.begin < r.end && !is_tombstone(r.begin) && r.begin != 0 {
                                ranges.push((r.begin, r.end));
                            }
                        }
                        let Some(name) = qualified else { continue };
                        let Some(&(low, high)) = ranges.iter().min() else {
                            continue;
                        };
                        let (file, line) = self.decl_location(u, entry);
                        functions.push((
                            Function {
                                name,
                                address: low,
                                size: high - low,
                                file,
                                line,
                                die: Some(DieRef {
                                    unit: u,
                                    offset: entry.offset(),
                                }),
                            },
                            ranges,
                        ));
                    }
                    constants::DW_TAG_variable => {
                        if let Some(global) = self.global_variable(u, entry, &scopes)? {
                            globals.push(global);
                        }
                    }
                    _ => {}
                }
            }
        }
        for (function, ranges) in functions {
            let i = self.functions.len();
            for (start, end) in ranges {
                self.ranges.push((start, end, i));
            }
            self.functions.push(function);
        }
        self.globals.extend(globals);
        Ok(())
    }

    /// A variable with static storage: a location that is one fixed address.
    fn global_variable(
        &self,
        u: usize,
        entry: &DebuggingInformationEntry<R>,
        scopes: &[(isize, Scope)],
    ) -> Result<Option<Global>> {
        let unit = &self.units[u];
        let Some(AttributeValue::Exprloc(expr)) = entry.attr_value(constants::DW_AT_location)
        else {
            return Ok(None);
        };
        let mut ops = expr.operations(unit.encoding());
        let address = match ops.next()? {
            Some(gimli::Operation::Address { address }) => address,
            Some(gimli::Operation::AddressIndex { index }) => self.dwarf.address(unit, index)?,
            _ => return Ok(None),
        };
        // Thread-local and computed locations are not static storage.
        if ops.next()?.is_some() || address == 0 || is_tombstone(address) {
            return Ok(None);
        }
        let Some(name) = self.die_name(u, entry) else {
            return Ok(None);
        };
        let function = scopes.iter().rev().find_map(|(_, s)| match s {
            Scope::Function(f) => Some(f.clone()),
            Scope::Namespace(_) => None,
        });
        let name = if function.is_some() {
            name
        } else {
            qualify(scopes, &name)
        };
        let external = self
            .follow(u, entry, constants::DW_AT_external)
            .is_some_and(|v| matches!(v, AttributeValue::Flag(true)));
        let ty = self.die_type(u, entry);
        let (file, line) = self.decl_location(u, entry);
        Ok(Some(Global {
            name,
            address,
            size: None,
            file,
            line,
            function,
            external,
            unit_file: self.unit_files[u].clone(),
            die: Some(DieRef {
                unit: u,
                offset: entry.offset(),
            }),
            ty,
        }))
    }

    /// Indexes one unit's line table into address sequences.
    fn index_lines(&mut self, u: usize, file_ids: &mut HashMap<String, u32>) -> Result<()> {
        let Some(program) = self.units[u].line_program.clone() else {
            return Ok(());
        };
        let mut rows = program.rows();
        let mut local_files: HashMap<u64, u32> = HashMap::new();
        let mut current: Vec<Row> = Vec::new();
        while let Some((header, row)) = rows.next_row()? {
            if row.end_sequence() {
                if let Some(first) = current.first() {
                    let start = first.address;
                    // Sequences of code the linker discarded start at 0 or a tombstone.
                    if start != 0 && !is_tombstone(start) && row.address() > start {
                        self.sequences.push(Sequence {
                            start,
                            end: row.address(),
                            rows: std::mem::take(&mut current),
                        });
                    }
                }
                current.clear();
                continue;
            }
            let file = match local_files.get(&row.file_index()) {
                Some(&id) => id,
                None => {
                    let path = header
                        .file(row.file_index())
                        .map(|f| self.file_path(u, header, f))
                        .unwrap_or_else(|| "<unknown>".into());
                    let next = file_ids.len() as u32;
                    let id = *file_ids.entry(path.clone()).or_insert_with(|| {
                        self.files.push(path);
                        next
                    });
                    local_files.insert(row.file_index(), id);
                    id
                }
            };
            current.push(Row {
                address: row.address(),
                file,
                line: row.line().map_or(0, |l| l.get() as u32),
                column: match row.column() {
                    gimli::ColumnType::LeftEdge => 0,
                    gimli::ColumnType::Column(c) => c.get() as u32,
                },
                is_stmt: row.is_stmt(),
                prologue_end: row.prologue_end(),
            });
        }
        Ok(())
    }

    /// A line-table file's path as recorded: relative to the compilation directory when it
    /// is in it, otherwise with its directory.
    fn file_path(
        &self,
        u: usize,
        header: &gimli::LineProgramHeader<R>,
        file: &gimli::FileEntry<R>,
    ) -> String {
        let unit = &self.units[u];
        let name = self.attr_text(u, file.path_name()).unwrap_or_default();
        if name.starts_with('/') || name.chars().nth(1) == Some(':') {
            return name;
        }
        // In DWARF 5 directory 0 is the compilation directory; before, index 0 meant it.
        if file.directory_index() == 0 {
            return name;
        }
        let Some(dir) = file.directory(header).and_then(|d| self.attr_text(u, d)) else {
            return name;
        };
        let comp_dir = unit
            .comp_dir
            .as_ref()
            .and_then(|d| d.to_string_lossy().ok().map(|s| s.into_owned()));
        if comp_dir.as_deref() == Some(dir.as_str()) || dir.is_empty() || dir == "." {
            return name;
        }
        if let Some(rest) = comp_dir
            .as_deref()
            .and_then(|c| dir.strip_prefix(c))
            .and_then(|r| r.strip_prefix('/'))
        {
            return format!("{rest}/{name}");
        }
        format!("{}/{name}", dir.trim_end_matches('/'))
    }

    /// Adds functions and variables from the ELF symbol table that DWARF does not
    /// describe: assembly, libraries built without debug information, or images that were
    /// stripped of DWARF.
    fn add_elf_symbols(&mut self, file: &object::File<'_>) {
        let known_functions: std::collections::HashSet<u64> =
            self.functions.iter().map(|f| f.address).collect();
        let known_globals: std::collections::HashSet<u64> =
            self.globals.iter().map(|g| g.address).collect();
        for symbol in file.symbols() {
            let Ok(name) = symbol.name() else { continue };
            if name.is_empty() || name.starts_with('$') || symbol.is_undefined() {
                continue;
            }
            let address = symbol.address();
            match symbol.kind() {
                SymbolKind::Text if !known_functions.contains(&(address & !1)) => {
                    let address = address & !1;
                    self.functions.push(Function {
                        name: name.to_owned(),
                        address,
                        size: symbol.size(),
                        file: None,
                        line: None,
                        die: None,
                    });
                }
                SymbolKind::Data if symbol.size() > 0 && !known_globals.contains(&address) => {
                    self.globals.push(Global {
                        name: name.to_owned(),
                        address,
                        size: Some(symbol.size()),
                        file: None,
                        line: None,
                        function: None,
                        external: symbol.is_global(),
                        unit_file: None,
                        die: None,
                        ty: None,
                    });
                }
                _ => {}
            }
        }
    }

    // Lookups.

    pub fn function_at(&self, address: u64) -> Option<&Function> {
        let i = self.ranges.partition_point(|r| r.0 <= address);
        self.ranges[..i]
            .iter()
            .rev()
            .take(8)
            .find(|r| address < r.1)
            .map(|r| &self.functions[r.2])
    }

    pub fn global_at(&self, address: u64) -> Option<&Global> {
        let i = self.globals.partition_point(|g| g.address <= address);
        self.globals[..i]
            .iter()
            .rev()
            .take(8)
            .find(|g| address < g.address + g.size.unwrap_or(1).max(1))
    }

    pub fn symbolize(&self, address: u64) -> Option<String> {
        let (name, start) = if let Some(f) = self.function_at(address & !1) {
            (f.name.as_str(), f.address)
        } else {
            let g = self.global_at(address)?;
            (g.name.as_str(), g.address)
        };
        let offset = (address & !1).saturating_sub(start);
        Some(if offset == 0 {
            name.to_owned()
        } else if self.function_at(address & !1).is_some() {
            format!("{name}+{offset:#x}")
        } else {
            format!("{name}+{offset}")
        })
    }

    // DIE helpers.

    pub fn entry(&self, r: DieRef) -> Option<DebuggingInformationEntry<R>> {
        self.units.get(r.unit)?.entry(r.offset).ok()
    }

    /// A reference attribute's target, in this unit or another.
    pub fn resolve(&self, u: usize, value: AttributeValue<R>) -> Option<DieRef> {
        match value {
            AttributeValue::UnitRef(offset) => Some(DieRef { unit: u, offset }),
            AttributeValue::DebugInfoRef(offset) => {
                self.units.iter().enumerate().find_map(|(i, unit)| {
                    offset
                        .to_unit_offset(&unit.header)
                        .map(|offset| DieRef { unit: i, offset })
                })
            }
            _ => None,
        }
    }

    /// An attribute of an entry, or of the entry it is an instance or definition of.
    pub fn follow(
        &self,
        u: usize,
        entry: &DebuggingInformationEntry<R>,
        name: constants::DwAt,
    ) -> Option<AttributeValue<R>> {
        if let Some(v) = entry.attr_value(name) {
            return Some(v);
        }
        let mut current = self.origin(u, entry)?;
        for _ in 0..4 {
            let e = self.entry(current)?;
            if let Some(v) = e.attr_value(name) {
                return Some(v);
            }
            current = self.origin(current.unit, &e)?;
        }
        None
    }

    fn origin(&self, u: usize, entry: &DebuggingInformationEntry<R>) -> Option<DieRef> {
        entry
            .attr_value(constants::DW_AT_abstract_origin)
            .or_else(|| entry.attr_value(constants::DW_AT_specification))
            .and_then(|v| self.resolve(u, v))
    }

    /// The unit a followed attribute came from, for string and reference attributes.
    fn follow_with_unit(
        &self,
        u: usize,
        entry: &DebuggingInformationEntry<R>,
        name: constants::DwAt,
    ) -> Option<(usize, AttributeValue<R>)> {
        if let Some(v) = entry.attr_value(name) {
            return Some((u, v));
        }
        let mut current = self.origin(u, entry)?;
        for _ in 0..4 {
            let e = self.entry(current)?;
            if let Some(v) = e.attr_value(name) {
                return Some((current.unit, v));
            }
            current = self.origin(current.unit, &e)?;
        }
        None
    }

    pub fn attr_text(&self, u: usize, value: AttributeValue<R>) -> Option<String> {
        let s = self.dwarf.attr_string(&self.units[u], value).ok()?;
        Some(s.to_string_lossy().ok()?.into_owned())
    }

    pub fn die_name(&self, u: usize, entry: &DebuggingInformationEntry<R>) -> Option<String> {
        let (u, v) = self.follow_with_unit(u, entry, constants::DW_AT_name)?;
        self.attr_text(u, v)
    }

    pub fn die_type(&self, u: usize, entry: &DebuggingInformationEntry<R>) -> Option<DieRef> {
        let (u, v) = self.follow_with_unit(u, entry, constants::DW_AT_type)?;
        self.resolve(u, v)
    }

    /// `DW_AT_decl_file` and `DW_AT_decl_line`.
    pub fn decl_location(
        &self,
        u: usize,
        entry: &DebuggingInformationEntry<R>,
    ) -> (Option<String>, Option<u32>) {
        let line = self
            .follow(u, entry, constants::DW_AT_decl_line)
            .and_then(|v| v.udata_value())
            .map(|l| l as u32);
        let file = self
            .follow_with_unit(u, entry, constants::DW_AT_decl_file)
            .and_then(|(fu, v)| Some((fu, v.udata_value()?)))
            .and_then(|(fu, index)| self.line_file(fu, index));
        (file, line)
    }

    /// A file of a unit's line-table header, by index.
    pub fn line_file(&self, u: usize, index: u64) -> Option<String> {
        let program = self.units[u].line_program.as_ref()?;
        let header = program.header();
        let file = header.file(index)?;
        Some(self.file_path(u, header, file))
    }
}

enum Scope {
    Namespace(String),
    Function(String),
}

fn qualify(scopes: &[(isize, Scope)], name: &str) -> String {
    let mut parts: Vec<&str> = scopes
        .iter()
        .filter_map(|(_, s)| match s {
            Scope::Namespace(n) if !n.is_empty() => Some(n.as_str()),
            _ => None,
        })
        .collect();
    parts.push(name);
    parts.join("::")
}

/// The `PT_LOAD` segments with file contents of an ELF file, at their physical
/// addresses. 32- and 64-bit, either byte order.
fn load_segments(data: &[u8]) -> Vec<Segment> {
    if !data.starts_with(b"\x7fELF") {
        return Vec::new();
    }
    let le = data.get(5) == Some(&1);
    let is64 = data.get(4) == Some(&2);
    let read = |at: usize, n: usize| -> Option<u64> {
        let b = data.get(at..at + n)?;
        let mut v: u64 = 0;
        for i in 0..n {
            let byte = if le { b[n - 1 - i] } else { b[i] };
            v = (v << 8) | u64::from(byte);
        }
        Some(v)
    };
    let (phoff, phentsize, phnum) = if is64 {
        (read(32, 8), read(54, 2), read(56, 2))
    } else {
        (read(28, 4), read(42, 2), read(44, 2))
    };
    let (Some(phoff), Some(phentsize), Some(phnum)) = (phoff, phentsize, phnum) else {
        return Vec::new();
    };
    let mut segments = Vec::new();
    for i in 0..phnum as usize {
        let at = phoff as usize + i * phentsize as usize;
        let fields = if is64 {
            (
                read(at, 4),
                read(at + 8, 8),
                read(at + 24, 8),
                read(at + 32, 8),
            )
        } else {
            (
                read(at, 4),
                read(at + 4, 4),
                read(at + 12, 4),
                read(at + 16, 4),
            )
        };
        let (Some(kind), Some(offset), Some(paddr), Some(filesz)) = fields else {
            continue;
        };
        if kind != 1 || filesz == 0 {
            continue;
        }
        if let Some(bytes) = data.get(offset as usize..(offset + filesz) as usize) {
            segments.push(Segment {
                address: paddr,
                data: bytes.to_vec(),
            });
        }
    }
    segments.sort_by_key(|s| s.address);
    segments
}
