//! Batched debug-port and access-port register operations.
//!
//! Each operation is one byte laid out like the SWD request header (bit 0 `APnDP`, bit 1
//! `RnW`, bits 2-3 `A[3:2]`), followed by the 32-bit value for writes. A batch is a 16-bit
//! operation count followed by the operations.
//!
//! The probe runs the operations in order and stops at the first one that is not
//! acknowledged with OK. Its answer, a [`TransferResult`], says how many operations completed,
//! the acknowledge of the last one attempted, and the values read by the completed reads.

use crate::Error;
use crate::codec::{Reader, Writer};

/// Which port an operation addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Port {
    /// The debug port.
    Dp,
    /// The access port currently selected through the debug port's `SELECT` register.
    Ap,
}

/// Direction of an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Access {
    /// Read the register.
    Read,
    /// Write the value to the register.
    Write(u32),
}

/// One register operation in a [`TransferOps`] batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TransferOp {
    /// Debug port or access port.
    pub port: Port,
    /// Register offset within the 16-byte window: `0x0`, `0x4`, `0x8` or `0xC`.
    pub address: u8,
    /// Read, or write with a value.
    pub access: Access,
}

const OP_AP: u8 = 1 << 0;
const OP_READ: u8 = 1 << 1;
const OP_ADDRESS: u8 = 0x0C;

impl TransferOp {
    /// Reads a debug-port register.
    pub const fn dp_read(address: u8) -> Self {
        Self {
            port: Port::Dp,
            address,
            access: Access::Read,
        }
    }

    /// Writes a debug-port register.
    pub const fn dp_write(address: u8, value: u32) -> Self {
        Self {
            port: Port::Dp,
            address,
            access: Access::Write(value),
        }
    }

    /// Reads a register of the selected access port.
    pub const fn ap_read(address: u8) -> Self {
        Self {
            port: Port::Ap,
            address,
            access: Access::Read,
        }
    }

    /// Writes a register of the selected access port.
    pub const fn ap_write(address: u8, value: u32) -> Self {
        Self {
            port: Port::Ap,
            address,
            access: Access::Write(value),
        }
    }

    /// Whether the operation reads a value.
    pub const fn is_read(&self) -> bool {
        matches!(self.access, Access::Read)
    }

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Error> {
        if self.address & !OP_ADDRESS != 0 {
            return Err(Error::InvalidField);
        }
        let mut byte = self.address;
        if self.port == Port::Ap {
            byte |= OP_AP;
        }
        match self.access {
            Access::Read => w.u8(byte | OP_READ),
            Access::Write(value) => {
                w.u8(byte)?;
                w.u32(value)
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        let byte = r.u8()?;
        if byte & !(OP_AP | OP_READ | OP_ADDRESS) != 0 {
            return Err(Error::InvalidField);
        }
        let port = if byte & OP_AP != 0 {
            Port::Ap
        } else {
            Port::Dp
        };
        let access = if byte & OP_READ != 0 {
            Access::Read
        } else {
            Access::Write(r.u32()?)
        };
        Ok(Self {
            port,
            address: byte & OP_ADDRESS,
            access,
        })
    }
}

/// A batch of operations: a slice when building a request, encoded bytes after decoding one.
#[derive(Clone, Copy, Debug)]
pub enum TransferOps<'a> {
    /// Operations held in memory.
    List(&'a [TransferOp]),
    /// Operations as they appear in a received frame, already validated.
    Encoded {
        /// Number of operations.
        count: u16,
        /// The encoded operations.
        bytes: &'a [u8],
    },
}

impl<'a> TransferOps<'a> {
    /// Number of operations.
    pub fn len(&self) -> usize {
        match self {
            TransferOps::List(ops) => ops.len(),
            TransferOps::Encoded { count, .. } => usize::from(*count),
        }
    }

    /// Whether the batch is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Iterates over the operations in order.
    pub fn iter(&self) -> TransferOpIter<'a> {
        match *self {
            TransferOps::List(ops) => TransferOpIter::List(ops.iter()),
            TransferOps::Encoded { count, bytes } => TransferOpIter::Encoded {
                remaining: count,
                bytes,
            },
        }
    }

    /// Number of read operations.
    pub fn read_count(&self) -> usize {
        self.iter().filter(TransferOp::is_read).count()
    }

    pub(crate) fn write(&self, w: &mut Writer<'_>) -> Result<(), Error> {
        let count = u16::try_from(self.len()).map_err(|_| Error::PayloadTooLong)?;
        w.u16(count)?;
        self.iter().try_for_each(|op| op.write(w))
    }

    pub(crate) fn read(r: &mut Reader<'a>) -> Result<Self, Error> {
        let count = r.u16()?;
        let start = r.remaining();
        for _ in 0..count {
            TransferOp::read(r)?;
        }
        let used = start.len() - r.remaining().len();
        Ok(TransferOps::Encoded {
            count,
            bytes: &start[..used],
        })
    }
}

impl PartialEq for TransferOps<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl Eq for TransferOps<'_> {}

/// Iterator over the operations of a [`TransferOps`].
#[derive(Clone, Debug)]
pub enum TransferOpIter<'a> {
    /// Iterating over a slice.
    #[doc(hidden)]
    List(core::slice::Iter<'a, TransferOp>),
    /// Iterating over validated encoded bytes.
    #[doc(hidden)]
    Encoded {
        /// Operations left.
        remaining: u16,
        /// Bytes left.
        bytes: &'a [u8],
    },
}

impl Iterator for TransferOpIter<'_> {
    type Item = TransferOp;

    fn next(&mut self) -> Option<TransferOp> {
        match self {
            TransferOpIter::List(ops) => ops.next().copied(),
            TransferOpIter::Encoded { remaining, bytes } => {
                if *remaining == 0 {
                    return None;
                }
                let mut r = Reader::new(bytes);
                // The bytes were validated when the batch was decoded, so this cannot fail.
                let op = TransferOp::read(&mut r).ok()?;
                *bytes = r.remaining();
                *remaining -= 1;
                Some(op)
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = match self {
            TransferOpIter::List(ops) => ops.len(),
            TransferOpIter::Encoded { remaining, .. } => usize::from(*remaining),
        };
        (n, Some(n))
    }
}

impl ExactSizeIterator for TransferOpIter<'_> {}

/// Acknowledge of an SWD transfer, or the JTAG equivalent mapped onto it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Ack {
    /// The operation completed.
    Ok = 1,
    /// The target was busy; the operation can be retried.
    Wait = 2,
    /// The target reported a fault; sticky error flags must be cleared before retrying.
    Fault = 4,
    /// The target did not drive an acknowledge.
    NoResponse = 7,
    /// Read data failed its parity check.
    ParityError = 8,
}

impl TryFrom<u8> for Ack {
    type Error = Error;

    fn try_from(value: u8) -> Result<Self, Error> {
        Ok(match value {
            1 => Ack::Ok,
            2 => Ack::Wait,
            4 => Ack::Fault,
            7 => Ack::NoResponse,
            8 => Ack::ParityError,
            _ => return Err(Error::InvalidField),
        })
    }
}

/// Values read by a batch: a slice when building a response, encoded bytes after decoding one.
#[derive(Clone, Copy, Debug)]
pub enum ReadValues<'a> {
    /// Values held in memory.
    List(&'a [u32]),
    /// Values as they appear in a received frame: four little-endian bytes each.
    Encoded(&'a [u8]),
}

impl<'a> ReadValues<'a> {
    /// Number of values.
    pub fn len(&self) -> usize {
        match self {
            ReadValues::List(values) => values.len(),
            ReadValues::Encoded(bytes) => bytes.len() / 4,
        }
    }

    /// Whether there are no values.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Iterates over the values in the order they were read.
    pub fn iter(&self) -> ReadValuesIter<'a> {
        match *self {
            ReadValues::List(values) => ReadValuesIter::List(values.iter()),
            ReadValues::Encoded(bytes) => ReadValuesIter::Encoded(bytes.chunks_exact(4)),
        }
    }
}

impl PartialEq for ReadValues<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl Eq for ReadValues<'_> {}

/// Iterator over [`ReadValues`].
#[derive(Clone, Debug)]
pub enum ReadValuesIter<'a> {
    /// Iterating over a slice.
    #[doc(hidden)]
    List(core::slice::Iter<'a, u32>),
    /// Iterating over encoded bytes.
    #[doc(hidden)]
    Encoded(core::slice::ChunksExact<'a, u8>),
}

impl Iterator for ReadValuesIter<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        match self {
            ReadValuesIter::List(values) => values.next().copied(),
            ReadValuesIter::Encoded(chunks) => chunks
                .next()
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            ReadValuesIter::List(values) => values.size_hint(),
            ReadValuesIter::Encoded(chunks) => chunks.size_hint(),
        }
    }
}

impl ExactSizeIterator for ReadValuesIter<'_> {}

/// The probe's answer to a [`TransferOps`] batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransferResult<'a> {
    /// Number of operations that completed with an OK acknowledge.
    pub completed: u16,
    /// Acknowledge of the last operation attempted; [`Ack::Ok`] when all completed.
    pub ack: Ack,
    /// Values of the completed reads, in order.
    pub reads: ReadValues<'a>,
}

impl<'a> TransferResult<'a> {
    pub(crate) fn write(&self, w: &mut Writer<'_>) -> Result<(), Error> {
        let count = u16::try_from(self.reads.len()).map_err(|_| Error::PayloadTooLong)?;
        w.u16(self.completed)?;
        w.u8(self.ack as u8)?;
        w.u16(count)?;
        self.reads.iter().try_for_each(|value| w.u32(value))
    }

    pub(crate) fn read(r: &mut Reader<'a>) -> Result<Self, Error> {
        let completed = r.u16()?;
        let ack = Ack::try_from(r.u8()?)?;
        let count = usize::from(r.u16()?);
        let bytes = r.take(count * 4)?;
        Ok(Self {
            completed,
            ack,
            reads: ReadValues::Encoded(bytes),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(ops: &[TransferOp]) -> ([u8; 64], usize) {
        let mut buf = [0u8; 64];
        let mut w = Writer::new(&mut buf);
        TransferOps::List(ops).write(&mut w).unwrap();
        let n = w.position();
        (buf, n)
    }

    #[test]
    fn op_bytes_follow_the_swd_request_layout() {
        let (buf, n) = encode(&[
            TransferOp::dp_read(0x0),
            TransferOp::ap_read(0xC),
            TransferOp::dp_write(0x8, 0x1122_3344),
            TransferOp::ap_write(0x4, 0xDEAD_BEEF),
        ]);
        assert_eq!(
            &buf[..n],
            &[
                4,
                0,           // count
                0b0000_0010, // DP read 0x0
                0b0000_1111, // AP read 0xC
                0b0000_1000,
                0x44,
                0x33,
                0x22,
                0x11, // DP write 0x8
                0b0000_0101,
                0xEF,
                0xBE,
                0xAD,
                0xDE, // AP write 0x4
            ]
        );
    }

    #[test]
    fn ops_round_trip_and_compare_across_forms() {
        let ops = [
            TransferOp::dp_write(0x8, 0x0000_00F0),
            TransferOp::ap_read(0xC),
            TransferOp::ap_read(0xC),
        ];
        let (buf, n) = encode(&ops);
        let mut r = Reader::new(&buf[..n]);
        let decoded = TransferOps::read(&mut r).unwrap();
        r.finish().unwrap();
        assert_eq!(decoded, TransferOps::List(&ops));
        assert_eq!(decoded.read_count(), 2);
        assert_eq!(decoded.iter().len(), 3);
    }

    #[test]
    fn unaligned_or_reserved_bits_are_rejected() {
        let mut buf = [0u8; 8];
        let mut w = Writer::new(&mut buf);
        let bad = [TransferOp::dp_read(0x2)];
        assert_eq!(
            TransferOps::List(&bad).write(&mut w),
            Err(Error::InvalidField)
        );

        let mut r = Reader::new(&[1, 0, 0b0001_0010]);
        assert_eq!(TransferOps::read(&mut r), Err(Error::InvalidField));
    }

    #[test]
    fn truncated_write_value_is_rejected() {
        let mut r = Reader::new(&[1, 0, 0b0000_1000, 0x01, 0x02]);
        assert_eq!(TransferOps::read(&mut r), Err(Error::Truncated));
    }

    #[test]
    fn result_round_trips() {
        let values = [0x2BA0_1477, 0x2477_0011];
        let result = TransferResult {
            completed: 5,
            ack: Ack::Wait,
            reads: ReadValues::List(&values),
        };
        let mut buf = [0u8; 32];
        let mut w = Writer::new(&mut buf);
        result.write(&mut w).unwrap();
        let n = w.position();
        let mut r = Reader::new(&buf[..n]);
        let decoded = TransferResult::read(&mut r).unwrap();
        r.finish().unwrap();
        assert_eq!(decoded, result);
        assert_eq!(decoded.reads.iter().collect::<Vec<_>>(), values);
    }
}
