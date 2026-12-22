//! The remote serial protocol's framing: `$payload#checksum` packets, `+` and `-`
//! acknowledgements, the interrupt byte, and the escaping of binary data.

/// Something GDB sent, as the decoder sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Incoming {
    /// A packet with a good checksum. Its payload has binary escapes undone.
    Packet(Vec<u8>),
    /// A packet whose checksum did not match.
    Corrupt,
    /// The interrupt byte, 0x03: GDB asks the running target to stop.
    Interrupt,
    /// A request to send the last packet again.
    Nack,
}

/// Splits the byte stream from GDB into packets and control bytes.
#[derive(Debug, Default)]
pub(crate) struct Decoder {
    state: State,
    payload: Vec<u8>,
    sum: u8,
    checksum: [u8; 2],
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Between packets.
    #[default]
    Idle,
    /// Inside `$...`.
    Payload,
    /// After `#`, with this many checksum digits read.
    Checksum(usize),
}

/// The longest payload accepted; GDB is told a smaller packet size, so only a broken peer
/// sends more.
const MAX_PAYLOAD: usize = 1 << 20;

impl Decoder {
    /// Feeds bytes from the connection and returns what they complete, in order.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Incoming> {
        let mut out = Vec::new();
        for &b in bytes {
            match self.state {
                State::Idle => match b {
                    b'$' => {
                        self.state = State::Payload;
                        self.payload.clear();
                        self.sum = 0;
                    }
                    0x03 => out.push(Incoming::Interrupt),
                    b'-' => out.push(Incoming::Nack),
                    // `+` acknowledges a packet sent over a reliable stream: nothing to do.
                    _ => {}
                },
                State::Payload => match b {
                    b'#' => self.state = State::Checksum(0),
                    _ if self.payload.len() >= MAX_PAYLOAD => {
                        self.state = State::Idle;
                        out.push(Incoming::Corrupt);
                    }
                    _ => {
                        self.sum = self.sum.wrapping_add(b);
                        self.payload.push(b);
                    }
                },
                State::Checksum(n) => {
                    self.checksum[n] = b;
                    if n == 0 {
                        self.state = State::Checksum(1);
                        continue;
                    }
                    self.state = State::Idle;
                    let given = std::str::from_utf8(&self.checksum)
                        .ok()
                        .and_then(|s| u8::from_str_radix(s, 16).ok());
                    out.push(if given == Some(self.sum) {
                        Incoming::Packet(unescape(&self.payload))
                    } else {
                        Incoming::Corrupt
                    });
                }
            }
        }
        out
    }
}

/// Undoes the binary escapes: `}` followed by a byte XOR 0x20. GDB uses `}` only as an
/// escape, so whole payloads can be unescaped whatever they hold.
fn unescape(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut escaped = false;
    for &b in raw {
        if escaped {
            out.push(b ^ 0x20);
            escaped = false;
        } else if b == b'}' {
            escaped = true;
        } else {
            out.push(b);
        }
    }
    out
}

/// A complete packet carrying `payload`, with `$`, `#`, `}` and `*` escaped so that binary
/// payloads, such as XML documents, arrive intact.
pub(crate) fn frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 4);
    out.push(b'$');
    let mut sum = 0u8;
    for &b in payload {
        if matches!(b, b'$' | b'#' | b'}' | b'*') {
            out.push(b'}');
            out.push(b ^ 0x20);
            sum = sum.wrapping_add(b'}').wrapping_add(b ^ 0x20);
        } else {
            out.push(b);
            sum = sum.wrapping_add(b);
        }
    }
    out.extend_from_slice(format!("#{sum:02x}").as_bytes());
    out
}

/// Bytes as lowercase hex.
pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Hex text as bytes; `None` when it is not hex or has an odd length.
pub(crate) fn unhex(text: &[u8]) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    text.chunks(2)
        .map(|pair| {
            let s = std::str::from_utf8(pair).ok()?;
            u8::from_str_radix(s, 16).ok()
        })
        .collect()
}

/// A hex number, as GDB writes addresses and lengths.
pub(crate) fn number(text: &[u8]) -> Option<u64> {
    let s = std::str::from_utf8(text).ok()?;
    if s.is_empty() {
        return None;
    }
    u64::from_str_radix(s, 16).ok()
}

/// `addr,length`, as `m`, `M`, `X` and `qXfer` carry them.
pub(crate) fn address_length(text: &[u8]) -> Option<(u64, u64)> {
    let comma = text.iter().position(|&b| b == b',')?;
    Some((number(&text[..comma])?, number(&text[comma + 1..])?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_and_control_bytes_are_split() {
        let mut d = Decoder::default();
        let mut stream = b"+".to_vec();
        stream.extend(frame(b"qSupported:multiprocess+"));
        stream.push(0x03);
        stream.extend(b"-");
        assert_eq!(
            d.push(&stream),
            vec![
                Incoming::Packet(b"qSupported:multiprocess+".to_vec()),
                Incoming::Interrupt,
                Incoming::Nack,
            ]
        );
    }

    #[test]
    fn a_packet_split_across_reads_is_reassembled() {
        let mut d = Decoder::default();
        let whole = frame(b"m8000000,40");
        let (a, b) = whole.split_at(5);
        assert!(d.push(a).is_empty());
        assert_eq!(d.push(b), vec![Incoming::Packet(b"m8000000,40".to_vec())]);
    }

    #[test]
    fn a_bad_checksum_is_reported() {
        let mut d = Decoder::default();
        assert_eq!(d.push(b"$g#00"), vec![Incoming::Corrupt]);
        assert_eq!(d.push(b"$g#67"), vec![Incoming::Packet(b"g".to_vec())]);
    }

    #[test]
    fn binary_data_survives_escaping() {
        let data: Vec<u8> = (0..=255).collect();
        let mut payload = b"X20000000,100:".to_vec();
        payload.extend(&data);
        let mut d = Decoder::default();
        let got = d.push(&frame(&payload));
        assert_eq!(got, vec![Incoming::Packet(payload)]);
    }

    #[test]
    fn known_checksums_match_gdb() {
        assert_eq!(frame(b"OK"), b"$OK#9a");
        assert_eq!(frame(b""), b"$#00");
        assert_eq!(frame(b"S05"), b"$S05#b8");
    }

    #[test]
    fn numbers_parse_as_hex() {
        assert_eq!(address_length(b"8000000,40"), Some((0x0800_0000, 0x40)));
        assert_eq!(number(b""), None);
        assert_eq!(unhex(b"0aFF"), Some(vec![0x0a, 0xff]));
        assert_eq!(unhex(b"0"), None);
        assert_eq!(hex(&[0xde, 0xad]), "dead");
    }
}
