//! A synchronous [`MemoryAccess`] over a session, for code that is not async.

use dseg_core::memory::MemoryAccess;

use crate::session::Session;

/// Target memory through a [`Session`], one blocking call per access.
///
/// Implements the chip layer's [`MemoryAccess`], so synchronous code written against it
/// (an RTT poller on its own thread, for instance) can run on an engine session. Created
/// by [`Session::blocking_memory`]. Must not be used from inside an async task.
#[derive(Debug, Clone)]
pub struct BlockingMemory {
    session: Session,
}

impl BlockingMemory {
    pub(crate) fn new(session: Session) -> Self {
        Self { session }
    }

    /// The session behind it.
    pub fn session(&self) -> &Session {
        &self.session
    }
}

fn to_core(e: crate::Error) -> dseg_core::Error {
    match e {
        crate::Error::Core(inner) => inner,
        other => dseg_core::Error::Target(other.to_string()),
    }
}

impl MemoryAccess for BlockingMemory {
    fn read_block_u32(&mut self, address: u64, out: &mut [u32]) -> dseg_core::Result<()> {
        let count = out.len();
        let words = self
            .session
            .call_blocking(move |ctx| ctx.read_words(address, count))
            .map_err(to_core)?;
        out.copy_from_slice(&words);
        Ok(())
    }

    fn write_block_u32(&mut self, address: u64, data: &[u32]) -> dseg_core::Result<()> {
        let data = data.to_vec();
        self.session
            .call_blocking(move |ctx| ctx.write_words(address, &data))
            .map_err(to_core)
    }

    fn read_block_u8(&mut self, address: u64, out: &mut [u8]) -> dseg_core::Result<()> {
        let len = out.len();
        let bytes = self
            .session
            .call_blocking(move |ctx| ctx.read_memory(address, len))
            .map_err(to_core)?;
        out.copy_from_slice(&bytes);
        Ok(())
    }

    fn write_block_u8(&mut self, address: u64, data: &[u8]) -> dseg_core::Result<()> {
        let data = data.to_vec();
        self.session
            .call_blocking(move |ctx| ctx.write_memory(address, &data, None))
            .map_err(to_core)
    }

    fn read_bytes(&mut self, address: u64, out: &mut [u8]) -> dseg_core::Result<()> {
        // One round trip to the worker, which splits the range itself.
        self.read_block_u8(address, out)
    }

    fn write_bytes(&mut self, address: u64, data: &[u8]) -> dseg_core::Result<()> {
        self.write_block_u8(address, data)
    }
}
