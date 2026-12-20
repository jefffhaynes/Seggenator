//! Target memory for the symbol layer, which reads synchronously: blocking reads through
//! the engine, cached in small blocks for the life of one request.

use std::collections::HashMap;

use dbg_core::memory::MemoryAccess;
use dbg_engine::BlockingMemory;

const BLOCK: u64 = 64;

/// Memory reads through a session, for one request. Use only on a blocking thread.
pub(crate) struct TargetMemory {
    mem: BlockingMemory,
    blocks: HashMap<u64, Option<Vec<u8>>>,
}

impl TargetMemory {
    pub fn new(session: &dbg_engine::Session) -> Self {
        Self {
            mem: session.blocking_memory(),
            blocks: HashMap::new(),
        }
    }

    fn block(&mut self, start: u64) -> Option<&Vec<u8>> {
        if !self.blocks.contains_key(&start) {
            let mut buf = vec![0u8; BLOCK as usize];
            let got = self.mem.read_bytes(start, &mut buf).ok().map(|()| buf);
            self.blocks.insert(start, got);
        }
        self.blocks.get(&start).and_then(Option::as_ref)
    }
}

impl dbg_sym::Memory for TargetMemory {
    fn read(&mut self, address: u64, out: &mut [u8]) -> Result<(), String> {
        let end = address + out.len() as u64;
        let mut cached = true;
        let mut at = address;
        while at < end {
            let start = at - at % BLOCK;
            let Some(block) = self.block(start) else {
                cached = false;
                break;
            };
            let from = (at - start) as usize;
            let n = ((end - at) as usize).min(BLOCK as usize - from);
            let offset = (at - address) as usize;
            out[offset..offset + n].copy_from_slice(&block[from..from + n]);
            at += n as u64;
        }
        if cached {
            return Ok(());
        }
        // A whole block was not readable (the end of a region, say): read exactly.
        self.mem
            .read_bytes(address, out)
            .map_err(|e| format!("cannot read {} bytes at {address:#010x}: {e}", out.len()))
    }
}
