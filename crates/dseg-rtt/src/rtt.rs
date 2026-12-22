//! Reading and writing RTT channels.
//!
//! [`Rtt`] tracks one control block. It is sans-IO at its core, so the same logic serves a
//! blocking [`MemoryAccess`] and an asynchronous engine that batches several memory ranges
//! into one probe round trip:
//!
//! 1. Read [`Rtt::control_block_range`].
//! 2. Pass the bytes to [`Rtt::plan`], which checks the block and returns the data ranges
//!    to read: at most two per up channel, as a ring can wrap.
//! 3. Read those ranges and pass them to [`Rtt::complete`], which returns the data per
//!    channel and the read-offset words to write back.
//! 4. Write the words. If that fails, nothing is lost: the next poll sees the old read
//!    offset, reports a [`RttEvent::Resync`] and delivers the data again.
//!
//! [`Rtt::poll`] runs all four steps over a [`MemoryAccess`].
//!
//! The host owns the read offset of every up buffer and the write offset of every down
//! buffer. When one of those changes behind the host's back, the firmware has
//! re-initialised RTT (normally after a reset) or another tool is reading the same channel;
//! either way [`RttEvent::Resync`] says so, which is how resets between two polls are
//! caught.

use dseg_core::MemoryAccess;
use serde::Serialize;

use crate::RttError;
use crate::layout::{self, ControlBlock, DESCRIPTOR_LEN, Descriptor, Direction, Mode, field};

/// A range of target memory to read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadRange {
    /// Start address.
    pub address: u64,
    /// Length in bytes.
    pub len: usize,
}

/// A 32-bit word to write to target memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WordWrite {
    /// Word-aligned address.
    pub address: u64,
    /// Value to write.
    pub value: u32,
}

/// Bytes to write to target memory at any alignment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ByteWrite {
    /// Start address.
    pub address: u64,
    /// Bytes to write.
    pub data: Vec<u8>,
}

/// One channel of an attached control block.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Channel {
    /// Up or down.
    pub direction: Direction,
    /// Index within its direction.
    pub index: usize,
    /// The name the firmware gave the channel, if any.
    pub name: Option<String>,
    /// Address of the ring buffer.
    pub buffer: u32,
    /// Size of the ring buffer in bytes; 0 when the firmware has not configured it.
    pub size: u32,
    /// Operating mode.
    pub mode: Mode,
    #[serde(skip)]
    name_ptr: u32,
    /// The offset the host owns, as last read or written: the read offset of an up
    /// buffer, the write offset of a down buffer.
    #[serde(skip)]
    host_offset: u32,
}

impl Channel {
    /// Whether the firmware has given this channel a buffer.
    pub fn is_configured(&self) -> bool {
        self.size != 0
    }

    fn from_descriptor(direction: Direction, index: usize, d: &Descriptor) -> Self {
        Self {
            direction,
            index,
            name: None,
            buffer: d.buffer,
            size: d.size,
            mode: Mode::from_flags(d.flags),
            name_ptr: d.name,
            host_offset: match direction {
                Direction::Up => d.read,
                Direction::Down => d.write,
            },
        }
    }
}

/// Something the host noticed while polling.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub enum RttEvent {
    /// A host-owned offset changed behind the host's back: the firmware re-initialised RTT
    /// (normally after a reset) or another tool is using the channel.
    Resync {
        /// Direction of the channel.
        direction: Direction,
        /// Index of the channel.
        channel: usize,
        /// The offset the host last wrote or saw.
        expected: u32,
        /// The offset found in target memory.
        found: u32,
    },
    /// An up buffer was at least 90% full when polled. In skip mode the firmware drops
    /// writes that do not fit, so data may have been lost; in trim mode the ends of writes
    /// may have been cut; in block mode the firmware may have waited.
    Full {
        /// Index of the up channel.
        channel: usize,
        /// The channel's mode at the time.
        mode: Mode,
        /// Bytes waiting.
        used: u32,
        /// Buffer size.
        size: u32,
    },
}

/// Data read from one up channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpData {
    /// Index of the up channel.
    pub channel: usize,
    /// The bytes, oldest first.
    pub bytes: Vec<u8>,
}

/// What one poll needs read, produced by [`Rtt::plan`].
#[derive(Clone, Debug)]
pub struct PollPlan {
    segments: Vec<(usize, ReadRange)>,
    new_read: Vec<(usize, u32)>,
    events: Vec<RttEvent>,
}

impl PollPlan {
    /// The ranges to read, in order. Hand their bytes to [`Rtt::complete`] in this order.
    pub fn reads(&self) -> impl ExactSizeIterator<Item = ReadRange> + '_ {
        self.segments.iter().map(|(_, r)| *r)
    }

    /// Whether there is nothing to read.
    pub fn is_idle(&self) -> bool {
        self.segments.is_empty()
    }
}

/// The result of one poll.
#[derive(Clone, Debug, Default)]
pub struct PollOutput {
    /// Data per up channel, for channels that had any.
    pub data: Vec<UpData>,
    /// Read-offset words to write back to the target.
    pub writes: Vec<WordWrite>,
    /// What was noticed.
    pub events: Vec<RttEvent>,
}

impl PollOutput {
    /// Total bytes received.
    pub fn bytes(&self) -> usize {
        self.data.iter().map(|d| d.bytes.len()).sum()
    }
}

/// What writing to a down channel needs, produced by [`Rtt::plan_write`].
#[derive(Clone, Debug)]
pub struct WritePlan {
    /// The data, in at most two pieces when the ring wraps. Write these first.
    pub data: Vec<ByteWrite>,
    /// The new write offset. Write it after the data, so the target never sees the offset
    /// move past bytes that are not there yet.
    pub offset: WordWrite,
    /// How many bytes of the request fit.
    pub accepted: usize,
    channel: usize,
    new_write: u32,
    resync: Option<RttEvent>,
}

/// An attached RTT control block. See the [module docs](self).
#[derive(Clone, Debug)]
pub struct Rtt {
    address: u64,
    up: Vec<Channel>,
    down: Vec<Channel>,
}

/// Longest channel name read from the target.
const MAX_NAME_LEN: usize = 32;

impl Rtt {
    /// Attaches to the control block at `address`, reading channel names too.
    pub fn attach<M: MemoryAccess + ?Sized>(mem: &mut M, address: u64) -> Result<Self, RttError> {
        let mut header = [0u8; layout::HEADER_LEN];
        mem.read_bytes(address, &mut header)?;
        let (up, down) = ControlBlock::counts(address, &header)?;
        let mut bytes = vec![0u8; ControlBlock::len_for(up, down)];
        mem.read_bytes(address, &mut bytes)?;
        let mut rtt = Self::from_control_block(&ControlBlock::parse(address, &bytes)?);
        for (direction, index, range) in rtt.name_ranges() {
            let mut name = vec![0u8; range.len];
            // Names can sit in memory the probe cannot reach; a channel without a name is
            // still usable.
            if mem.read_bytes(range.address, &mut name).is_ok() {
                rtt.set_name(direction, index, &name);
            }
        }
        Ok(rtt)
    }

    /// Builds the channel list from a parsed control block. Names stay empty until
    /// [`set_name`](Self::set_name) is called with the bytes at each of
    /// [`name_ranges`](Self::name_ranges).
    pub fn from_control_block(cb: &ControlBlock) -> Self {
        let channels = |direction, list: &[Descriptor]| {
            list.iter()
                .enumerate()
                .map(|(i, d)| Channel::from_descriptor(direction, i, d))
                .collect()
        };
        Self {
            address: cb.address,
            up: channels(Direction::Up, &cb.up),
            down: channels(Direction::Down, &cb.down),
        }
    }

    /// Where each configured channel's name is, as ranges to read.
    pub fn name_ranges(&self) -> Vec<(Direction, usize, ReadRange)> {
        self.up
            .iter()
            .chain(&self.down)
            .filter(|c| c.is_configured() && c.name_ptr != 0)
            .map(|c| {
                let range = ReadRange {
                    address: u64::from(c.name_ptr),
                    len: MAX_NAME_LEN,
                };
                (c.direction, c.index, range)
            })
            .collect()
    }

    /// Sets a channel's name from the bytes read at its name pointer.
    pub fn set_name(&mut self, direction: Direction, index: usize, bytes: &[u8]) {
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        let name = String::from_utf8_lossy(&bytes[..end]).trim().to_owned();
        if let Some(c) = self.channels_mut(direction).get_mut(index) {
            c.name = (!name.is_empty()).then_some(name);
        }
    }

    /// Address of the control block.
    pub fn address(&self) -> u64 {
        self.address
    }

    /// Up channels, one per slot, including unconfigured ones.
    pub fn up_channels(&self) -> &[Channel] {
        &self.up
    }

    /// Down channels, one per slot, including unconfigured ones.
    pub fn down_channels(&self) -> &[Channel] {
        &self.down
    }

    fn channels_mut(&mut self, direction: Direction) -> &mut Vec<Channel> {
        match direction {
            Direction::Up => &mut self.up,
            Direction::Down => &mut self.down,
        }
    }

    fn channel(&self, direction: Direction, index: usize) -> Result<&Channel, RttError> {
        let list = match direction {
            Direction::Up => &self.up,
            Direction::Down => &self.down,
        };
        let c = list.get(index).ok_or(RttError::NoSuchChannel {
            direction,
            channel: index,
            available: list.len(),
        })?;
        if !c.is_configured() {
            return Err(RttError::Unconfigured {
                direction,
                channel: index,
            });
        }
        Ok(c)
    }

    fn descriptor_address(&self, direction: Direction, index: usize) -> u64 {
        layout::descriptor_address(self.address, self.up.len(), direction, index)
    }

    /// The range holding the header and every descriptor; read it at the start of a poll.
    pub fn control_block_range(&self) -> ReadRange {
        ReadRange {
            address: self.address,
            len: ControlBlock::len_for(self.up.len() as u32, self.down.len() as u32),
        }
    }

    /// Checks a fresh read of [`control_block_range`](Self::control_block_range) and works out
    /// which data ranges to read.
    pub fn plan(&mut self, cb_bytes: &[u8]) -> Result<PollPlan, RttError> {
        let cb = ControlBlock::parse(self.address, cb_bytes)?;
        self.check_layout(&cb)?;
        let mut plan = PollPlan {
            segments: Vec::new(),
            new_read: Vec::new(),
            events: Vec::new(),
        };
        for (i, d) in cb.down.iter().enumerate() {
            let c = &mut self.down[i];
            if c.is_configured() && d.write != c.host_offset {
                plan.events.push(RttEvent::Resync {
                    direction: Direction::Down,
                    channel: i,
                    expected: c.host_offset,
                    found: d.write,
                });
                c.host_offset = d.write;
            }
        }
        for (i, d) in cb.up.iter().enumerate() {
            let c = &mut self.up[i];
            c.mode = Mode::from_flags(d.flags);
            if !c.is_configured() {
                continue;
            }
            if d.read != c.host_offset {
                plan.events.push(RttEvent::Resync {
                    direction: Direction::Up,
                    channel: i,
                    expected: c.host_offset,
                    found: d.read,
                });
                c.host_offset = d.read;
            }
            let used = d.used();
            if used == 0 {
                continue;
            }
            if u64::from(used) * 10 >= u64::from(d.size - 1) * 9 {
                plan.events.push(RttEvent::Full {
                    channel: i,
                    mode: c.mode,
                    used,
                    size: d.size,
                });
            }
            let base = u64::from(d.buffer);
            let first = used.min(d.size - d.read);
            plan.segments.push((
                i,
                ReadRange {
                    address: base + u64::from(d.read),
                    len: first as usize,
                },
            ));
            if used > first {
                plan.segments.push((
                    i,
                    ReadRange {
                        address: base,
                        len: (used - first) as usize,
                    },
                ));
            }
            plan.new_read.push((i, d.write));
        }
        Ok(plan)
    }

    fn check_layout(&self, cb: &ControlBlock) -> Result<(), RttError> {
        let changed = |what: String| RttError::LayoutChanged {
            address: self.address,
            what,
        };
        if cb.up.len() != self.up.len() || cb.down.len() != self.down.len() {
            return Err(changed(format!(
                "channel counts went from {}/{} to {}/{}",
                self.up.len(),
                self.down.len(),
                cb.up.len(),
                cb.down.len()
            )));
        }
        for (list, fresh) in [(&self.up, &cb.up), (&self.down, &cb.down)] {
            for (c, d) in list.iter().zip(fresh) {
                if c.buffer != d.buffer || c.size != d.size || c.name_ptr != d.name {
                    return Err(changed(format!(
                        "{} channel {} moved from {} bytes at {:#010x} to {} bytes at {:#010x}",
                        c.direction, c.index, c.size, c.buffer, d.size, d.buffer
                    )));
                }
            }
        }
        Ok(())
    }

    /// Takes the bytes of each of [`PollPlan::reads`] and returns the data per channel and the
    /// read offsets to write back.
    pub fn complete(&mut self, plan: PollPlan, data: &[&[u8]]) -> Result<PollOutput, RttError> {
        if data.len() != plan.segments.len() {
            return Err(RttError::PollMismatch(format!(
                "{} ranges planned, {} given",
                plan.segments.len(),
                data.len()
            )));
        }
        let mut out = PollOutput {
            events: plan.events,
            ..PollOutput::default()
        };
        for ((channel, range), bytes) in plan.segments.iter().zip(data) {
            if bytes.len() != range.len {
                return Err(RttError::PollMismatch(format!(
                    "{} bytes planned at {:#x}, {} given",
                    range.len,
                    range.address,
                    bytes.len()
                )));
            }
            match out.data.last_mut() {
                Some(last) if last.channel == *channel => last.bytes.extend_from_slice(bytes),
                _ => out.data.push(UpData {
                    channel: *channel,
                    bytes: bytes.to_vec(),
                }),
            }
        }
        for (channel, read) in plan.new_read {
            out.writes.push(WordWrite {
                address: self.descriptor_address(Direction::Up, channel) + field::READ,
                value: read,
            });
            self.up[channel].host_offset = read;
        }
        Ok(out)
    }

    /// Runs one poll over `mem`: reads the control block and any waiting data, and writes
    /// the read offsets back.
    pub fn poll<M: MemoryAccess + ?Sized>(&mut self, mem: &mut M) -> Result<PollOutput, RttError> {
        let range = self.control_block_range();
        let mut cb = vec![0u8; range.len];
        mem.read_bytes(range.address, &mut cb)?;
        let plan = self.plan(&cb)?;
        let mut buffers = Vec::with_capacity(plan.segments.len());
        for r in plan.reads() {
            let mut b = vec![0u8; r.len];
            mem.read_bytes(r.address, &mut b)?;
            buffers.push(b);
        }
        let slices: Vec<&[u8]> = buffers.iter().map(Vec::as_slice).collect();
        let out = self.complete(plan, &slices)?;
        for w in &out.writes {
            mem.write_u32(w.address, w.value)?;
        }
        Ok(out)
    }

    /// The range holding a down channel's descriptor; read it before
    /// [`plan_write`](Self::plan_write).
    pub fn down_descriptor_range(&self, channel: usize) -> Result<ReadRange, RttError> {
        self.channel(Direction::Down, channel)?;
        Ok(ReadRange {
            address: self.descriptor_address(Direction::Down, channel),
            len: DESCRIPTOR_LEN,
        })
    }

    /// Works out how to write `data` to a down channel, given a fresh read of its
    /// descriptor. Writes as much as fits; the rest is for a later call.
    pub fn plan_write(
        &self,
        channel: usize,
        descriptor: &[u8],
        data: &[u8],
    ) -> Result<WritePlan, RttError> {
        let c = self.channel(Direction::Down, channel)?;
        if descriptor.len() < DESCRIPTOR_LEN {
            return Err(RttError::PollMismatch(format!(
                "{} descriptor bytes given, {DESCRIPTOR_LEN} needed",
                descriptor.len()
            )));
        }
        let d = Descriptor::parse(descriptor);
        if d.buffer != c.buffer || d.size != c.size {
            return Err(RttError::LayoutChanged {
                address: self.address,
                what: format!("down channel {channel} moved"),
            });
        }
        d.check().map_err(|what| RttError::Invalid {
            address: self.address,
            what: format!("down channel {channel}: {what}"),
        })?;
        let resync = (d.write != c.host_offset).then_some(RttEvent::Resync {
            direction: Direction::Down,
            channel,
            expected: c.host_offset,
            found: d.write,
        });
        let accepted = (d.free() as usize).min(data.len());
        let first = accepted.min((d.size - d.write) as usize);
        let base = u64::from(d.buffer);
        let mut pieces = Vec::new();
        if first > 0 {
            pieces.push(ByteWrite {
                address: base + u64::from(d.write),
                data: data[..first].to_vec(),
            });
        }
        if accepted > first {
            pieces.push(ByteWrite {
                address: base,
                data: data[first..accepted].to_vec(),
            });
        }
        let new_write = ((d.write as usize + accepted) % d.size as usize) as u32;
        Ok(WritePlan {
            data: pieces,
            offset: WordWrite {
                address: self.descriptor_address(Direction::Down, channel) + field::WRITE,
                value: new_write,
            },
            accepted,
            channel,
            new_write,
            resync,
        })
    }

    /// Records that a [`WritePlan`] was carried out. Returns the resync it found, if any.
    pub fn finish_write(&mut self, plan: &WritePlan) -> Option<RttEvent> {
        self.down[plan.channel].host_offset = plan.new_write;
        plan.resync.clone()
    }

    /// Writes as much of `data` to a down channel as fits and returns how many bytes that
    /// was. Never waits for the target.
    pub fn write<M: MemoryAccess + ?Sized>(
        &mut self,
        mem: &mut M,
        channel: usize,
        data: &[u8],
    ) -> Result<usize, RttError> {
        let range = self.down_descriptor_range(channel)?;
        let mut descriptor = [0u8; DESCRIPTOR_LEN];
        mem.read_bytes(range.address, &mut descriptor)?;
        let plan = self.plan_write(channel, &descriptor, data)?;
        for piece in &plan.data {
            write_unaligned(mem, piece.address, &piece.data)?;
        }
        mem.write_u32(plan.offset.address, plan.offset.value)?;
        self.finish_write(&plan);
        Ok(plan.accepted)
    }

    /// Changes an up channel's mode and returns the mode it had. Other flag bits are kept.
    pub fn set_mode<M: MemoryAccess + ?Sized>(
        &mut self,
        mem: &mut M,
        channel: usize,
        mode: Mode,
    ) -> Result<Mode, RttError> {
        self.channel(Direction::Up, channel)?;
        let address = self.descriptor_address(Direction::Up, channel) + field::FLAGS;
        let flags = mem.read_u32(address)?;
        mem.write_u32(address, (flags & !Mode::FLAGS_MASK) | mode.bits())?;
        self.up[channel].mode = mode;
        Ok(Mode::from_flags(flags))
    }

    /// Current fill level of every configured up channel, as `(channel, used, size)`.
    pub fn fill_levels(cb: &ControlBlock) -> Vec<(usize, u32, u32)> {
        cb.up
            .iter()
            .enumerate()
            .filter(|(_, d)| d.is_configured())
            .map(|(i, d)| (i, d.used(), d.size))
            .collect()
    }
}

/// Writes bytes at any alignment through word accesses, reading back the words at either
/// end so the bytes around the range keep their values.
pub fn write_unaligned<M: MemoryAccess + ?Sized>(
    mem: &mut M,
    address: u64,
    data: &[u8],
) -> Result<(), RttError> {
    if data.is_empty() {
        return Ok(());
    }
    let start = address & !3;
    let end = (address + data.len() as u64 + 3) & !3;
    let mut words = vec![0u8; (end - start) as usize];
    let offset = (address - start) as usize;
    if offset != 0 || !data.len().is_multiple_of(4) {
        mem.read_bytes(start, &mut words)?;
    }
    words[offset..offset + data.len()].copy_from_slice(data);
    mem.write_bytes(start, &words)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flat::FlatMemory;

    const CB: u64 = 0x2000_0100;
    const UP0: u32 = 0x2000_1000;
    const DOWN0: u32 = 0x2000_2000;

    fn target(up_size: u32) -> FlatMemory {
        let mut mem = FlatMemory::new(0x2000_0000, 0x4000);
        mem.load(0x2000_3000, b"Terminal\0");
        let up = [
            Descriptor {
                name: 0x2000_3000,
                buffer: UP0,
                size: up_size,
                ..Default::default()
            },
            Descriptor::default(),
        ];
        let down = [Descriptor {
            name: 0x2000_3000,
            buffer: DOWN0,
            size: 16,
            ..Default::default()
        }];
        mem.load(CB, &layout::encode(&up, &down));
        mem
    }

    /// Writes into up channel 0 the way SEGGER_RTT_Write does in skip mode.
    fn target_write(mem: &mut FlatMemory, data: &[u8]) -> bool {
        let desc = CB + 24;
        let size = mem.word(desc + field::SIZE);
        let write = mem.word(desc + field::WRITE);
        let read = mem.word(desc + field::READ);
        let free = (read + size - write - 1) % size;
        if (data.len() as u32) > free {
            return false;
        }
        let mut w = write;
        for &b in data {
            mem.load(u64::from(UP0 + w), &[b]);
            w = (w + 1) % size;
        }
        mem.set_word(desc + field::WRITE, w);
        true
    }

    #[test]
    fn attach_reads_names_and_skips_empty_slots() {
        let mut mem = target(64);
        let rtt = Rtt::attach(&mut mem, CB).unwrap();
        assert_eq!(rtt.up_channels().len(), 2);
        assert_eq!(rtt.up_channels()[0].name.as_deref(), Some("Terminal"));
        assert!(!rtt.up_channels()[1].is_configured());
        assert_eq!(rtt.down_channels()[0].size, 16);
    }

    #[test]
    fn poll_reads_wrapped_data_in_order_and_advances_the_read_offset() {
        let mut mem = target(16);
        let mut rtt = Rtt::attach(&mut mem, CB).unwrap();
        assert!(target_write(&mut mem, b"0123456789"));
        assert_eq!(rtt.poll(&mut mem).unwrap().data[0].bytes, b"0123456789");
        // The next write wraps around the end of the 16-byte ring.
        assert!(target_write(&mut mem, b"abcdefghij"));
        let out = rtt.poll(&mut mem).unwrap();
        assert_eq!(out.data.len(), 1);
        assert_eq!(out.data[0].bytes, b"abcdefghij");
        assert!(out.events.is_empty());
        assert_eq!(mem.word(CB + 24 + field::READ), 4);
        assert!(rtt.poll(&mut mem).unwrap().data.is_empty());
    }

    #[test]
    fn full_buffers_are_reported() {
        let mut mem = target(8);
        let mut rtt = Rtt::attach(&mut mem, CB).unwrap();
        assert!(target_write(&mut mem, b"1234567"));
        assert!(!target_write(&mut mem, b"8"), "a full ring takes no more");
        let out = rtt.poll(&mut mem).unwrap();
        assert_eq!(
            out.events,
            [RttEvent::Full {
                channel: 0,
                mode: Mode::NoBlockSkip,
                used: 7,
                size: 8
            }]
        );
    }

    #[test]
    fn a_reset_between_polls_is_caught_by_the_read_offset() {
        let mut mem = target(64);
        let mut rtt = Rtt::attach(&mut mem, CB).unwrap();
        target_write(&mut mem, b"before reset\n");
        rtt.poll(&mut mem).unwrap();
        // The firmware resets and SEGGER_RTT_Init zeroes the offsets, then logs again.
        mem.set_word(CB + 24 + field::WRITE, 0);
        mem.set_word(CB + 24 + field::READ, 0);
        target_write(&mut mem, b"boot\n");
        let out = rtt.poll(&mut mem).unwrap();
        assert_eq!(out.data[0].bytes, b"boot\n");
        assert_eq!(
            out.events,
            [RttEvent::Resync {
                direction: Direction::Up,
                channel: 0,
                expected: 13,
                found: 0
            }]
        );
    }

    #[test]
    fn layout_changes_and_cleared_ids_are_errors() {
        let mut mem = target(64);
        let mut rtt = Rtt::attach(&mut mem, CB).unwrap();
        mem.set_word(CB + 24 + field::SIZE, 128);
        assert!(matches!(
            rtt.poll(&mut mem),
            Err(RttError::LayoutChanged { .. })
        ));
        mem.load(CB, &[0; 16]);
        let err = rtt.poll(&mut mem).unwrap_err();
        assert!(matches!(err, RttError::NotInitialized { .. }));
        assert!(err.is_transient());
    }

    #[test]
    fn writes_respect_free_space_and_wrap() {
        let mut mem = target(64);
        let mut rtt = Rtt::attach(&mut mem, CB).unwrap();
        let desc = CB + 24 + 2 * 24;
        assert_eq!(rtt.write(&mut mem, 0, b"hello world!!").unwrap(), 13);
        assert_eq!(mem.bytes(u64::from(DOWN0), 13), b"hello world!!");
        assert_eq!(mem.word(desc + field::WRITE), 13);
        // Only two bytes are free until the target reads.
        assert_eq!(rtt.write(&mut mem, 0, b"abcdef").unwrap(), 2);
        mem.set_word(desc + field::READ, 15);
        assert_eq!(rtt.write(&mut mem, 0, b"xyz").unwrap(), 3);
        assert_eq!(mem.bytes(u64::from(DOWN0), 2), b"yz");
        assert_eq!(mem.word(desc + field::WRITE), 2);
        // The bytes next to an unaligned write keep their values.
        assert_eq!(mem.bytes(u64::from(DOWN0) + 2, 2), b"ll");
    }

    #[test]
    fn set_mode_keeps_other_flag_bits() {
        let mut mem = target(64);
        mem.set_word(CB + 24 + field::FLAGS, 0x100);
        let mut rtt = Rtt::attach(&mut mem, CB).unwrap();
        let old = rtt.set_mode(&mut mem, 0, Mode::BlockIfFull).unwrap();
        assert_eq!(old, Mode::NoBlockSkip);
        assert_eq!(mem.word(CB + 24 + field::FLAGS), 0x102);
        assert!(matches!(
            rtt.set_mode(&mut mem, 1, Mode::BlockIfFull),
            Err(RttError::Unconfigured { .. })
        ));
        assert!(matches!(
            rtt.set_mode(&mut mem, 5, Mode::BlockIfFull),
            Err(RttError::NoSuchChannel { available: 2, .. })
        ));
    }

    #[test]
    fn the_sans_io_steps_match_the_blocking_poll() {
        let mut mem = target(16);
        let mut rtt = Rtt::attach(&mut mem, CB).unwrap();
        target_write(&mut mem, b"0123456789");
        rtt.poll(&mut mem).unwrap();
        target_write(&mut mem, b"abcdefghij");

        let range = rtt.control_block_range();
        let cb = mem.bytes(range.address, range.len);
        let plan = rtt.plan(&cb).unwrap();
        let reads: Vec<_> = plan.reads().collect();
        assert_eq!(reads.len(), 2, "the wrapped data takes two ranges");
        let chunks: Vec<Vec<u8>> = reads.iter().map(|r| mem.bytes(r.address, r.len)).collect();
        let slices: Vec<&[u8]> = chunks.iter().map(Vec::as_slice).collect();
        let out = rtt.complete(plan, &slices).unwrap();
        assert_eq!(out.data[0].bytes, b"abcdefghij");
        assert_eq!(out.writes.len(), 1);
    }
}
