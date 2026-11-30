//! Replay bundle v1 (#156): the auditable "AI black box" as a file.
//!
//! [`InferenceLedger`](crate::InferenceLedger) keeps only 64-bit
//! fingerprints — enough to compare two runs side by side, not enough
//! for a third party to check the fingerprints themselves. A replay
//! bundle carries the full transcript of every model call (messages +
//! reply), the prompt/response fingerprints computed from it, a
//! chained trail digest, and the world-state hash checkpoints taken
//! during the run.
//!
//! What it proves offline, with no engine process and no vendor:
//!
//! - every recorded call's fingerprints re-derive from its own
//!   transcript (tampering with prompt or reply is caught);
//! - calls are complete and in order (`seq` continuity + chained
//!   digest — nothing dropped, inserted or reordered);
//! - the bundle summary matches the body (the summary cannot be
//!   edited independently of the evidence it summarizes);
//! - the run was produced by the stated engine version with the
//!   stated provider, task and seed.
//!
//! What it does **not** prove: that the provider would answer the same
//! way again. Response sameness is a provider property
//! ([`DeterminismLevel`]); re-asking a remote model is not something an
//! offline verifier can do. `strict` runs (offline rule backend) can be
//! re-run by the holder of the engine and compared entry by entry;
//! `recorded` runs are audited after the fact, not replayed.
//!
//! Format: plain JSON (`oriera.replay-bundle/1`), deterministic byte
//! order, no timestamps, no host names, no credentials. Two runs of the
//! same build with the same inputs export byte-identical bundles.
//!
//! Trust boundary: this is tamper **evidence**, not a signature. A
//! party that rewrites a transcript *and* recomputes every digest can
//! forge a self-consistent bundle; only an external trust anchor
//! (signed release, published digest) closes that. Say so in the audit
//! report instead of overclaiming.

use crate::provider::{prompt_fingerprint, response_fingerprint, ChatMessage, Role};
use oriera_common::DeterminismLevel;

/// Format tag written into every bundle.
pub const REPLAY_BUNDLE_FORMAT: &str = "oriera.replay-bundle/1";

/// Bounded like the ledger: a world that never trims its audit trail is
/// a world that stops metering.
pub const REPLAY_TRAIL_CAP: usize = 256;

/// Checkpoint ring bound (60s at 120fps is 7200; 8192 leaves room).
pub const REPLAY_STATE_CAP: usize = 8192;

/// The #67 hash-family seed ("oriera" in ASCII) — one family across
/// world-state, inference and now bundle digests.
pub const REPLAY_DIGEST_SEED: u64 = 0x0000_6f72_6965_7261;

const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// One audited model call: exactly what was sent, what came back, and
/// the fingerprints derived from both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayCall {
    pub seq: u64,
    /// Frame index at the moment the call was *submitted* (async jobs
    /// report their submit frame, not the harvest frame).
    pub tick: u64,
    /// Which L9 system issued it: `cognition` / `director`.
    pub system: String,
    pub level: DeterminismLevel,
    /// Provider id — also the `model` argument of the fingerprint.
    pub provider: String,
    /// Provider-reported run seed (per call, as fingerprinted).
    pub seed: Option<u64>,
    pub messages: Vec<ChatMessage>,
    pub reply: String,
    pub prompt: u64,
    pub response: u64,
}

/// One world-state hash sample, in frame order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateCheckpoint {
    pub tick: u64,
    pub state: u64,
}

/// The in-world audit trail: bounded calls + state checkpoints + the
/// run-level seed the application chose.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReplayTrail {
    pub calls: Vec<ReplayCall>,
    pub states: Vec<StateCheckpoint>,
    /// Application-level run seed (world/RNG seed), distinct from each
    /// call's `seed` (what the provider reports). Metadata only.
    pub run_seed: Option<u64>,
}

impl ReplayTrail {
    /// Append one call. Fingerprints are recomputed here from the exact
    /// messages and reply being stored, so the bundle can never drift
    /// from its own evidence at record time.
    #[allow(clippy::too_many_arguments)]
    pub fn record_call(
        &mut self,
        tick: u64,
        system: &str,
        level: DeterminismLevel,
        provider: &str,
        seed: Option<u64>,
        messages: &[ChatMessage],
        reply: &str,
    ) -> u64 {
        let seq = self.calls.last().map(|c| c.seq + 1).unwrap_or(0);
        if self.calls.len() >= REPLAY_TRAIL_CAP {
            let drop = self.calls.len() - REPLAY_TRAIL_CAP + 1;
            self.calls.drain(0..drop);
        }
        self.calls.push(ReplayCall {
            seq,
            tick,
            system: system.to_string(),
            level,
            provider: provider.to_string(),
            seed,
            messages: messages.to_vec(),
            reply: reply.to_string(),
            prompt: prompt_fingerprint(provider, seed, messages),
            response: response_fingerprint(reply),
        });
        seq
    }

    /// Append a world-state hash sample; the same tick twice keeps the
    /// later sample (one checkpoint per frame is the intended use).
    pub fn checkpoint(&mut self, tick: u64, state: u64) {
        if let Some(last) = self.states.last_mut() {
            if last.tick == tick {
                last.state = state;
                return;
            }
        }
        if self.states.len() >= REPLAY_STATE_CAP {
            let drop = self.states.len() - REPLAY_STATE_CAP + 1;
            self.states.drain(0..drop);
        }
        self.states.push(StateCheckpoint { tick, state });
    }

    pub fn is_empty(&self) -> bool {
        self.calls.is_empty() && self.states.is_empty()
    }
}

/// Run-level metadata the caller supplies at export time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundleMeta<'a> {
    pub task: &'a str,
    pub engine_version: &'a str,
    /// Informational only — NOT covered by the digest (a bundle may be
    /// re-exported on another host without invalidating its evidence).
    pub target: &'a str,
    /// Run-level provider id; empty means "take the first call's".
    pub provider: &'a str,
}

fn fnv1a(mut h: u64, bytes: &[u8]) -> u64 {
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

fn mix_u64(h: u64, v: u64) -> u64 {
    fnv1a(h, &v.to_le_bytes())
}

fn mix_str(h: u64, s: &str) -> u64 {
    let b = s.as_bytes();
    fnv1a(mix_u64(h, b.len() as u64), b)
}

fn mix_opt_str(h: u64, s: Option<&str>) -> u64 {
    match s {
        Some(s) => mix_str(mix_u64(h, 1), s),
        None => mix_u64(h, 0),
    }
}

fn mix_seed(h: u64, seed: Option<u64>) -> u64 {
    match seed {
        Some(s) => mix_u64(mix_u64(h, 1), s),
        None => mix_u64(h, 0),
    }
}

fn role_code(role: Role) -> u64 {
    match role {
        Role::System => 0,
        Role::User => 1,
        Role::Assistant => 2,
        Role::Tool => 3,
    }
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

/// Fold one call into `h`. Field order is the wire spec — the Python
/// verifier (`scripts/verify_replay_bundle.py`) mirrors it byte for
/// byte; change both together and bump the format tag.
fn fold_call(mut h: u64, c: &ReplayCall) -> u64 {
    h = mix_u64(h, c.seq);
    h = mix_u64(h, c.tick);
    h = mix_str(h, &c.system);
    h = mix_str(h, c.level.label());
    h = mix_str(h, &c.provider);
    h = mix_seed(h, c.seed);
    h = mix_u64(h, c.messages.len() as u64);
    for m in &c.messages {
        h = mix_u64(h, role_code(m.role));
        h = mix_str(h, &m.content);
        h = mix_opt_str(h, m.tool_call_id.as_deref());
        h = mix_opt_str(h, m.tool_calls_json.as_deref());
    }
    h = mix_str(h, &c.reply);
    h = mix_u64(h, c.prompt);
    h = mix_u64(h, c.response);
    h
}

/// Digest over states + calls (order included) — the evidence body.
pub fn trail_digest(trail: &ReplayTrail) -> u64 {
    fold_trail(trail, None, None)
}

/// Running chain value after each state / call. Written into the bundle so
/// the verifier can point at the **first** entry that no longer folds —
/// "the digest changed" alone does not localize a tampered checkpoint.
///
/// The values are *not* covered by the digest (that would be circular);
/// they are a localization aid, and a forger who rewrites them must also
/// rewrite every later chain plus both digests.
pub fn trail_chains(trail: &ReplayTrail) -> (Vec<u64>, Vec<u64>) {
    let mut states = Vec::with_capacity(trail.states.len());
    let mut calls = Vec::with_capacity(trail.calls.len());
    fold_trail(trail, Some(&mut states), Some(&mut calls));
    (states, calls)
}

fn fold_trail(
    trail: &ReplayTrail,
    mut state_chains: Option<&mut Vec<u64>>,
    mut call_chains: Option<&mut Vec<u64>>,
) -> u64 {
    let mut h = fnv1a(REPLAY_DIGEST_SEED, b"oriera.replay-trail/1");
    h = mix_u64(h, trail.states.len() as u64);
    for s in &trail.states {
        h = mix_u64(h, s.tick);
        h = mix_u64(h, s.state);
        if let Some(v) = state_chains.as_deref_mut() {
            v.push(h);
        }
    }
    h = mix_u64(h, trail.calls.len() as u64);
    for c in &trail.calls {
        h = fold_call(h, c);
        if let Some(v) = call_chains.as_deref_mut() {
            v.push(h);
        }
    }
    h
}

/// Digest over format + engine version + run metadata + trail digest.
/// `target` is deliberately outside: host identity is not evidence.
pub fn bundle_digest(trail: &ReplayTrail, meta: &BundleMeta<'_>) -> u64 {
    let mut h = fnv1a(REPLAY_DIGEST_SEED, REPLAY_BUNDLE_FORMAT.as_bytes());
    h = mix_str(h, meta.engine_version);
    h = mix_str(h, meta.task);
    h = mix_str(h, provider_of(trail, meta));
    h = mix_seed(h, trail.run_seed);
    mix_u64(h, trail_digest(trail))
}

fn provider_of<'a>(trail: &'a ReplayTrail, meta: &BundleMeta<'a>) -> &'a str {
    if !meta.provider.is_empty() {
        meta.provider
    } else {
        trail
            .calls
            .first()
            .map(|c| c.provider.as_str())
            .unwrap_or("")
    }
}

/// One-click export (#156): deterministic JSON, byte-stable for the
/// same trail + metadata.
pub fn export_replay_bundle(trail: &ReplayTrail, meta: &BundleMeta<'_>) -> String {
    let trail_d = trail_digest(trail);
    let (state_chains, call_chains) = trail_chains(trail);
    let bundle_d = bundle_digest(trail, meta);
    let provider = provider_of(trail, meta);
    let mut out = String::with_capacity(4096 + trail.calls.len() * 512);
    out.push_str("{\n  \"format\": ");
    push_json_str(&mut out, REPLAY_BUNDLE_FORMAT);
    out.push_str(",\n  \"engine\": {\"version\": ");
    push_json_str(&mut out, meta.engine_version);
    out.push_str(", \"target\": ");
    push_json_str(&mut out, meta.target);
    out.push_str("},\n  \"run\": {\"task\": ");
    push_json_str(&mut out, meta.task);
    out.push_str(", \"provider\": ");
    push_json_str(&mut out, provider);
    out.push_str(", \"seed\": ");
    push_opt_u64(&mut out, trail.run_seed);
    out.push_str("},\n  \"states\": [");
    for (i, s) in trail.states.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "\n    {{\"tick\": {}, \"state\": \"{:016x}\", \"chain\": \"{:016x}\"}}",
            s.tick, s.state, state_chains[i]
        ));
    }
    if !trail.states.is_empty() {
        out.push_str("\n  ");
    }
    out.push_str("],\n  \"calls\": [");
    for (i, c) in trail.calls.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "\n    {{\"seq\": {}, \"tick\": {}, \"system\": ",
            c.seq, c.tick
        ));
        push_json_str(&mut out, &c.system);
        out.push_str(", \"level\": ");
        push_json_str(&mut out, c.level.label());
        out.push_str(", \"provider\": ");
        push_json_str(&mut out, &c.provider);
        out.push_str(", \"seed\": ");
        push_opt_u64(&mut out, c.seed);
        out.push_str(&format!(
            ", \"prompt\": \"{:016x}\", \"response\": \"{:016x}\", \"chain\": \"{:016x}\"",
            c.prompt, c.response, call_chains[i]
        ));
        out.push_str(", \"messages\": [");
        for (j, m) in c.messages.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            out.push_str("{\"role\": ");
            push_json_str(&mut out, role_name(m.role));
            out.push_str(", \"content\": ");
            push_json_str(&mut out, &m.content);
            if let Some(id) = &m.tool_call_id {
                out.push_str(", \"tool_call_id\": ");
                push_json_str(&mut out, id);
            }
            if let Some(calls) = &m.tool_calls_json {
                out.push_str(", \"tool_calls\": ");
                push_json_str(&mut out, calls);
            }
            out.push('}');
        }
        out.push_str("], \"reply\": ");
        push_json_str(&mut out, &c.reply);
        out.push('}');
    }
    if !trail.calls.is_empty() {
        out.push_str("\n  ");
    }
    out.push_str("],\n  \"summary\": {");
    out.push_str(&format!(
        "\"calls\": {}, \"states\": {}, \"trail_digest\": \"{:016x}\", \"bundle_digest\": \"{:016x}\"",
        trail.calls.len(),
        trail.states.len(),
        trail_d,
        bundle_d
    ));
    out.push_str("}\n}\n");
    out
}

fn push_opt_u64(out: &mut String, v: Option<u64>) {
    match v {
        Some(v) => out.push_str(&v.to_string()),
        None => out.push_str("null"),
    }
}

fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trail_with(reply: &str) -> ReplayTrail {
        let mut t = ReplayTrail {
            run_seed: Some(1000),
            ..ReplayTrail::default()
        };
        t.checkpoint(0, 0xaaaa);
        t.checkpoint(1, 0xbbbb);
        let msgs = vec![ChatMessage::system("你是店员"), ChatMessage::user("来一杯")];
        t.record_call(
            7,
            "cognition",
            DeterminismLevel::Strict,
            "rule:fixture",
            Some(11),
            &msgs,
            reply,
        );
        t
    }

    fn meta() -> BundleMeta<'static> {
        BundleMeta {
            task: "cafe-audit",
            engine_version: "0.13.0",
            target: "test-target",
            provider: "rule:fixture",
        }
    }

    #[test]
    fn bundle_is_byte_identical_for_identical_trails() {
        let a = export_replay_bundle(&trail_with("好"), &meta());
        let b = export_replay_bundle(&trail_with("好"), &meta());
        assert_eq!(a, b, "same trail + meta → byte-identical bundle");
        assert_eq!(
            trail_digest(&trail_with("好")),
            trail_digest(&trail_with("好"))
        );
        assert_eq!(
            bundle_digest(&trail_with("好"), &meta()),
            bundle_digest(&trail_with("好"), &meta())
        );
    }

    #[test]
    fn changing_the_reply_changes_summary_digests() {
        let a = export_replay_bundle(&trail_with("好"), &meta());
        let b = export_replay_bundle(&trail_with("坏"), &meta());
        assert_ne!(a, b);
        assert_ne!(
            trail_digest(&trail_with("好")),
            trail_digest(&trail_with("坏"))
        );
        assert_ne!(
            bundle_digest(&trail_with("好"), &meta()),
            bundle_digest(&trail_with("坏"), &meta())
        );
    }

    #[test]
    fn recorded_fingerprints_match_the_provider_family() {
        let t = trail_with("好");
        let c = &t.calls[0];
        assert_eq!(
            c.prompt,
            prompt_fingerprint(c.provider.as_str(), c.seed, &c.messages)
        );
        assert_eq!(c.response, response_fingerprint("好"));
    }

    #[test]
    fn trail_is_bounded_and_keeps_seq_rising() {
        let mut t = ReplayTrail::default();
        let msgs = [ChatMessage::user("x")];
        for i in 0..(REPLAY_TRAIL_CAP as u64 + 5) {
            t.record_call(
                i,
                "cognition",
                DeterminismLevel::Strict,
                "p",
                None,
                &msgs,
                "r",
            );
        }
        assert_eq!(t.calls.len(), REPLAY_TRAIL_CAP);
        assert_eq!(t.calls[0].seq, 5, "oldest dropped, seq keeps rising");
        assert_eq!(t.calls.last().unwrap().seq, REPLAY_TRAIL_CAP as u64 + 4);
    }

    #[test]
    fn chains_pinpoint_each_state_and_call() {
        let t = trail_with("好");
        let (states, calls) = trail_chains(&t);
        assert_eq!(states.len(), t.states.len());
        assert_eq!(calls.len(), t.calls.len());
        assert_eq!(
            calls.last(),
            Some(&trail_digest(&t)),
            "last call chain == trail digest"
        );
        let json = export_replay_bundle(&t, &meta());
        assert!(
            json.contains(&format!("\"chain\": \"{:016x}\"", states[0])),
            "per-state chain rides the bundle for localization"
        );
        let mut tampered = t.clone();
        tampered.states[0].state ^= 1;
        let (states2, _) = trail_chains(&tampered);
        assert_ne!(
            states[0], states2[0],
            "a changed checkpoint changes its chain"
        );
    }

    #[test]
    fn checkpoint_same_tick_keeps_later_sample() {
        let mut t = ReplayTrail::default();
        t.checkpoint(3, 1);
        t.checkpoint(3, 2);
        assert_eq!(t.states.len(), 1);
        assert_eq!(t.states[0].state, 2);
    }

    #[test]
    fn provider_meta_falls_back_to_first_call() {
        let mut m = meta();
        m.provider = "";
        let json = export_replay_bundle(&trail_with("好"), &m);
        assert!(
            json.contains("\"provider\": \"rule:fixture\""),
            "empty run provider falls back to the first call's id"
        );
        // The digest must cover the same fallback the JSON reports.
        let mut m2 = meta();
        m2.provider = "rule:fixture";
        assert_eq!(
            bundle_digest(&trail_with("好"), &m),
            bundle_digest(&trail_with("好"), &m2)
        );
    }
}
