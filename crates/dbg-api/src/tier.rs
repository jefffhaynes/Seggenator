//! Safety tiers.
//!
//! Every method has a tier saying how much it can change real hardware. The server, not
//! the prompt, decides what each client may do: agents get Observe, Control and Write by
//! default, and every Irreversible call waits for a person to confirm it, whatever any
//! policy says.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How much a call can change the target.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// Reads with no side effects: status, variables, registers, RTT, the journal.
    Observe,
    /// Changes run state or RAM: halt, step, reset, breakpoints, RAM and variable writes,
    /// RTT input, target power. Journaled.
    Control,
    /// Changes non-volatile memory: flash programming and erase.
    Write,
    /// Cannot be undone: readout protection, option bytes, OTP, eFuses, debug lockout.
    /// Always asks a person; no policy can pre-approve it.
    Irreversible,
}

impl Tier {
    /// Every tier, lowest first.
    pub const ALL: [Tier; 4] = [
        Tier::Observe,
        Tier::Control,
        Tier::Write,
        Tier::Irreversible,
    ];

    /// One sentence on what the tier covers.
    pub fn meaning(self) -> &'static str {
        match self {
            Tier::Observe => "Reads with no side effects.",
            Tier::Control => {
                "Changes run state or RAM: halt, step, reset, breakpoints, RAM writes. Journaled."
            }
            Tier::Write => "Changes flash: programming and erase. Journaled.",
            Tier::Irreversible => {
                "Cannot be undone, such as readout protection or fuses. A person must confirm each call."
            }
        }
    }
}

impl fmt::Display for Tier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Tier::Observe => "observe",
            Tier::Control => "control",
            Tier::Write => "write",
            Tier::Irreversible => "irreversible",
        })
    }
}
