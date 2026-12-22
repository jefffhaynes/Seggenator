//! Target memory for the symbol layer, which reads synchronously: blocking reads through
//! the engine, cached for the life of one request.
//!
//! Reads in RAM, flash and ROM fetch small blocks, because the symbol layer reads a few
//! bytes at a time and each read of the target is a round trip to the probe. Anywhere
//! else, reading has side effects (a peripheral's data register gives up the byte it
//! holds, a status register clears), so exactly the bytes asked for are read, and once.

use std::collections::HashMap;

use dseg_core::memory::MemoryAccess;
use dseg_engine::{BlockingMemory, MemoryKind, TargetInfo};

const BLOCK: u64 = 64;

/// Memory reads through a session, for one request. Use only on a blocking thread.
pub(crate) struct TargetMemory {
    mem: BlockingMemory,
    /// Address ranges, end excluded, where reading more than was asked for is harmless.
    plain: Vec<(u64, u64)>,
    blocks: HashMap<u64, Option<Vec<u8>>>,
    /// Reads outside `plain`, by address and length.
    exact: HashMap<(u64, usize), Vec<u8>>,
}

/// The ranges of a target that hold plain memory: the RAM, flash and ROM of its memory
/// map. A Cortex-M whose chip is not known has them where the architecture puts code and
/// SRAM, the first 1 GiB; other targets then have none.
fn plain_memory(target: &TargetInfo) -> Vec<(u64, u64)> {
    let mapped: Vec<_> = target
        .memory
        .iter()
        .filter(|r| r.kind != MemoryKind::Peripheral)
        .map(|r| (r.start, r.start.saturating_add(r.size)))
        .collect();
    let riscv = target.cores.iter().any(|c| c.arch.starts_with("rv"));
    if mapped.is_empty() && !riscv {
        return vec![(0, 0x4000_0000)];
    }
    mapped
}

impl TargetMemory {
    pub fn new(session: &dseg_engine::Session) -> Self {
        Self {
            mem: session.blocking_memory(),
            plain: plain_memory(session.target()),
            blocks: HashMap::new(),
            exact: HashMap::new(),
        }
    }

    /// The block at `start`, when all of it is plain memory and can be read.
    fn block(&mut self, start: u64) -> Option<&Vec<u8>> {
        if !self.blocks.contains_key(&start) {
            let plain = self
                .plain
                .iter()
                .any(|(from, to)| *from <= start && start.saturating_add(BLOCK) <= *to);
            let mut buf = vec![0u8; BLOCK as usize];
            let got = (plain && self.mem.read_bytes(start, &mut buf).is_ok()).then_some(buf);
            self.blocks.insert(start, got);
        }
        self.blocks.get(&start).and_then(Option::as_ref)
    }
}

impl dseg_sym::Memory for TargetMemory {
    fn read(&mut self, address: u64, out: &mut [u8]) -> Result<(), String> {
        let end = address.saturating_add(out.len() as u64);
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
        let key = (address, out.len());
        if let Some(seen) = self.exact.get(&key) {
            out.copy_from_slice(seen);
            return Ok(());
        }
        self.mem
            .read_bytes(address, out)
            .map_err(|e| format!("cannot read {} bytes at {address:#010x}: {e}", out.len()))?;
        self.exact.insert(key, out.to_vec());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use dseg_engine::sim::SimTarget;
    use dseg_engine::{Engine, EngineConfig, SessionOptions};
    use dseg_sym::Memory;

    use super::*;

    /// Reads the word at `address` twice in one request, in memory where each word holds
    /// its own address. Returns how often the target was asked for each of the 16 words
    /// around it.
    async fn words_read(address: u32) -> Vec<(u32, usize)> {
        let block = address & !63;
        let path = std::env::temp_dir().join(format!(
            "dseg-target-mem-{}-{address:x}.dsegrec",
            std::process::id()
        ));
        let engine = Engine::new(EngineConfig {
            usb: false,
            // No polling of the core, so that the recording holds only the reads below.
            poll_interval: Duration::from_secs(3600),
            ..Default::default()
        });
        let board = engine.add_simulator(SimTarget::new());
        for word in (block..block + 64).step_by(4) {
            board.sim.lock().poke(word, word);
        }
        let options = SessionOptions {
            record: Some(path.clone()),
            ..Default::default()
        };
        let session = engine.open(&board.id, options).await.unwrap();
        let reader = session.clone();
        tokio::task::spawn_blocking(move || {
            let mut memory = TargetMemory::new(&reader);
            for _ in 0..2 {
                let mut word = [0; 4];
                memory.read(u64::from(address), &mut word).unwrap();
                assert_eq!(u32::from_le_bytes(word), address);
            }
        })
        .await
        .unwrap();
        session
            .close_and_wait(Duration::from_secs(5))
            .await
            .unwrap();
        let recording = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let answers: String = recording
            .lines()
            .filter_map(|l| l.strip_prefix('<'))
            .map(|l| l.replace(' ', "").to_lowercase() + "\n")
            .collect();
        (block..block + 64)
            .step_by(4)
            .map(|word| {
                let hex: String = word
                    .to_le_bytes()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                (word, answers.matches(&hex).count())
            })
            .collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_peripheral_register_is_read_once_and_without_its_neighbours() {
        for (word, reads) in words_read(0x4001_1004).await {
            assert_eq!(reads, usize::from(word == 0x4001_1004), "{word:#x}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ram_is_read_a_block_at_a_time() {
        for (word, reads) in words_read(0x2000_1104).await {
            assert_eq!(reads, 1, "{word:#x}");
        }
    }
}
