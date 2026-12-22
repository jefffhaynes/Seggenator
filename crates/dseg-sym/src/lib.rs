//! Symbols, source lines, typed variables and stack unwinding from a firmware image.
//!
//! [`Symbols`] reads a 32-bit Arm ELF file and its DWARF debug information once, indexes
//! functions, global and static variables and the line table, and then answers the
//! questions a debugger asks about a halted or running target:
//!
//! - where an address is: function, source file and line, including inlined calls
//!   ([`Symbols::frames_at`], [`Symbols::symbolize`]);
//! - where a source location is: `"main.c:42"`, `"pid_update"` or `"0x08000412"` to
//!   breakpoint addresses ([`Symbols::resolve_location`]);
//! - what a variable holds: C-style expressions such as `"g_motor.pid.kp"`,
//!   `"ctrl->ki"`, `"errors[2]"` or `"main.c::counter"`, decoded with their DWARF types
//!   into JSON ([`Symbols::inspect`]), and type-checked writes ([`Symbols::prepare_write`]);
//! - how the core got here: call frame unwinding with `.debug_frame`, through Cortex-M
//!   exception frames ([`Symbols::unwind`]), with the arguments and locals of each frame
//!   ([`Symbols::locals`]).
//!
//! Target state comes in through the [`Memory`] trait and a [`Registers`] snapshot, so the
//! crate knows nothing about probes and works the same on live targets, core dumps and
//! test snapshots.

#![warn(missing_docs)]

mod error;
mod eval;
mod expr;
mod index;
mod lines;
mod locals;
mod lookup;
mod regs;
mod types;
mod unwind;
mod value;

use std::path::Path;
use std::sync::Arc;

pub use error::{Error, Result};
pub use expr::{Inspection, Write, WriteTarget};
pub use index::{Function, Global, Segment};
pub use lines::{LineSpan, ResolvedLocation};
pub use locals::{InlineFrame, Local};
pub use lookup::{SymbolKind, SymbolMatch};
pub use regs::{Arch, Registers};
pub use unwind::{Frame, Unwound, exception_name};
pub use value::Limits;

/// The gimli reader used throughout: owned, cheap to clone, `Send + Sync`.
pub(crate) type R = gimli::EndianArcSlice<gimli::RunTimeEndian>;

/// Reads target memory for variable decoding and unwinding.
///
/// Implementations should read exactly `out.len()` bytes or fail; partial reads are
/// errors. The error text is shown to the user next to the value that could not be read.
pub trait Memory {
    /// Reads `out.len()` bytes at `address`.
    fn read(&mut self, address: u64, out: &mut [u8]) -> std::result::Result<(), String>;
}

/// Memory with nothing in it, for questions that need no target, such as decoding a
/// variable's address without its value.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoMemory;

impl Memory for NoMemory {
    fn read(&mut self, address: u64, _out: &mut [u8]) -> std::result::Result<(), String> {
        Err(format!("no target memory to read {address:#010x} from"))
    }
}

/// A firmware image's symbols and debug information.
///
/// Cheap to share: wrap it in an `Arc`. All methods take `&self`.
pub struct Symbols {
    index: index::Index,
}

impl std::fmt::Debug for Symbols {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Symbols")
            .field("entry", &self.index.entry)
            .field("functions", &self.index.functions.len())
            .field("globals", &self.index.globals.len())
            .field("debug_info", &self.index.has_debug_info)
            .finish()
    }
}

/// A summary of an image, for showing what was loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// The entry point from the ELF header, without the Thumb bit.
    pub entry: u64,
    /// Whether the image carries DWARF debug information (not just ELF symbols).
    pub has_debug_info: bool,
    /// Functions known, from DWARF or the ELF symbol table.
    pub functions: usize,
    /// Global and static variables known.
    pub variables: usize,
    /// Bytes in loadable segments: what flashing the image writes.
    pub load_size: u64,
    /// The loadable segments, at their load (physical) addresses.
    pub segments: Vec<Segment>,
    /// Source files named in the line table.
    pub files: usize,
}

impl Symbols {
    /// Reads and indexes an ELF file.
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let data = std::fs::read(path)
            .map_err(|e| Error::io(format!("could not read {}: {e}", path.display())))?;
        Self::parse(data)
    }

    /// Indexes an ELF file held in memory.
    pub fn parse(data: impl Into<Arc<[u8]>>) -> Result<Self> {
        Ok(Self {
            index: index::Index::build(data.into())?,
        })
    }

    /// The register set of the cores the image is built for, from its ELF header.
    pub fn arch(&self) -> Arch {
        self.index.arch
    }

    /// What the image holds.
    pub fn summary(&self) -> Summary {
        let i = &self.index;
        Summary {
            entry: i.entry,
            has_debug_info: i.has_debug_info,
            functions: i.functions.len(),
            variables: i.globals.len(),
            load_size: i.segments.iter().map(|s| s.data.len() as u64).sum(),
            segments: i.segments.clone(),
            files: i.files.len(),
        }
    }

    /// The raw bytes of the ELF file.
    pub fn bytes(&self) -> &[u8] {
        &self.index.data
    }

    /// Functions, sorted by address.
    pub fn functions(&self) -> &[Function] {
        &self.index.functions
    }

    /// Global and static variables, sorted by address.
    pub fn globals(&self) -> &[Global] {
        &self.index.globals
    }

    /// The function whose code contains `address`.
    pub fn function_at(&self, address: u64) -> Option<&Function> {
        self.index.function_at(address)
    }

    /// `address` as `symbol+offset`, such as `"pid_update+0x12"` or `"g_motor+4"`, when it
    /// falls inside a known function or variable.
    pub fn symbolize(&self, address: u64) -> Option<String> {
        self.index.symbolize(address)
    }
}
