//! `core.*`: run control, registers, call stacks and run-until.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::handle::SessionHandle;
use crate::method::method;
use crate::reply::{Reply, ResourceRef};
use crate::state::Location;
use crate::values::{Addr, RegValue};

use super::fault::FaultBrief;
use super::rtt::RttLine;

/// Halt a core. Does nothing if it is already halted. The answer's state block says where
/// it stopped.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CoreHalt {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Core index from chip.info. Defaults to 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<u8>,
}

/// Result of a halt.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Halted {
    /// Whether the core was running before the call.
    pub was_running: bool,
}

method!(CoreHalt => "core.halt", Control, Reply<Halted>, "Halt a core.", idempotent = true);

/// Resume a halted core, or let go of a target held in reset by core.reset. To run until
/// something happens and find out what, use core.run_until instead: it resumes and waits in
/// one call.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CoreResume {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Core index from chip.info. Defaults to 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<u8>,
}

/// Result of a resume.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Resumed {
    /// Whether the core was halted before the call.
    pub was_halted: bool,
}

method!(CoreResume => "core.resume", Control, Reply<Resumed>, "Resume a halted core.", idempotent = true);

/// Step a halted core: one machine instruction, or one source line over, into or out of
/// calls. Source-level steps need a firmware image with line information.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CoreStep {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Core index from chip.info. Defaults to 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<u8>,
    /// What one step is.
    #[serde(default)]
    pub mode: StepMode,
    /// How many steps, 1 to 1000.
    #[serde(default = "one")]
    pub count: u32,
}

fn one() -> u32 {
    1
}

/// What one step is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StepMode {
    /// One source line, stepping over calls.
    #[default]
    Over,
    /// One source line, stepping into calls.
    Into,
    /// Run until the current function returns.
    Out,
    /// One machine instruction.
    Instruction,
}

/// Result of a step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Stepped {
    /// Where the core was before.
    pub from: Location,
    /// Where it is now.
    pub to: Location,
    /// Steps taken. Fewer than asked when a breakpoint or fault stopped it first.
    pub steps: u32,
}

method!(CoreStep => "core.step", Control, Reply<Stepped>, "Step by instruction or source line.");

/// Reset the target. "run" resets and lets it run, "halt" resets and halts at the reset
/// vector before any code runs, "hold" keeps it in reset until the next reset or resume.
///
/// A chip that a reset would lock out of debug (the STM32N6, whose programs run from RAM)
/// is not reset: core 0 is started again from a program's vector table in RAM, as a reset
/// into it would, and "hold" is refused. The answer's `restarted_from` says so.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CoreReset {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// What happens after the reset.
    #[serde(default)]
    pub mode: ResetMode,
    /// For chips that are started again instead of reset: the vector table of the program
    /// to start. Left out, or holding no valid table, the table `VTOR` points at is used
    /// when it lies in RAM, else that of the program flash.program last loaded into RAM.
    /// Other chips ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vector_table: Option<Addr>,
}

/// What core.reset does after resetting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResetMode {
    /// Reset and run.
    #[default]
    Run,
    /// Reset and halt at the reset vector.
    Halt,
    /// Hold in reset, until the next core.reset or core.resume.
    Hold,
}

/// Result of a reset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ResetDone {
    /// What was done.
    pub mode: ResetMode,
    /// Set when the chip was not reset, because a reset would lock it out of debug, and
    /// core 0 was started again from the vector table at this address instead. Memory and
    /// peripherals other than SysTick and the interrupt controller keep their state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restarted_from: Option<Addr>,
}

method!(CoreReset => "core.reset", Control, Reply<ResetDone>, "Reset and run, halt at the reset vector, or hold.");

/// Read core registers of a halted core. Values are hex; PC and LR also come as function
/// and line.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CoreRegisters {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Core index from chip.info. Defaults to 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<u8>,
    /// Registers to read, such as ["r0", "sp", "pc", "xpsr", "msp", "psp", "s0"]. Left out:
    /// r0 to r12, sp, lr, pc, xpsr, msp and psp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub names: Option<Vec<String>>,
}

/// Register values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Registers {
    /// Registers in the order asked.
    pub registers: Vec<Register>,
}

/// One register.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Register {
    /// Name, lower case.
    pub name: String,
    /// Value.
    pub value: RegValue,
    /// What the value points at, such as "pid_update+0x12 (pid.c:88)" for PC and LR, or
    /// "g_buffer+0x40" for an address inside a variable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points_to: Option<String>,
}

method!(CoreRegisters => "core.registers", Observe, Reply<Registers>, "Read core registers of a halted core.", idempotent = true);

/// Write one core register of a halted core.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CoreWriteRegister {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Core index from chip.info. Defaults to 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<u8>,
    /// Register name, such as "r0" or "pc".
    pub name: String,
    /// New value.
    pub value: RegValue,
}

/// Result of a register write.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RegisterWritten {
    /// Register name.
    pub name: String,
    /// Value before.
    pub old: RegValue,
    /// Value now.
    pub new: RegValue,
}

method!(CoreWriteRegister => "core.write_register", Control, Reply<RegisterWritten>, "Write a core register.", idempotent = true);

/// The call stack of a halted core, innermost frame first, unwound with the image's debug
/// information. Optionally with each frame's arguments and locals.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CoreBacktrace {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Core index from chip.info. Defaults to 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<u8>,
    /// Most frames to return, 1 to 64.
    #[serde(default = "sixteen")]
    pub max_frames: u32,
    /// Include each frame's arguments and local variables.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub locals: bool,
}

fn sixteen() -> u32 {
    16
}

/// A call stack.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Backtrace {
    /// Frames, innermost first.
    pub frames: Vec<Frame>,
    /// Whether the unwind reached the outermost frame (false: stopped at max_frames, or
    /// could not unwind further; see `note`).
    pub complete: bool,
    /// Why the unwind stopped early, when it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One stack frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Frame {
    /// 0 is the innermost frame.
    pub index: u32,
    /// Where execution is in this frame.
    pub location: Location,
    /// Whether this frame is a function inlined into the next one out.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub inlined: bool,
    /// Set on a frame that is an exception handler's caller: the exception that
    /// interrupted it, such as "HardFault".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted_by: Option<String>,
    /// Arguments and locals, when asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locals: Option<Vec<Variable>>,
}

/// A variable and its decoded value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Variable {
    /// Name.
    pub name: String,
    /// C or Rust type, such as "struct pid_ctrl *" or "uint32_t".
    #[serde(rename = "type")]
    pub type_name: String,
    /// The value, decoded: numbers, strings for enums ("MOTOR_RUN (2)") and pointers
    /// ("0x20000100"), objects for structs, arrays for arrays.
    pub value: Value,
    /// Where it lives, such as "0x20000100" or "r4". Absent when optimized out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

method!(CoreBacktrace => "core.backtrace", Observe, Reply<Backtrace>, "Call stack of a halted core, optionally with locals.", idempotent = true);

/// Run until something happens, and say what. Resumes the core if it is halted, then waits
/// until the first of the conditions in `until` is met, or the timeout passes. This one
/// call replaces set-breakpoint, resume, poll and read-fault-registers. Breakpoints it sets
/// are removed when it returns. If it stops on a fault, the answer includes the fault
/// diagnosis and the last RTT lines.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CoreRunUntil {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Core index from chip.info. Defaults to 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<u8>,
    /// Stop conditions; the first one met wins. Left empty, it runs until the core halts
    /// for any reason, faults included.
    #[serde(default)]
    pub until: Vec<StopCondition>,
    /// How long to wait, in milliseconds, up to 600000.
    #[serde(default = "five_seconds")]
    pub timeout_ms: u32,
    /// What to do if the timeout passes: "keep_running" or "halt".
    #[serde(default)]
    pub on_timeout: OnTimeout,
}

fn five_seconds() -> u32 {
    5000
}

/// A stop condition for core.run_until. Each is an object with one member.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum StopCondition {
    /// Stop at a code location: "file.c:212", a function name such as "pid_update", or an
    /// address such as "0x08000412". Uses a hardware breakpoint for the duration.
    Breakpoint(String),
    /// Stop when an RTT line matches.
    Rtt(RttCondition),
    /// Stop on any fault exception or lockup. `{"fault": true}`.
    Fault(bool),
    /// Stop when a variable passes a test. Checked by reading memory while the core runs,
    /// about every 10 ms, so short-lived values can be missed.
    Variable(VariableCondition),
    /// Stop when the target resets. `{"reset": true}`.
    Reset(bool),
}

/// An RTT line to stop on.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RttCondition {
    /// Up channel; left out, any channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    /// Text the line must contain, such as "ERR".
    #[serde(default, rename = "match", skip_serializing_if = "Option::is_none")]
    pub contains: Option<String>,
    /// Regular expression the line must match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regex: Option<String>,
    /// Lowest log level that matches: "trace", "debug", "info", "warn" or "error". Works
    /// for formats that carry levels, such as defmt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    /// A query in rtt.query's syntax, such as "level>=error module:motor", for tests the
    /// other members cannot express. Time-window terms are not allowed here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// Halt the core when the line arrives. RTT lines are read while the core runs, so it
    /// halts a little after the line was logged.
    #[serde(default = "super::yes")]
    pub halt: bool,
}

/// A variable test for core.run_until.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VariableCondition {
    /// A global or static variable expression, such as "g_motor.state" or "errors[2]".
    pub expression: String,
    /// The test. Each is an object with one member.
    pub test: VariableTest,
    /// Halt the core when the test passes.
    #[serde(default = "super::yes")]
    pub halt: bool,
}

/// A test on a variable's value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum VariableTest {
    /// Passes when the value differs from its value at the start. `{"changes": true}`.
    Changes(bool),
    /// Passes when the value equals this. Enums may be given by name.
    Equals(Value),
    /// Passes when the value differs from this.
    NotEquals(Value),
    /// Passes when the numeric value is greater than this.
    Above(f64),
    /// Passes when the numeric value is less than this.
    Below(f64),
}

/// What core.run_until does when the timeout passes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OnTimeout {
    /// Leave the core running.
    #[default]
    KeepRunning,
    /// Halt it, so its state can be inspected.
    Halt,
}

/// What stopped a run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RunOutcome {
    /// Which kind of condition stopped it: "breakpoint", "rtt", "fault", "variable",
    /// "reset", "halt" (an unrequested halt, such as a breakpoint set elsewhere) or
    /// "timeout".
    pub stopped_by: StopKind,
    /// Index in `until` of the condition met, when one was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<u32>,
    /// Milliseconds from resume to stop.
    pub elapsed_ms: u64,
    /// The fault, when one stopped it. fault.diagnose has the full detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault: Option<FaultBrief>,
    /// The RTT line that matched, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt_match: Option<RttLine>,
    /// The variable's value when its test passed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variable: Option<Variable>,
    /// The last few RTT lines before the stop, and where to read more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt_tail: Option<RttTail>,
}

/// What stopped a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StopKind {
    /// A breakpoint condition.
    Breakpoint,
    /// An RTT condition.
    Rtt,
    /// A fault or lockup.
    Fault,
    /// A variable condition.
    Variable,
    /// A target reset.
    Reset,
    /// A halt that none of the conditions asked for.
    Halt,
    /// The timeout passed.
    Timeout,
    /// The caller cancelled the call.
    Cancelled,
}

/// The last RTT lines before an event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RttTail {
    /// Up to five lines, oldest first.
    pub lines: Vec<RttLine>,
    /// Where to read further back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<ResourceRef>,
}

method!(CoreRunUntil => "core.run_until", Control, Reply<RunOutcome>, "Resume until a breakpoint, RTT match, variable test, fault or timeout, and say which.");
