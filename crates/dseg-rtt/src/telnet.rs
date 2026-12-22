//! A TCP server compatible with J-Link's RTT telnet port, so existing scripts and viewers
//! keep working.
//!
//! Like J-Link, it serves up channel 0 on port 19021 and sends what clients type to down
//! channel 0, as raw bytes. [`TelnetServer::bind`] can serve any channel on any port, so
//! several servers give every channel its own port. It listens on localhost unless told
//! otherwise.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};

/// J-Link's default RTT telnet port.
pub const JLINK_RTT_PORT: u16 = 19021;

/// Telnet commands a client may send that are not data.
const IAC: u8 = 255;
const SB: u8 = 250;
const SE: u8 = 240;

/// A non-blocking server for one channel. Call [`service`](Self::service) and
/// [`broadcast`](Self::broadcast) from the poll loop.
#[derive(Debug)]
pub struct TelnetServer {
    listener: TcpListener,
    clients: Vec<Client>,
    /// The up channel it serves.
    pub up_channel: usize,
    /// The down channel client input goes to.
    pub down_channel: usize,
}

#[derive(Debug)]
struct Client {
    stream: TcpStream,
    peer: SocketAddr,
    iac: IacState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IacState {
    Data,
    Iac,
    Option,
    Sub,
    SubIac,
}

impl TelnetServer {
    /// Listens on `addr`, serving `up_channel` and sending input to `down_channel`.
    pub fn bind(addr: SocketAddr, up_channel: usize, down_channel: usize) -> std::io::Result<Self> {
        let listener = TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            clients: Vec::new(),
            up_channel,
            down_channel,
        })
    }

    /// The address it listens on.
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Connected clients.
    pub fn clients(&self) -> Vec<SocketAddr> {
        self.clients.iter().map(|c| c.peer).collect()
    }

    /// Accepts new clients and returns what clients sent, with telnet negotiation removed.
    pub fn service(&mut self) -> Vec<u8> {
        loop {
            match self.listener.accept() {
                Ok((stream, peer)) => {
                    if stream.set_nonblocking(true).is_ok() {
                        let _ = stream.set_nodelay(true);
                        self.clients.push(Client {
                            stream,
                            peer,
                            iac: IacState::Data,
                        });
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        let mut input = Vec::new();
        let mut buf = [0u8; 1024];
        self.clients.retain_mut(|c| {
            loop {
                match c.stream.read(&mut buf) {
                    Ok(0) => return false,
                    Ok(n) => strip_telnet(&mut c.iac, &buf[..n], &mut input),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => return true,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => return false,
                }
            }
        });
        input
    }

    /// Sends bytes to every client. Clients that cannot keep up or have gone are dropped.
    pub fn broadcast(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        self.clients.retain_mut(|c| {
            let mut sent = 0;
            let mut spins = 0;
            while sent < data.len() {
                match c.stream.write(&data[sent..]) {
                    Ok(0) => return false,
                    Ok(n) => sent += n,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        // A full socket buffer for this long means the client stopped reading.
                        spins += 1;
                        if spins > 200 {
                            return false;
                        }
                        std::thread::sleep(std::time::Duration::from_micros(500));
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    Err(_) => return false,
                }
            }
            true
        });
    }
}

fn strip_telnet(state: &mut IacState, bytes: &[u8], out: &mut Vec<u8>) {
    for &b in bytes {
        *state = match (*state, b) {
            (IacState::Data, IAC) => IacState::Iac,
            (IacState::Data, _) => {
                out.push(b);
                IacState::Data
            }
            (IacState::Iac, IAC) => {
                out.push(IAC);
                IacState::Data
            }
            (IacState::Iac, SB) => IacState::Sub,
            (IacState::Iac, 251..=254) => IacState::Option,
            (IacState::Iac, _) | (IacState::Option, _) => IacState::Data,
            (IacState::Sub, IAC) => IacState::SubIac,
            (IacState::Sub, _) => IacState::Sub,
            (IacState::SubIac, SE) => IacState::Data,
            (IacState::SubIac, _) => IacState::Sub,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn negotiation_is_removed_from_input() {
        let mut state = IacState::Data;
        let mut out = Vec::new();
        strip_telnet(
            &mut state,
            &[
                IAC, 253, 1, b'h', b'i', IAC, SB, 24, 1, IAC, SE, IAC, IAC, b'\n',
            ],
            &mut out,
        );
        assert_eq!(out, [b'h', b'i', IAC, b'\n']);
    }

    #[test]
    fn clients_receive_output_and_send_input() {
        let mut server = TelnetServer::bind("127.0.0.1:0".parse().unwrap(), 0, 0).unwrap();
        let addr = server.local_addr().unwrap();
        let mut client = TcpStream::connect(addr).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while server.clients().is_empty() && Instant::now() < deadline {
            server.service();
        }
        assert_eq!(server.clients().len(), 1);
        server.broadcast(b"hello\r\n");
        let mut buf = [0u8; 7];
        client.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"hello\r\n");
        client.write_all(b"status\n").unwrap();
        let mut input = Vec::new();
        while input.len() < 7 && Instant::now() < deadline {
            input.extend(server.service());
        }
        assert_eq!(input, b"status\n");
        drop(client);
        while !server.clients().is_empty() && Instant::now() < deadline {
            server.service();
        }
        assert!(server.clients().is_empty());
    }
}
