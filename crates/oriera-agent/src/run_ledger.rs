//! Run ledger v1 (#166): the input stream of a run, replayable.
//!
//! A [`RunLedger`] is what you need to reproduce a world from nothing:
//! the initial RNG seed, the fixed timestep, every command the frame
//! loop actually executed (with the tick it executed on), and the
//! `World::state_hash` sample per frame. Replay rebuilds the same world,
//! feeds the commands back at the same ticks, and asserts the hashes
//! frame by frame — a mismatch reports the **first** divergent tick.
//!
//! Format: `oriera.run-ledger/1`, JSON, deterministic field order. Floats
//! are stored as their IEEE-754 bit patterns so `-0.0`, denormals and
//! NaN payloads round-trip exactly (JSON numbers would not). Two
//! recordings of the same build + same script are byte-identical.
//!
//! Boundary (deliberate, v1):
//! - Covers the deterministic simulation path — what `state_hash`
//!   observes (Position/Velocity). It does not replay the L9 transcript;
//!   that is `oriera.replay-bundle/1`'s job (#156).
//! - Commands are journaled at **execution** time, after budget deferral
//!   and coalescing, so replay reproduces the runtime's actual order —
//!   not the application's submission order.
//! - Asynchronous harvest order is a running fact and is not journaled in
//!   v1 (the schema reserves `harvest` for it); sync worlds replay
//!   exactly, async worlds are recorded but not claimed replay-identical.
//! - A journal truncated at [`JOURNAL_CAP`] cannot replay frame 0; the
//!   loader refuses it (`journal_dropped > 0`).

use oriera_ecs::Entity;
use oriera_infer::{Command, JournaledCommand};
use serde::{Deserialize, Serialize};

/// Format tag written into every ledger.
pub const RUN_LEDGER_FORMAT: &str = "oriera.run-ledger/1";

/// Header + body of one recorded run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunLedger {
    pub format: String,
    pub engine: LedgerEngine,
    pub run: LedgerRun,
    pub commands: Vec<LedgerCommand>,
    pub states: Vec<LedgerState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LedgerEngine {
    pub version: String,
    /// Informational: host identity is not part of the replay claim.
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LedgerRun {
    /// Which world builder the replay driver must use.
    pub scenario: String,
    pub frames: u64,
    /// `f32` timestep as 8 hex chars (bit-exact — `FrameCtx::dt` is f32).
    pub dt_bits: String,
    /// Application-level run seed (metadata).
    pub seed: u64,
    /// `InferSystem` LCG state before frame 0 (16 hex chars).
    pub infer_seed: String,
    /// `strict` / `pinned` / `recorded` — the same graded promise as the
    /// inference ledger's `DeterminismLevel`.
    pub level: String,
    /// Commands lost at the journal bound; non-zero means "do not replay".
    pub journal_dropped: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LedgerCommand {
    pub seq: u64,
    /// Frame the command **executed** on.
    pub tick: u64,
    pub op: LedgerOp,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LedgerState {
    pub tick: u64,
    /// `World::state_hash()` as 16 hex chars.
    pub hash: String,
}

/// `Command` with floats as bit patterns and `Entity` split into its
/// stable parts, so the wire form is lossless and language-neutral.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum LedgerOp {
    Spawn {
        n: usize,
    },
    Clear,
    SetGravity {
        bits: u32,
    },
    Teleport {
        dx_bits: u32,
        dy_bits: u32,
    },
    Count,
    SetSpeed {
        bits: u32,
    },
    Nudge {
        index: u32,
        generation: u32,
        fx_bits: u32,
        fy_bits: u32,
    },
    /// An unrecognized intent — replaying it reproduces the same
    /// rejection, so it stays in the stream.
    Unknown {
        text: String,
    },
}

impl From<&Command> for LedgerOp {
    fn from(cmd: &Command) -> Self {
        match cmd {
            Command::Spawn(n) => LedgerOp::Spawn { n: *n },
            Command::Clear => LedgerOp::Clear,
            Command::SetGravity(g) => LedgerOp::SetGravity { bits: g.to_bits() },
            Command::Teleport(dx, dy) => LedgerOp::Teleport {
                dx_bits: dx.to_bits(),
                dy_bits: dy.to_bits(),
            },
            Command::Count => LedgerOp::Count,
            Command::SetSpeed(k) => LedgerOp::SetSpeed { bits: k.to_bits() },
            Command::Nudge { entity, fx, fy } => LedgerOp::Nudge {
                index: entity.index,
                generation: entity.generation,
                fx_bits: fx.to_bits(),
                fy_bits: fy.to_bits(),
            },
            Command::Unknown(s) => LedgerOp::Unknown { text: s.clone() },
        }
    }
}

impl LedgerOp {
    pub fn to_command(&self) -> Command {
        match self {
            LedgerOp::Spawn { n } => Command::Spawn(*n),
            LedgerOp::Clear => Command::Clear,
            LedgerOp::SetGravity { bits } => Command::SetGravity(f32::from_bits(*bits)),
            LedgerOp::Teleport { dx_bits, dy_bits } => {
                Command::Teleport(f32::from_bits(*dx_bits), f32::from_bits(*dy_bits))
            }
            LedgerOp::Count => Command::Count,
            LedgerOp::SetSpeed { bits } => Command::SetSpeed(f32::from_bits(*bits)),
            LedgerOp::Nudge {
                index,
                generation,
                fx_bits,
                fy_bits,
            } => Command::Nudge {
                entity: Entity {
                    index: *index,
                    generation: *generation,
                },
                fx: f32::from_bits(*fx_bits),
                fy: f32::from_bits(*fy_bits),
            },
            LedgerOp::Unknown { text } => Command::Unknown(text.clone()),
        }
    }
}

/// Everything the header needs, in one argument (avoids a seven-arg
/// constructor and keeps call sites readable).
#[derive(Debug, Clone, Copy)]
pub struct Recording<'a> {
    pub scenario: &'a str,
    pub frames: u64,
    pub dt: f32,
    pub seed: u64,
    pub infer_seed: u64,
    pub level: &'a str,
    pub journal_dropped: u64,
}

impl RunLedger {
    pub fn from_recording(
        rec: &Recording<'_>,
        journal: &[JournaledCommand],
        states: Vec<LedgerState>,
        engine_version: &str,
        target: &str,
    ) -> Self {
        Self {
            format: RUN_LEDGER_FORMAT.to_string(),
            engine: LedgerEngine {
                version: engine_version.to_string(),
                target: target.to_string(),
            },
            run: LedgerRun {
                scenario: rec.scenario.to_string(),
                frames: rec.frames,
                dt_bits: format!("{:08x}", rec.dt.to_bits()),
                seed: rec.seed,
                infer_seed: format!("{:016x}", rec.infer_seed),
                level: rec.level.to_string(),
                journal_dropped: rec.journal_dropped,
            },
            commands: journal
                .iter()
                .enumerate()
                .map(|(seq, j)| LedgerCommand {
                    seq: seq as u64,
                    tick: j.tick,
                    op: LedgerOp::from(&j.cmd),
                })
                .collect(),
            states,
        }
    }

    pub fn to_json(&self) -> Result<String, String> {
        let mut s = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        s.push('\n');
        Ok(s)
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        let ledger: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        ledger.validate()?;
        Ok(ledger)
    }

    /// Structural checks a replay depends on. A failure here is a bad
    /// file, not a divergence.
    pub fn validate(&self) -> Result<(), String> {
        if self.format != RUN_LEDGER_FORMAT {
            return Err(format!(
                "format {:?} != {:?}",
                self.format, RUN_LEDGER_FORMAT
            ));
        }
        if self.run.journal_dropped != 0 {
            return Err(format!(
                "journal truncated ({} commands dropped) — cannot replay frame 0",
                self.run.journal_dropped
            ));
        }
        if self.states.len() as u64 != self.run.frames {
            return Err(format!(
                "states {} != frames {}",
                self.states.len(),
                self.run.frames
            ));
        }
        let mut last_tick = 0u64;
        for (i, s) in self.states.iter().enumerate() {
            if s.tick != i as u64 {
                return Err(format!("state[{i}] tick {} != {i}", s.tick));
            }
            parse_hex_u64(&s.hash).map_err(|e| format!("state[{i}] hash: {e}"))?;
        }
        for (i, c) in self.commands.iter().enumerate() {
            if c.seq != i as u64 {
                return Err(format!("command[{i}] seq {} != {i}", c.seq));
            }
            if c.tick >= self.run.frames {
                return Err(format!(
                    "command[{i}] tick {} outside 0..{}",
                    c.tick, self.run.frames
                ));
            }
            if i > 0 && c.tick < last_tick {
                return Err(format!("command[{i}] tick {} went backwards", c.tick));
            }
            last_tick = c.tick;
        }
        parse_hex_u32(&self.run.dt_bits).map_err(|e| format!("dt_bits: {e}"))?;
        parse_hex_u64(&self.run.infer_seed).map_err(|e| format!("infer_seed: {e}"))?;
        Ok(())
    }
}

pub fn parse_hex_u64(s: &str) -> Result<u64, String> {
    u64::from_str_radix(s, 16).map_err(|e| format!("{s:?} is not 16 hex chars: {e}"))
}

pub fn parse_hex_u32(s: &str) -> Result<u32, String> {
    u32::from_str_radix(s, 16).map_err(|e| format!("{s:?} is not 8 hex chars: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd_roundtrip(cmd: Command) {
        let op = LedgerOp::from(&cmd);
        assert_eq!(op.to_command(), cmd);
    }

    #[test]
    fn every_command_variant_round_trips_through_the_wire_form() {
        cmd_roundtrip(Command::Spawn(6));
        cmd_roundtrip(Command::Clear);
        cmd_roundtrip(Command::SetGravity(1.6));
        cmd_roundtrip(Command::Teleport(-0.0, 12.5));
        cmd_roundtrip(Command::Count);
        cmd_roundtrip(Command::SetSpeed(1.5));
        cmd_roundtrip(Command::Nudge {
            entity: Entity {
                index: 7,
                generation: 3,
            },
            fx: 0.25,
            fy: -0.5,
        });
        cmd_roundtrip(Command::Unknown("没听懂：忽快忽慢".into()));
    }

    #[test]
    fn floats_survive_as_bits_even_when_json_would_lose_them() {
        let op = LedgerOp::SetGravity {
            bits: (-0.0f32).to_bits(),
        };
        let text = serde_json::to_string(&op).unwrap();
        let back: LedgerOp = serde_json::from_str(&text).unwrap();
        match back.to_command() {
            Command::SetGravity(g) => assert!(g.is_sign_negative() && g == 0.0),
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn ledger_json_round_trips_and_validates() {
        let journal = vec![
            JournaledCommand {
                tick: 0,
                cmd: Command::Spawn(2),
            },
            JournaledCommand {
                tick: 3,
                cmd: Command::SetGravity(4.0),
            },
        ];
        let states = (0..4)
            .map(|tick| LedgerState {
                tick,
                hash: format!("{:016x}", tick * 17 + 1),
            })
            .collect();
        let rec = Recording {
            scenario: "unit",
            frames: 4,
            dt: 1.0 / 60.0,
            seed: 7,
            infer_seed: 0x9E3779B97F4A7C15,
            level: "strict",
            journal_dropped: 0,
        };
        let ledger = RunLedger::from_recording(&rec, &journal, states, "0.13.0", "test");
        let json = ledger.to_json().unwrap();
        let back = RunLedger::from_json(&json).unwrap();
        assert_eq!(ledger, back);
    }

    #[test]
    fn validate_rejects_truncated_journal_and_bad_ticks() {
        let rec = Recording {
            scenario: "unit",
            frames: 2,
            dt: 1.0 / 60.0,
            seed: 1,
            infer_seed: 1,
            level: "strict",
            journal_dropped: 1,
        };
        let states = vec![
            LedgerState {
                tick: 0,
                hash: "0".repeat(16),
            },
            LedgerState {
                tick: 1,
                hash: "0".repeat(16),
            },
        ];
        let truncated = RunLedger::from_recording(&rec, &[], states.clone(), "v", "t");
        assert!(truncated.validate().unwrap_err().contains("truncated"));

        let ok = RunLedger::from_recording(
            &Recording {
                journal_dropped: 0,
                ..rec
            },
            &[],
            states,
            "v",
            "t",
        );
        assert!(ok.validate().is_ok());
        let mut broken = ok.clone();
        broken.states[1].tick = 5;
        assert!(broken.validate().unwrap_err().contains("state[1]"));
    }
}
