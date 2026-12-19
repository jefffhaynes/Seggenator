//! Flash programming through algorithms that run on the target.
//!
//! A flash algorithm is position-dependent code loaded into target RAM, with entry points
//! that follow the CMSIS-Pack flash algorithm (FLM) convention:
//!
//! | function      | arguments                      | returns    |
//! |---------------|--------------------------------|------------|
//! | `Init`        | address, clock, operation      | 0 on success |
//! | `UnInit`      | operation                      | 0 on success |
//! | `EraseSector` | sector address                 | 0 on success |
//! | `EraseChip`   | none                           | 0 on success |
//! | `ProgramPage` | address, size, buffer address  | 0 on success |
//!
//! [`FlashLoader`] calls an entry point by setting R0 to R3, R9 (static base), SP and PC,
//! pointing LR at a breakpoint at the start of the algorithm, and resuming the core until
//! it halts there.
//!
//! Extracting a [`FlashAlgorithm`] from an FLM file (an ELF image) is not implemented yet;
//! the fields have to be filled in by the caller.

use crate::cortex_m::{CoreRegister, CortexM, XPSR_THUMB};
use crate::memory::MemoryAccess;
use crate::{Error, Result};

/// Operation passed to `Init` and `UnInit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum Operation {
    /// Erasing.
    Erase = 1,
    /// Programming.
    Program = 2,
    /// Verifying.
    Verify = 3,
}

/// A flash algorithm placed in target RAM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlashAlgorithm {
    /// RAM address the code is loaded at.
    pub load_address: u32,
    /// The code. Its first halfword must be a `BKPT` instruction: called functions return
    /// to it, which halts the core.
    pub instructions: Vec<u32>,
    /// Address of `Init`, if the algorithm has one.
    pub pc_init: Option<u32>,
    /// Address of `UnInit`, if the algorithm has one.
    pub pc_uninit: Option<u32>,
    /// Address of `ProgramPage`.
    pub pc_program_page: u32,
    /// Address of `EraseSector`.
    pub pc_erase_sector: u32,
    /// Address of `EraseChip`, if the algorithm has one.
    pub pc_erase_all: Option<u32>,
    /// Value for R9, the base of the algorithm's static data.
    pub static_base: u32,
    /// Initial stack pointer for calls.
    pub stack_top: u32,
    /// RAM address of the buffer `ProgramPage` reads from.
    pub page_buffer: u32,
    /// Size of one program page in bytes.
    pub page_size: u32,
}

impl FlashAlgorithm {
    /// A word holding two `BKPT #0` instructions, suitable as the first word of
    /// [`instructions`](Self::instructions).
    pub const BREAKPOINT_WORD: u32 = 0xBE00_BE00;

    /// Thumb encoding of `BKPT` with its immediate masked off.
    const BKPT_MASK: u32 = 0xFF00;
    const BKPT: u32 = 0xBE00;
}

/// Runs a [`FlashAlgorithm`] on a Cortex-M core.
#[derive(Debug)]
pub struct FlashLoader<M> {
    core: CortexM<M>,
    algorithm: FlashAlgorithm,
}

impl<M: MemoryAccess> FlashLoader<M> {
    /// Prepares to run `algorithm` on `core`. Nothing is written until [`load`](Self::load).
    pub fn new(core: CortexM<M>, algorithm: FlashAlgorithm) -> Self {
        Self { core, algorithm }
    }

    /// The algorithm.
    pub fn algorithm(&self) -> &FlashAlgorithm {
        &self.algorithm
    }

    /// Returns the core.
    pub fn into_core(self) -> CortexM<M> {
        self.core
    }

    /// Halts the core and copies the algorithm into RAM.
    pub fn load(&mut self) -> Result<()> {
        let first = self.algorithm.instructions.first().copied().unwrap_or(0);
        if first & FlashAlgorithm::BKPT_MASK != FlashAlgorithm::BKPT {
            return Err(Error::InvalidArgument(
                "flash algorithm must start with a BKPT instruction",
            ));
        }
        self.core.halt()?;
        let address = u64::from(self.algorithm.load_address);
        self.core
            .memory()
            .write_block_u32(address, &self.algorithm.instructions)
    }

    /// Calls the function at `pc` with up to four arguments and returns its R0.
    pub fn call(&mut self, pc: u32, args: [u32; 4]) -> Result<u32> {
        let algorithm = &self.algorithm;
        let setup = [
            (CoreRegister::R0, args[0]),
            (CoreRegister::R1, args[1]),
            (CoreRegister::R2, args[2]),
            (CoreRegister::R3, args[3]),
            (CoreRegister::R9, algorithm.static_base),
            (CoreRegister::Sp, algorithm.stack_top),
            (CoreRegister::Lr, algorithm.load_address | 1),
            (CoreRegister::Pc, pc & !1),
            (CoreRegister::Xpsr, XPSR_THUMB),
        ];
        for (reg, value) in setup {
            self.core.write_core_reg(reg, value)?;
        }
        self.core.resume()?;
        self.core.wait_for_halt()?;
        self.core.read_core_reg(CoreRegister::R0)
    }

    fn call_checked(&mut self, function: &'static str, pc: u32, args: [u32; 4]) -> Result<()> {
        match self.call(pc, args)? {
            0 => Ok(()),
            code => Err(Error::FlashAlgorithm { function, code }),
        }
    }

    /// Calls `Init`, if the algorithm has one.
    pub fn init(&mut self, address: u32, clock_hz: u32, operation: Operation) -> Result<()> {
        match self.algorithm.pc_init {
            Some(pc) => self.call_checked("Init", pc, [address, clock_hz, operation as u32, 0]),
            None => Ok(()),
        }
    }

    /// Calls `UnInit`, if the algorithm has one.
    pub fn uninit(&mut self, operation: Operation) -> Result<()> {
        match self.algorithm.pc_uninit {
            Some(pc) => self.call_checked("UnInit", pc, [operation as u32, 0, 0, 0]),
            None => Ok(()),
        }
    }

    /// Erases the sector at `address`.
    pub fn erase_sector(&mut self, address: u32) -> Result<()> {
        let pc = self.algorithm.pc_erase_sector;
        self.call_checked("EraseSector", pc, [address, 0, 0, 0])
    }

    /// Erases the whole flash.
    pub fn erase_all(&mut self) -> Result<()> {
        let pc = self.algorithm.pc_erase_all.ok_or(Error::InvalidArgument(
            "flash algorithm has no EraseChip function",
        ))?;
        self.call_checked("EraseChip", pc, [0; 4])
    }

    /// Programs up to one page at `address`. The data is padded with 0xFF to whole words.
    pub fn program_page(&mut self, address: u32, data: &[u8]) -> Result<()> {
        let len = u32::try_from(data.len())
            .ok()
            .filter(|&len| len <= self.algorithm.page_size)
            .ok_or(Error::InvalidArgument("data is larger than one flash page"))?;
        let words: Vec<u32> = data
            .chunks(4)
            .map(|chunk| {
                let mut word = [0xFF; 4];
                word[..chunk.len()].copy_from_slice(chunk);
                u32::from_le_bytes(word)
            })
            .collect();
        let buffer = self.algorithm.page_buffer;
        self.core
            .memory()
            .write_block_u32(u64::from(buffer), &words)?;
        let pc = self.algorithm.pc_program_page;
        self.call_checked("ProgramPage", pc, [address, len, buffer, 0])
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::adi::{ApAddress, DebugPort, MemAp};
    use crate::sim::SimTarget;

    fn algorithm() -> FlashAlgorithm {
        FlashAlgorithm {
            load_address: 0x2000_0000,
            instructions: vec![FlashAlgorithm::BREAKPOINT_WORD, 0x4770_4770, 0x4770_4770],
            pc_init: Some(0x2000_0005),
            pc_uninit: None,
            pc_program_page: 0x2000_0009,
            pc_erase_sector: 0x2000_0007,
            pc_erase_all: None,
            static_base: 0x2000_0400,
            stack_top: 0x2000_1000,
            page_buffer: 0x2000_1000,
            page_size: 256,
        }
    }

    fn connected() -> DebugPort<SimTarget> {
        let mut dp = DebugPort::new(SimTarget::new());
        dp.connect_swd().unwrap();
        dp.power_up(Duration::from_millis(100)).unwrap();
        dp
    }

    #[test]
    fn calls_follow_the_flm_convention() {
        let mut dp = connected();
        {
            let core = CortexM::new(MemAp::new(&mut dp, ApAddress::V1(0)));
            let mut loader = FlashLoader::new(core, algorithm());
            loader.load().unwrap();
            loader
                .init(0x0800_0000, 8_000_000, Operation::Program)
                .unwrap();
            loader.program_page(0x0800_0000, b"hello").unwrap();
        }
        let sim = dp.probe();
        assert_eq!(sim.peek(0x2000_0000), FlashAlgorithm::BREAKPOINT_WORD);
        assert_eq!(sim.peek(0x2000_1000), u32::from_le_bytes(*b"hell"));
        assert_eq!(
            sim.peek(0x2000_1004),
            u32::from_le_bytes([b'o', 0xFF, 0xFF, 0xFF])
        );

        let [init, program] = sim.calls.as_slice() else {
            panic!("expected two calls, got {:?}", sim.calls);
        };
        assert_eq!(&init.regs[..4], &[0x0800_0000, 8_000_000, 2, 0]);
        assert_eq!(init.regs[15], 0x2000_0004);
        assert_eq!(&program.regs[..4], &[0x0800_0000, 5, 0x2000_1000, 0]);
        assert_eq!(program.regs[9], 0x2000_0400);
        assert_eq!(program.regs[13], 0x2000_1000);
        assert_eq!(program.regs[14], 0x2000_0001);
        assert_eq!(program.regs[15], 0x2000_0008);
        assert_eq!(program.xpsr, XPSR_THUMB);
    }

    #[test]
    fn non_zero_results_are_errors() {
        let mut dp = connected();
        dp.probe().call_result = 1;
        let core = CortexM::new(MemAp::new(&mut dp, ApAddress::V1(0)));
        let mut loader = FlashLoader::new(core, algorithm());
        loader.load().unwrap();
        let err = loader.erase_sector(0x0800_0000).unwrap_err();
        assert!(
            matches!(
                err,
                Error::FlashAlgorithm {
                    function: "EraseSector",
                    code: 1
                }
            ),
            "{err:?}"
        );
    }

    #[test]
    fn algorithms_must_start_with_a_breakpoint() {
        let mut dp = connected();
        let core = CortexM::new(MemAp::new(&mut dp, ApAddress::V1(0)));
        let mut bad = algorithm();
        bad.instructions[0] = 0x4770_4770;
        let err = FlashLoader::new(core, bad).load().unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
    }
}
