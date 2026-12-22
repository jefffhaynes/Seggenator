//! Scripts: the engine calls a bench run makes, saved so that a replay can repeat them.
//!
//! A bench run that records (`--record DIR`) writes, for each engine session, the
//! CMSIS-DAP traffic to `NAME.dsegrec` and an [`Expectations`] file to `NAME.json`. The
//! expectations hold the script and the result each step must give: for reads, the bytes
//! the reference debugger read when it agreed with the engine. [`replay`] runs the script
//! against the recording, so the test suite checks real-hardware sessions without the
//! hardware.

use std::path::PathBuf;
use std::time::Duration;

use dseg_engine::{
    Engine, EngineConfig, FlashImage, FlashOptions, Recording, Segment, Session, SessionOptions,
};
use serde::{Deserialize, Serialize};

/// How the script's session attaches. Replays must attach the same way, because the
/// attach sequence is part of the recorded traffic.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attach {
    /// Chip name to use instead of detection.
    pub chip: Option<String>,
    /// SWD clock in Hz.
    pub clock_hz: Option<u32>,
    /// Hold reset while connecting.
    pub connect_under_reset: bool,
    /// Halt every core after attaching.
    pub halt: bool,
    /// Halt cores on faults.
    pub catch_faults: bool,
}

impl Attach {
    /// Engine options for a session attaching this way, recording to `record` if given.
    pub fn session_options(&self, record: Option<PathBuf>) -> SessionOptions {
        SessionOptions {
            chip: self.chip.clone(),
            packs: Vec::new(),
            clock_hz: self.clock_hz,
            connect_under_reset: self.connect_under_reset,
            halt: self.halt,
            leave_halted: false,
            catch_faults: self.catch_faults,
            record,
        }
    }
}

/// One engine call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum Step {
    /// Describe the target.
    Identify,
    /// Read `len` bytes at `address`.
    Read {
        /// First address.
        address: u64,
        /// Bytes to read.
        len: usize,
    },
    /// Program an image.
    Flash {
        /// The image.
        segments: Vec<Segment>,
        /// Flash options.
        options: FlashOptions,
    },
}

/// What a step gave.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum StepResult {
    /// The target description, in brief.
    Identify {
        /// Chip name.
        chip: String,
        /// Family key.
        family: Option<String>,
        /// Core types, in core order.
        cores: Vec<String>,
    },
    /// Bytes read.
    Read {
        /// The bytes.
        #[serde(with = "hex")]
        data: Vec<u8>,
    },
    /// What flashing did. Timing is left out, because it differs between runs.
    Flash {
        /// Bytes programmed.
        bytes_programmed: u64,
        /// Sectors erased.
        sectors_erased: u32,
        /// Sectors skipped.
        sectors_skipped: u32,
        /// Whether the result was verified.
        verified: bool,
    },
    /// The step failed.
    Failed {
        /// The engine's error code.
        code: String,
        /// The error message.
        message: String,
    },
}

/// A named list of steps on one session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Script {
    /// Name, used for file names.
    pub name: String,
    /// How to attach.
    pub attach: Attach,
    /// The steps.
    pub steps: Vec<Step>,
}

/// A recorded script and the result each step must give when it replays.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Expectations {
    /// The script.
    pub script: Script,
    /// One result per step.
    pub expect: Vec<StepResult>,
    /// Where the expectations came from: the probe, the reference and its version.
    pub notes: Vec<String>,
}

/// Runs `steps` on `session`. A failing step gives [`StepResult::Failed`] and the run
/// goes on.
pub async fn run(session: &Session, steps: &[Step]) -> Vec<StepResult> {
    let mut results = Vec::with_capacity(steps.len());
    for step in steps {
        let result = match step {
            Step::Identify => {
                let target = session.target();
                Ok(StepResult::Identify {
                    chip: target.chip.clone(),
                    family: target.family.clone(),
                    cores: target.cores.iter().map(|c| c.core_type.clone()).collect(),
                })
            }
            Step::Read { address, len } => session
                .read_memory(*address, *len)
                .await
                .map(|data| StepResult::Read { data }),
            Step::Flash { segments, options } => session
                .flash(
                    FlashImage::from_segments(segments.clone()),
                    options.clone(),
                    None,
                )
                .await
                .map(|r| StepResult::Flash {
                    bytes_programmed: r.bytes_programmed,
                    sectors_erased: r.sectors_erased,
                    sectors_skipped: r.sectors_skipped,
                    verified: r.verified,
                }),
        };
        results.push(result.unwrap_or_else(|e| StepResult::Failed {
            code: e.code().into(),
            message: e.to_string(),
        }));
    }
    results
}

/// Replays `recording` with the script of `expected` and checks every step's result.
pub async fn replay(recording: Recording, expected: &Expectations) -> Result<(), String> {
    let engine = Engine::new(EngineConfig {
        usb: false,
        ..EngineConfig::default()
    });
    let probe = engine.add_replay(recording);
    let session = engine
        .open(&probe, expected.script.attach.session_options(None))
        .await
        .map_err(|e| format!("attaching diverged from the recording: {e}"))?;
    let results = run(&session, &expected.script.steps).await;
    session
        .close_and_wait(Duration::from_secs(5))
        .await
        .map_err(|e| e.to_string())?;
    for (i, (got, want)) in results.iter().zip(&expected.expect).enumerate() {
        if got != want {
            return Err(format!(
                "step {i} ({:?}) gave {}, expected {}",
                expected.script.steps[i],
                brief(got),
                brief(want)
            ));
        }
    }
    if results.len() != expected.expect.len() {
        return Err(format!(
            "the script has {} steps but {} expected results",
            results.len(),
            expected.expect.len()
        ));
    }
    Ok(())
}

/// A short rendering of a result for messages.
pub fn brief(result: &StepResult) -> String {
    match result {
        StepResult::Read { data } if data.len() > 16 => {
            format!("{} bytes starting {}", data.len(), hex::encode(&data[..16]))
        }
        StepResult::Read { data } => hex::encode(data),
        other => format!("{other:?}"),
    }
}

/// Lowercase hex strings for byte vectors.
pub(crate) mod hex {
    use serde::{Deserialize, Deserializer, Serializer};

    /// Encodes bytes as lowercase hex.
    pub fn encode(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(deserializer)?;
        if s.len() % 2 != 0 {
            return Err(serde::de::Error::custom("hex string has an odd length"));
        }
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(serde::de::Error::custom))
            .collect()
    }
}
