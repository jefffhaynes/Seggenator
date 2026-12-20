//! Simulated firmware that talks RTT, for tests, demos and developing tools without a
//! board.
//!
//! [`DemoFirmware`] behaves like SEGGER's RTT implementation running on a motor
//! controller: it sets up a control block in RAM (ID last, as SEGGER does), logs to an up
//! channel in several styles, streams COBS-framed CBOR telemetry on a second one, and runs
//! a small shell on a down channel. In the demo scenario its I2C bus starts failing after
//! eight seconds and it hard-faults and resets after twelve, which is the kind of story
//! the summaries and queries are for.
//!
//! It writes target RAM through [`TargetRam`], implemented for [`FlatMemory`] and for the
//! core simulator's [`SimTarget`], so it can run under a probe engine session.

use std::collections::VecDeque;

use dbg_core::sim::SimTarget;

use crate::decode::binary::cobs_encode;
use crate::flat::FlatMemory;
use crate::layout::{self, Descriptor, Mode, field};
use crate::locate::MemRegion;

/// Direct access to simulated target RAM, the way firmware sees it.
pub trait TargetRam {
    /// Reads bytes.
    fn peek(&mut self, address: u32, len: usize) -> Vec<u8>;
    /// Writes bytes.
    fn poke(&mut self, address: u32, data: &[u8]);

    /// Reads a little-endian word.
    fn peek_u32(&mut self, address: u32) -> u32 {
        let b = self.peek(address, 4);
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }

    /// Writes a little-endian word.
    fn poke_u32(&mut self, address: u32, value: u32) {
        self.poke(address, &value.to_le_bytes());
    }
}

impl TargetRam for FlatMemory {
    fn peek(&mut self, address: u32, len: usize) -> Vec<u8> {
        self.bytes(u64::from(address), len)
    }
    fn poke(&mut self, address: u32, data: &[u8]) {
        self.load(u64::from(address), data);
    }
}

impl TargetRam for SimTarget {
    fn peek(&mut self, address: u32, len: usize) -> Vec<u8> {
        self.peek_bytes(address, len)
    }
    fn poke(&mut self, address: u32, data: &[u8]) {
        self.poke_bytes(address, data);
    }
}

/// Start of the simulated RAM.
pub const RAM_START: u32 = 0x2000_0000;
/// Size of the simulated RAM.
pub const RAM_SIZE: u32 = 0x1_0000;
/// Where the control block sits.
pub const CONTROL_BLOCK: u32 = 0x2000_0400;
const NAMES: u32 = 0x2000_0200;
const UP: [(u32, u32, &str); 2] = [
    (0x2000_1000, 1024, "Terminal"),
    (0x2000_1400, 512, "Telemetry-CBOR"),
];
const DOWN: [(u32, u32, &str); 1] = [(0x2000_1800, 64, "Terminal")];

/// The simulated RAM region, for scanning.
pub fn ram() -> MemRegion {
    MemRegion::new(u64::from(RAM_START), u64::from(RAM_SIZE))
}

/// What the demo firmware does over time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scenario {
    /// Normal logging, forever.
    Steady,
    /// Normal logging; I2C errors from 8 s; a hard fault and reset at 12 s; repeat.
    Demo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Task {
    Telemetry,
    Cbor,
    Heartbeat,
    Warning,
    I2cError,
    Fault,
    ResetNow,
    Shell,
}

/// Simulated firmware. See the [module docs](self).
#[derive(Debug)]
pub struct DemoFirmware {
    scenario: Scenario,
    rng: u64,
    /// Simulation time of the last `run_until`, microseconds.
    now: u64,
    /// Firmware time since boot, microseconds; stops while a blocking write waits.
    uptime: u64,
    booted: bool,
    held_until: Option<u64>,
    boots: u32,
    next: Vec<(Task, u64)>,
    pending: Vec<VecDeque<u8>>,
    shell: Vec<u8>,
    fault_message: String,
    rpm_target: f64,
    rpm: f64,
    temp: f64,
    retry: u32,
    /// Writes dropped because an up buffer was full, per up channel.
    pub dropped: [u64; 2],
    /// Bytes written to each up channel.
    pub written: [u64; 2],
    /// Commands the shell received.
    pub commands: Vec<String>,
}

fn period(task: Task) -> u64 {
    match task {
        Task::Telemetry => 100_000,
        Task::Cbor => 50_000,
        Task::Heartbeat => 1_000_000,
        Task::Warning => 3_700_000,
        Task::I2cError => 25_000,
        Task::Fault => 12_000_000,
        Task::ResetNow => u64::MAX / 4,
        Task::Shell => 10_000,
    }
}

impl DemoFirmware {
    /// Firmware for `scenario`, with random numbers from `seed`.
    pub fn new(scenario: Scenario, seed: u64) -> Self {
        Self {
            scenario,
            rng: seed | 1,
            now: 0,
            uptime: 0,
            booted: false,
            held_until: Some(0),
            boots: 0,
            next: Vec::new(),
            pending: vec![VecDeque::new(), VecDeque::new()],
            shell: Vec::new(),
            fault_message: "UsageFault DIVBYZERO in pid_update (pid.c:88)".to_owned(),
            rpm_target: 1200.0,
            rpm: 0.0,
            temp: 31.0,
            retry: 0,
            dropped: [0; 2],
            written: [0; 2],
            commands: Vec::new(),
        }
    }

    /// Changes what the hard fault message says after "HardFault: ", such as
    /// "UsageFault DIVBYZERO in ratio (util.c:8)", to match the firmware a simulated
    /// target pretends to run.
    pub fn with_fault_message(mut self, message: &str) -> Self {
        message.clone_into(&mut self.fault_message);
        self
    }

    /// Times the firmware has booted.
    pub fn boots(&self) -> u32 {
        self.boots
    }

    /// Firmware time since the last boot, in microseconds.
    pub fn uptime_us(&self) -> u64 {
        self.uptime
    }

    fn random(&mut self) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Whether the firmware is in its fault handler: it has hard-faulted and the
    /// watchdog has not reset it yet.
    pub fn in_fault(&self) -> bool {
        self.next.iter().any(|e| e.0 == Task::ResetNow)
    }

    /// Makes the firmware fault and reset on its next step, as if told to by the shell.
    pub fn fault_now(&mut self) {
        if let Some(e) = self.next.iter_mut().find(|e| e.0 == Task::Fault) {
            e.1 = self.uptime;
        } else {
            self.next.push((Task::Fault, self.uptime));
        }
    }

    /// Runs the firmware up to simulation time `t_us`.
    pub fn run_until<R: TargetRam + ?Sized>(&mut self, ram: &mut R, t_us: u64) {
        while self.now < t_us {
            if let Some(until) = self.held_until {
                if t_us < until {
                    self.now = t_us;
                    return;
                }
                self.now = self.now.max(until);
                self.boot(ram);
                continue;
            }
            // A blocking write that still waits stalls the firmware.
            if !self.flush_pending(ram) {
                self.now = t_us;
                return;
            }
            let Some((i, at)) = self
                .next
                .iter()
                .enumerate()
                .map(|(i, e)| (i, e.1))
                .min_by_key(|e| e.1)
            else {
                self.now = t_us;
                return;
            };
            let target_uptime = self.uptime + (t_us - self.now);
            if at > target_uptime {
                self.now = t_us;
                self.uptime = target_uptime;
                return;
            }
            self.now += at.saturating_sub(self.uptime);
            self.uptime = at;
            let task = self.next[i].0;
            self.next[i].1 += period(task);
            self.run_task(ram, task);
        }
    }

    fn boot<R: TargetRam + ?Sized>(&mut self, ram: &mut R) {
        self.held_until = None;
        self.booted = true;
        self.boots += 1;
        self.uptime = 0;
        self.rpm = 0.0;
        self.retry = 0;
        self.pending.iter_mut().for_each(VecDeque::clear);
        self.shell.clear();
        // Startup code zeroes .bss, which holds the control block and the buffers.
        ram.poke(CONTROL_BLOCK, &[0; 24 + 3 * 24]);
        // SEGGER_RTT_Init fills in the descriptors, then writes the ID last.
        let mut name_at = NAMES;
        let mut descriptor = |(buffer, size, name): (u32, u32, &str), ram: &mut R| {
            let mut n = name.as_bytes().to_vec();
            n.push(0);
            ram.poke(name_at, &n);
            let d = Descriptor {
                name: name_at,
                buffer,
                size,
                ..Descriptor::default()
            };
            name_at += 32;
            d
        };
        let up: Vec<_> = UP.iter().map(|u| descriptor(*u, ram)).collect();
        let down: Vec<_> = DOWN.iter().map(|d| descriptor(*d, ram)).collect();
        let bytes = layout::encode(&up, &down);
        ram.poke(CONTROL_BLOCK + 16, &bytes[16..]);
        ram.poke(CONTROL_BLOCK, &bytes[..16]);
        self.next = vec![
            (Task::Telemetry, 100_000),
            (Task::Cbor, 50_000),
            (Task::Heartbeat, 1_000_000),
            (Task::Warning, 3_700_000),
            (Task::Shell, 10_000),
        ];
        if self.scenario == Scenario::Demo {
            self.next.push((Task::I2cError, 8_000_000));
            self.next.push((Task::Fault, 12_000_000));
        }
        let boots = self.boots;
        self.print(
            ram,
            &format!("\x1b[1;32mSeggenator demo firmware v1.4.2 (boot {boots})\x1b[0m\n"),
        );
        self.print(
            ram,
            "[00:00:00.000,000] <inf> main: clocks: SYSCLK=168 MHz, HCLK=168 MHz\n",
        );
        self.print(ram, "[00:00:00.002,000] <inf> i2c1: bus ready at 400 kHz\n");
        self.print(ram, "[00:00:00.003,000] <inf> motor: controller ready\n");
        self.print(ram, "Type 'help' on down channel 0 for commands.\n");
    }

    fn stamp(&self) -> String {
        let us = self.uptime;
        format!(
            "[{:02}:{:02}:{:02}.{:03},{:03}]",
            us / 3_600_000_000,
            us / 60_000_000 % 60,
            us / 1_000_000 % 60,
            us / 1000 % 1000,
            us % 1000
        )
    }

    fn run_task<R: TargetRam + ?Sized>(&mut self, ram: &mut R, task: Task) {
        match task {
            Task::Telemetry => {
                self.rpm += (self.rpm_target - self.rpm) * 0.2 + (self.random() - 0.5) * 8.0;
                self.temp +=
                    (self.rpm / 40.0 + 6.0 - self.temp) * 0.01 + (self.random() - 0.5) * 0.1;
                let current = self.rpm / 2800.0 + self.random() * 0.02;
                let line = format!(
                    "{} <dbg> motor: rpm={:.0} current={current:.2} temp={:.1}\n",
                    self.stamp(),
                    self.rpm,
                    self.temp
                );
                self.print(ram, &line);
            }
            Task::Cbor => {
                let vbus = 12.0 + (self.random() - 0.5) * 0.2;
                let frame = cbor_map(&[
                    ("t", CborValue::Uint(self.uptime / 1000)),
                    ("rpm", CborValue::Uint(self.rpm.max(0.0) as u64)),
                    ("temp", CborValue::Float(self.temp)),
                    ("vbus", CborValue::Float(vbus)),
                ]);
                let mut bytes = cobs_encode(&frame);
                bytes.push(0);
                self.write_up(ram, 1, &bytes);
            }
            Task::Heartbeat => {
                let line = format!(
                    "{} <inf> main: heartbeat uptime={}s free_heap={}\n",
                    self.stamp(),
                    self.uptime / 1_000_000,
                    23_000 + (self.random() * 900.0) as u32
                );
                self.print(ram, &line);
            }
            Task::Warning => {
                let line = format!(
                    "{} <wrn> net: DHCP lease renewal slow ({} ms)\n",
                    self.stamp(),
                    400 + (self.random() * 300.0) as u32
                );
                self.print(ram, &line);
            }
            Task::I2cError => {
                if self.retry == 0 {
                    // SEGGER_RTT_TerminalOut: a red line on virtual terminal 1.
                    self.print(
                        ram,
                        "\u{FF}1\x1b[1;31mERROR: temperature sensor lost\x1b[0m\n\u{FF}0",
                    );
                }
                self.retry += 1;
                let line = format!(
                    "{} <err> i2c1: timeout on addr 0x48, retry {}\n",
                    self.stamp(),
                    self.retry
                );
                self.print(ram, &line);
            }
            Task::Fault => {
                let line = format!(
                    "\x1b[1;31m*** HardFault: {} ***\x1b[0m\n",
                    self.fault_message
                );
                self.print(ram, &line);
                // The fault handler spins for 20 ms, then a watchdog resets the chip.
                self.next = vec![(Task::ResetNow, self.uptime + 20_000)];
            }
            Task::ResetNow => {
                self.booted = false;
                self.held_until = Some(self.now + 50_000);
                // The reset clears RAM before the next boot writes the block again.
                ram.poke(CONTROL_BLOCK, &[0; 24 + 3 * 24]);
            }
            Task::Shell => self.shell_step(ram),
        }
    }

    fn shell_step<R: TargetRam + ?Sized>(&mut self, ram: &mut R) {
        let desc = CONTROL_BLOCK + 24 + 2 * 24;
        let size = ram.peek_u32(desc + field::SIZE as u32);
        let write = ram.peek_u32(desc + field::WRITE as u32);
        let mut read = ram.peek_u32(desc + field::READ as u32);
        if size == 0 || write >= size || read >= size {
            return;
        }
        let buffer = ram.peek_u32(desc + field::BUFFER as u32);
        while read != write {
            let b = ram.peek(buffer + read, 1)[0];
            read = (read + 1) % size;
            if b == b'\n' || b == b'\r' {
                if !self.shell.is_empty() {
                    let cmd =
                        String::from_utf8_lossy(&std::mem::take(&mut self.shell)).into_owned();
                    ram.poke_u32(desc + field::READ as u32, read);
                    self.command(ram, cmd.trim());
                }
            } else {
                self.shell.push(b);
            }
        }
        ram.poke_u32(desc + field::READ as u32, read);
    }

    fn command<R: TargetRam + ?Sized>(&mut self, ram: &mut R, cmd: &str) {
        self.commands.push(cmd.to_owned());
        let mut words = cmd.split_whitespace();
        let reply = match (words.next(), words.next()) {
            (Some("help"), _) => "commands: help, status, rpm <n>, fault, reset".to_owned(),
            (Some("status"), _) => format!(
                "uptime={}s rpm={:.0} target={:.0} temp={:.1}",
                self.uptime / 1_000_000,
                self.rpm,
                self.rpm_target,
                self.temp
            ),
            (Some("rpm"), Some(n)) => match n.parse::<f64>() {
                Ok(v) if (0.0..=6000.0).contains(&v) => {
                    self.rpm_target = v;
                    format!("rpm target set to {v:.0}")
                }
                _ => "rpm takes a number from 0 to 6000".to_owned(),
            },
            (Some("fault"), _) => {
                self.fault_now();
                "faulting on purpose".to_owned()
            }
            (Some("reset"), _) => {
                self.print(ram, "> resetting\n");
                self.booted = false;
                self.held_until = Some(self.now + 20_000);
                ram.poke(CONTROL_BLOCK, &[0; 24 + 3 * 24]);
                return;
            }
            _ => format!("unknown command '{cmd}'; try help"),
        };
        self.print(ram, &format!("> {reply}\n"));
    }

    fn print<R: TargetRam + ?Sized>(&mut self, ram: &mut R, text: &str) {
        // Text is built from chars so the 0xFF terminal escape survives as one byte.
        let bytes: Vec<u8> = text
            .chars()
            .flat_map(|c| {
                if c == '\u{FF}' {
                    vec![0xFF]
                } else {
                    let mut b = [0; 4];
                    c.encode_utf8(&mut b).as_bytes().to_vec()
                }
            })
            .collect();
        self.write_up(ram, 0, &bytes);
    }

    fn write_up<R: TargetRam + ?Sized>(&mut self, ram: &mut R, channel: usize, data: &[u8]) {
        if !self.booted {
            return;
        }
        if !self.pending[channel].is_empty() {
            self.pending[channel].extend(data);
            return;
        }
        let desc = CONTROL_BLOCK + 24 + 24 * channel as u32;
        let flags = ram.peek_u32(desc + field::FLAGS as u32);
        let free = self.free(ram, channel);
        let n = match Mode::from_flags(flags) {
            Mode::NoBlockSkip if data.len() > free => {
                self.dropped[channel] += 1;
                return;
            }
            Mode::NoBlockTrim => data.len().min(free),
            Mode::BlockIfFull if data.len() > free => {
                self.pending[channel].extend(&data[free..]);
                free
            }
            _ => data.len(),
        };
        if n < data.len() && Mode::from_flags(flags) == Mode::NoBlockTrim {
            self.dropped[channel] += 1;
        }
        self.put(ram, channel, &data[..n]);
    }

    fn free<R: TargetRam + ?Sized>(&mut self, ram: &mut R, channel: usize) -> usize {
        let desc = CONTROL_BLOCK + 24 + 24 * channel as u32;
        let d = Descriptor::parse(&ram.peek(desc, 24));
        d.free() as usize
    }

    fn put<R: TargetRam + ?Sized>(&mut self, ram: &mut R, channel: usize, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let desc = CONTROL_BLOCK + 24 + 24 * channel as u32;
        let d = Descriptor::parse(&ram.peek(desc, 24));
        let first = data.len().min((d.size - d.write) as usize);
        ram.poke(d.buffer + d.write, &data[..first]);
        if first < data.len() {
            ram.poke(d.buffer, &data[first..]);
        }
        let write = (d.write + data.len() as u32) % d.size;
        ram.poke_u32(desc + field::WRITE as u32, write);
        self.written[channel] += data.len() as u64;
    }

    /// Moves waiting bytes of blocking writes into their buffers; true when none wait.
    fn flush_pending<R: TargetRam + ?Sized>(&mut self, ram: &mut R) -> bool {
        for channel in 0..self.pending.len() {
            if self.pending[channel].is_empty() {
                continue;
            }
            let free = self.free(ram, channel);
            let n = free.min(self.pending[channel].len());
            let chunk: Vec<u8> = self.pending[channel].drain(..n).collect();
            self.put(ram, channel, &chunk);
        }
        self.pending.iter().all(VecDeque::is_empty)
    }
}

enum CborValue {
    Uint(u64),
    Float(f64),
}

fn cbor_head(major: u8, n: u64, out: &mut Vec<u8>) {
    let m = major << 5;
    match n {
        0..=23 => out.push(m | n as u8),
        24..=0xFF => out.extend([m | 24, n as u8]),
        0x100..=0xFFFF => {
            out.push(m | 25);
            out.extend((n as u16).to_be_bytes());
        }
        0x1_0000..=0xFFFF_FFFF => {
            out.push(m | 26);
            out.extend((n as u32).to_be_bytes());
        }
        _ => {
            out.push(m | 27);
            out.extend(n.to_be_bytes());
        }
    }
}

fn cbor_map(entries: &[(&str, CborValue)]) -> Vec<u8> {
    let mut out = Vec::new();
    cbor_head(5, entries.len() as u64, &mut out);
    for (k, v) in entries {
        cbor_head(3, k.len() as u64, &mut out);
        out.extend(k.as_bytes());
        match v {
            CborValue::Uint(n) => cbor_head(0, *n, &mut out),
            CborValue::Float(f) => {
                out.push(0xFA);
                out.extend((*f as f32).to_be_bytes());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rtt;

    fn target() -> FlatMemory {
        FlatMemory::new(u64::from(RAM_START), RAM_SIZE as usize)
    }

    #[test]
    fn boots_with_a_valid_control_block() {
        let mut ram = target();
        let mut fw = DemoFirmware::new(Scenario::Steady, 1);
        fw.run_until(&mut ram, 1);
        let rtt = Rtt::attach(&mut ram, u64::from(CONTROL_BLOCK)).unwrap();
        let names: Vec<_> = rtt
            .up_channels()
            .iter()
            .map(|c| c.name.clone().unwrap())
            .collect();
        assert_eq!(names, ["Terminal", "Telemetry-CBOR"]);
        assert!(fw.written[0] > 100);
    }

    #[test]
    fn skip_mode_drops_when_nobody_reads() {
        let mut ram = target();
        let mut fw = DemoFirmware::new(Scenario::Steady, 1);
        fw.run_until(&mut ram, 5_000_000);
        assert!(fw.dropped[0] > 0 && fw.dropped[1] > 0);
    }

    #[test]
    fn the_demo_faults_and_boots_again() {
        let mut ram = target();
        let mut fw = DemoFirmware::new(Scenario::Demo, 1);
        fw.run_until(&mut ram, 12_010_000);
        assert!(
            layout::has_id(&ram.bytes(u64::from(CONTROL_BLOCK), 16)),
            "still in the handler"
        );
        fw.run_until(&mut ram, 12_030_000);
        assert_eq!(fw.boots(), 1);
        assert!(!layout::has_id(&ram.bytes(u64::from(CONTROL_BLOCK), 16)));
        fw.run_until(&mut ram, 12_100_000);
        assert_eq!(fw.boots(), 2);
        assert!(layout::has_id(&ram.bytes(u64::from(CONTROL_BLOCK), 16)));
    }

    #[test]
    fn cbor_frames_decode() {
        let frame = cbor_map(&[
            ("t", CborValue::Uint(1500)),
            ("temp", CborValue::Float(36.5)),
        ]);
        let v = crate::decode::cbor::decode(&frame).unwrap();
        assert_eq!(v["t"], 1500);
        assert_eq!(v["temp"], 36.5);
    }
}
