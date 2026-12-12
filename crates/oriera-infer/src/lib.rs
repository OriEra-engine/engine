//! L7 Inference Runtime — model boundary + command queue.
//!
//! Two services live here (book T10):
//!
//! 1. [`ModelProvider`] — the ONLY way any layer talks to a model.
//!    Applications never hold keys or URLs; providers are configured
//!    once at boot (`RuleProvider` offline, HTTP providers in platform
//!    shells / wasm kernels).
//! 2. [`InferSystem`] — the command queue executed against the L3 world
//!    each frame, with processed/rejected metrics.
//!
//! Natural-language parsing does NOT live here — that is the L9 agent's
//! job (`oriera-agent`). This layer only executes what it is given.

#![doc = include_str!("../README.md")]
pub mod candidates;
pub mod health;
#[cfg(feature = "native-http")]
pub mod http;
pub mod jobs;
pub mod provider;
pub mod registry;
pub mod replay;
pub mod router;

pub use candidates::{snapshot_candidates, HalfOpenPolicy};
pub use health::{BreakerState, FallbackProvider, ProviderHealth};
#[cfg(feature = "native-http")]
pub use http::{HttpEmbeddingProvider, HttpProvider};
pub use jobs::{InferJobs, JobDone};
pub use oriera_common::{DeterminismLevel, TokenUsage};
pub use provider::{
    prompt_fingerprint, response_fingerprint, ChatMessage, EmbeddingProvider,
    HashEmbeddingProvider, InferError, ModelCaps, ModelPrice, ModelProvider, ProviderOptions,
    ProviderPreset, ReasoningEffort, Role, RuleProvider, StreamedOutcome, ToolCall, ToolDef,
    ToolOutcome, PROVIDER_PRESETS,
};
pub use registry::ProviderRegistry;
pub use replay::{
    bundle_digest, export_replay_bundle, trail_digest, BundleMeta, ReplayCall, ReplayTrail,
    StateCheckpoint, REPLAY_BUNDLE_FORMAT, REPLAY_TRAIL_CAP,
};
pub use router::{
    CapNeed, ChainCandidate, Exhausted, Privacy, ResolvedPick, RouteDecision, RouteLedger,
    ServiceTier, SlotBudget, SlotRoute, SlotRouter, ROUTE_LEDGER_CAP,
};

use oriera_core::{FrameCtx, System};
use oriera_ecs::{Entity, Position, Velocity, World};
use oriera_subsys::Gravity;

/// A structured engine command. Produced by the L9 agent, executed here.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Spawn `n` entities with randomized position/velocity.
    Spawn(usize),
    /// Despawn every entity.
    Clear,
    /// Set world gravity (writes the `Gravity` resource read by L6).
    SetGravity(f32),
    /// Shift every entity's position by `(dx, dy)`.
    Teleport(f32, f32),
    /// Count live entities into the [`Stats`] resource; world untouched.
    Count,
    /// Scale every velocity by `k` ("speed 2x").
    SetSpeed(f32),
    /// Add impulse `(fx, fy)` to ONE entity's velocity — the per-entity
    /// action space (#69): a policy's first sentence is "do something
    /// TO that agent", and now the agent exists in the vocabulary.
    /// A dead/stale handle is a deterministic no-op, never a panic.
    Nudge { entity: Entity, fx: f32, fy: f32 },
    /// Unrecognized intent — counted by `rejected`, never executed.
    Unknown(String),
}

/// Entities spawned by [`Command::Spawn`] during THIS frame's drain
/// (#69). Reset to empty at the start of every `InferSystem::run`, so a
/// frame without spawns reads empty — never yesterday's handles. The
/// LCG draw order is fixed, so the handle sequence is replay-identical.
/// Shells/policies read it after the tick, then [`Command::Nudge`] those
/// handles on a later frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpawnedThisFrame(pub Vec<Entity>);

/// Singleton resource written by `Command::Count`; the app/UI layer
/// reads it to answer "how many entities are alive?".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stats {
    pub entities: usize,
}

/// Singleton resource that accumulates model usage across every
/// cognition/director call in the world. L9 systems record into it
/// (`provider.last_usage()`); apps read one meter to render cost and
/// budget UI. Absent by default — nothing meters until someone reads
/// or seeds it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageMeter {
    pub total: TokenUsage,
    pub calls: u64,
}

impl UsageMeter {
    pub fn record(&mut self, usage: TokenUsage) {
        self.total += usage;
        self.calls += 1;
    }
}

/// Per-frame accumulated model wait time (µs), split by path and system.
///
/// Two meters split the job: this one is the **frame-level pressure**
/// (how long the frame blocked on the model, fed to regulation); the
/// [`RouteLedger`](crate::router::RouteLedger) is the **per-call audit**
/// (which slot/provider served, with what fingerprint). Do not merge
/// them — regulation needs a per-frame sum, audit needs per-call rows.
///
/// **Fold discipline:**
/// - *Sync* calls block inside the system's `run`, so the scheduler's
///   measured elapsed already contains this wait — folding it on top
///   would double count. Sync waits are observability only.
/// - *Async* jobs wait off-frame; their wait never reaches the wall-clock
///   measurement. The shell drains [`drain_async`](Self::drain_async) and
///   folds each system's ms into
///   [`Scheduler::observe_extra_cost`](oriera_core::Scheduler::observe_extra_cost).
///
/// Entries are keyed by the spending system's registered name, so the
/// folded pressure lands on the right allocator line. Async waits are
/// drain-and-reset: one frame's wait is consumed once, then cleared.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InferWaitMeter {
    /// Off-frame async wait per system, µs — eligible to fold into the
    /// allocator.
    async_waits: Vec<(String, u64)>,
    /// In-frame sync wait per system, µs — observability only, already
    /// inside the measured system elapsed.
    sync_waits: Vec<(String, u64)>,
}

impl InferWaitMeter {
    fn add(bucket: &mut Vec<(String, u64)>, system: &str, waited_us: u64) {
        if waited_us == 0 {
            return;
        }
        match bucket.iter_mut().find(|(n, _)| n == system) {
            Some((_, v)) => *v = v.saturating_add(waited_us),
            None => bucket.push((system.to_string(), waited_us)),
        }
    }

    /// Record an in-frame sync call's wait (µs). Observability only — do
    /// not fold back into the allocator (that would double count).
    pub fn record_sync(&mut self, system: &str, waited_us: u64) {
        Self::add(&mut self.sync_waits, system, waited_us);
    }

    /// Record an off-frame async job's wait (µs). Eligible to be folded
    /// into the allocator by the shell.
    pub fn record_async(&mut self, system: &str, waited_us: u64) {
        Self::add(&mut self.async_waits, system, waited_us);
    }

    /// Take every system's accumulated async wait (µs) and clear the async
    /// bucket. The shell converts to ms and calls `observe_extra_cost` per
    /// system. Sync waits are deliberately not returned.
    pub fn drain_async(&mut self) -> Vec<(String, u64)> {
        std::mem::take(&mut self.async_waits)
    }

    /// Sync wait recorded for one system (µs), observability only.
    pub fn sync_wait_us(&self, system: &str) -> u64 {
        self.sync_waits
            .iter()
            .find(|(n, _)| n == system)
            .map(|(_, v)| *v)
            .unwrap_or(0)
    }

    /// Async wait recorded for one system (µs), before draining.
    pub fn async_wait_us(&self, system: &str) -> u64 {
        self.async_waits
            .iter()
            .find(|(n, _)| n == system)
            .map(|(_, v)| *v)
            .unwrap_or(0)
    }

    /// Total recorded wait (sync + async) in ms, for observability readouts.
    pub fn wait_ms(&self) -> f32 {
        let total: u64 = self
            .sync_waits
            .iter()
            .chain(&self.async_waits)
            .map(|(_, v)| *v)
            .sum();
        total as f32 / 1000.0
    }
}

/// Cumulative money ledger over model calls (v0.7, PLAN-deepseek-upgrade
/// B5). Pair with [`UsageMeter`]: usage counts tokens, this counts what
/// they cost — the cache-hit discount ([`TokenUsage::cached`]) shows up
/// here as `saved_micro`, because a discount nobody can see is a
/// discount nobody designs for.
///
/// Accumulators hold `tokens × µ-price` numerators and divide by 1e6 at
/// read time, so per-call truncation never eats small worlds' cents.
/// One [`CostMeter`] speaks one currency: the first priced row wins,
/// later rows in another currency flip `mixed_currency` and are skipped
/// (a sum across currencies is a lie; the flag makes the lie visible).
#[derive(Debug, Clone, Default)]
pub struct CostMeter {
    /// Currency of the accumulation ("" until the first priced call).
    pub currency: &'static str,
    /// Calls against rows without a registered price — counted, not
    /// valued (本地行的口径：电费，不记账).
    pub unpriced_calls: u64,
    /// A second currency showed up; those calls are excluded from sums.
    pub mixed_currency: bool,
    pub calls: u64,
    spent_num: u128,
    saved_num: u128,
}

/// Resolve a provider's `ModelProvider::id()` label (`"kind:model"`,
/// e.g. `"openai-compat:deepseek-chat"`) back to its preset row's
/// registered price — the missing join between meters and the price
/// table. Matches kind id and model against [`PROVIDER_PRESETS`]; the
/// offline rule row and unknown labels read unpriced.
pub fn price_for_label(label: &str) -> Option<&'static ModelPrice> {
    let (kind, model) = label.split_once(':')?;
    // kind:model 标签可能撞行（xlite 网关转发 openai 同名模型）：首个
    // *有登记价* 的行胜出——转发网关未登记价时按源厂牌价记账是合理近似；
    // 全部无价才返回 None（绝不猜价）。
    PROVIDER_PRESETS
        .iter()
        .filter(|p| p.kind.id() == kind && p.model == model)
        .find_map(|p| p.price.as_ref())
}

impl CostMeter {
    /// Record one call's usage at the row's registered price.
    pub fn record(&mut self, usage: TokenUsage, price: Option<&ModelPrice>) {
        self.calls += 1;
        let Some(p) = price else {
            self.unpriced_calls += 1;
            return;
        };
        if self.currency.is_empty() {
            self.currency = p.currency;
        } else if self.currency != p.currency {
            self.mixed_currency = true;
            return;
        }
        let billed = usage.billed_prompt() as u128;
        self.spent_num += billed * p.prompt_micro_per_m as u128
            + usage.completion as u128 * p.completion_micro_per_m as u128;
        // What the cached slice would have cost at miss price — the
        // saving the stable-prefix convention earns. The cached count is
        // re-clamped here (paranoid: the type already clamps at parse
        // time) so a lying vendor can never price savings above the
        // whole call's prompt. A row pricing cache ≥ miss simply saves
        // zero (saturating).
        let cached = usage.cached.min(usage.prompt) as u128;
        self.saved_num +=
            cached * p.prompt_micro_per_m.saturating_sub(p.cached_micro_per_m) as u128;
    }

    /// Total spend in micro-currency units (1e-6 of `currency`).
    pub fn total_micro(&self) -> u64 {
        (self.spent_num / 1_000_000).min(u64::MAX as u128) as u64
    }

    /// Cache savings in micro-currency units.
    pub fn saved_micro(&self) -> u64 {
        (self.saved_num / 1_000_000).min(u64::MAX as u128) as u64
    }

    /// Shell/UI display: "$0.0750" / "¥1.2300" / "USD 0.0750".
    /// Mixed-currency ledgers are marked `[mixed] ` — the number only
    /// covers the first currency's calls, and showing it unmarked would
    /// silently under-report.
    pub fn display(&self) -> String {
        if self.currency.is_empty() {
            return "—".into();
        }
        let amount = self.total_micro() as f64 / 1_000_000.0;
        let prefix = if self.mixed_currency { "[mixed] " } else { "" };
        match self.currency {
            "USD" => format!("{prefix}${amount:.4}"),
            "CNY" => format!("{prefix}¥{amount:.4}"),
            other => format!("{prefix}{other} {amount:.4}"),
        }
    }
}

/// One audited inference call (v0.8 B2): the replay promise made, the
/// prompt/response fingerprint pair (#67's hash family), and which
/// provider served. Bounded — a world that never trims its audit trail
/// is a world that stops metering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerEntry {
    pub level: DeterminismLevel,
    pub prompt: u64,
    pub response: u64,
    pub provider: String,
}

/// Bounded audit trail of inference fingerprints. L9 systems record one
/// entry per model call; twins/replays compare ledgers entry by entry —
/// the "double fingerprint" story from #67: world-state hash for the
/// semantic path, inference ledger for the model path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InferenceLedger {
    pub entries: Vec<LedgerEntry>,
}

pub const LEDGER_CAP: usize = 256;

impl InferenceLedger {
    pub fn record(&mut self, level: DeterminismLevel, prompt: u64, response: u64, provider: &str) {
        if self.entries.len() >= LEDGER_CAP {
            let drop = self.entries.len() - LEDGER_CAP + 1;
            self.entries.drain(0..drop);
        }
        self.entries.push(LedgerEntry {
            level,
            prompt,
            response,
            provider: provider.to_string(),
        });
    }

    /// True when two ledgers tell the same inference story — same
    /// lengths, same levels, same fingerprint pairs, same providers.
    /// `Strict` twins must pass this; `Recorded` twins compare it for
    /// drift forensics, not equality.
    pub fn matches(&self, other: &Self) -> bool {
        self.entries == other.entries
    }
}

/// How many commands one frame may execute when nothing narrower is
/// configured. Batches an AI burst across frames instead of letting a
/// flooded queue blow the frame budget in one tick.
pub const DEFAULT_FRAME_BUDGET: usize = 32;

/// One command as the runtime actually drained it (#166): `tick` is the
/// frame it **executed** on, which may be later than the frame it was
/// submitted on when the per-frame budget deferred it. Replay submits
/// this list back at these ticks and gets the same execution order.
#[derive(Debug, Clone, PartialEq)]
pub struct JournaledCommand {
    pub tick: u64,
    pub cmd: Command,
}

/// Journal bound: 1M commands. A replay needs the whole journal (a
/// truncated head cannot reproduce frame 0), so this is a memory guard,
/// not a ring — [`InferSystem::journal`] reports when it dropped.
pub const JOURNAL_CAP: usize = 1 << 20;

/// Inference runtime: drains a command queue each frame.
///
/// Compute-budget aware: the effective per-frame command budget is the
/// configured `frame_budget` scaled by the L2 allocator's throttle
/// (`ctx.grants`), so an over-subscribed frame automatically executes
/// fewer commands instead of blowing the budget — never fewer than one,
/// the queue can slow but never starve.
pub struct InferSystem {
    queue: Vec<Command>,
    pub processed: u64,
    pub rejected: u64,
    /// Deferral events: how many times a command had to wait out a
    /// frame-budget overrun. A command that survives 3 budget-capped
    /// frames counts 3 here — it is "how long did the queue stall",
    /// not "how many commands waited". For queue depth see
    /// [`InferSystem::pending`] and [`InferSystem::max_pending`].
    pub deferred: u64,
    /// Commands merged away by [`InferSystem::submit`] coalescing
    /// (e.g. two adjacent spawns becoming one). Each merge is
    /// provably world- and RNG-identical — this counter is the
    /// "waste avoided" line in the metrics readout.
    pub coalesced: u64,
    /// High-water mark of queue depth, in commands: the peak size the
    /// queue ever reached (after any submit burst, after any drain).
    /// The one number to answer "how bad was the flood".
    pub max_pending: usize,
    /// Max commands executed per frame (before throttle scaling).
    frame_budget: usize,
    /// Deterministic spawn RNG state (LCG) — replayable (book T5).
    seed: u64,
    /// #166: drained-command journal, off by default (zero cost when
    /// `None`). On, every command the frame loop actually executes is
    /// appended with its execution tick — the input stream a run ledger
    /// replays.
    journal: Option<Vec<JournaledCommand>>,
    /// How many journaled commands fell off the front at [`JOURNAL_CAP`].
    journal_dropped: u64,
}

impl InferSystem {
    pub fn new() -> Self {
        Self {
            queue: Vec::new(),
            processed: 0,
            rejected: 0,
            deferred: 0,
            coalesced: 0,
            max_pending: 0,
            frame_budget: DEFAULT_FRAME_BUDGET,
            seed: 0x9E3779B97F4A7C15,
            journal: None,
            journal_dropped: 0,
        }
    }

    /// #166: turn on the drained-command journal. Hosts write it into a
    /// `oriera.run-ledger/1` file; replay feeds it back at the same ticks.
    /// Recording is a clone per executed command — off by default so the
    /// frame loop pays nothing when no ledger is being written.
    pub fn with_journal(mut self) -> Self {
        self.journal = Some(Vec::new());
        self
    }

    /// The journal, if recording is on. `tick` is the **execution**
    /// frame (after budget deferral), not the submission frame.
    pub fn journal(&self) -> Option<&[JournaledCommand]> {
        self.journal.as_deref()
    }

    /// Commands lost to [`JOURNAL_CAP`]. Non-zero means the journal
    /// cannot reproduce frame 0 — a replay must reject it.
    pub fn journal_dropped(&self) -> u64 {
        self.journal_dropped
    }

    /// Cap per-frame command execution (e.g. `4` on a slow device, or
    /// `1` when each command kicks off model work). The runtime budget
    /// may still shrink below this under allocator pressure.
    pub fn with_frame_budget(n: usize) -> Self {
        Self {
            frame_budget: n.max(1),
            ..Self::new()
        }
    }

    /// Pin the spawn-RNG seed (#102, review E5 / issue #84): two runs
    /// with the same seed and the same command stream spawn identical
    /// worlds; different seeds must diverge. Without this the seed was
    /// a private constant — "reproducible" only by accident of sharing
    /// one hard-coded value. Also read by hosts to stamp run ledgers.
    pub fn with_seed(seed: u64) -> Self {
        Self {
            seed,
            ..Self::new()
        }
    }

    /// Current RNG state — hosts snapshot it into a run ledger so a
    /// replay can resume from the exact point the recording stopped.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Submit a command for execution on the next frame.
    ///
    /// Coalesces against the queue tail when the merge is *provably*
    /// identical in world outcome and RNG stream — cheap flood control
    /// that runs before the queue ever reaches a frame:
    ///
    /// - `Spawn(m)` + `Spawn(n)` → `Spawn(m + n)`: one loop of `m + n`
    ///   entities draws the same LCG sequence as two loops of `m`, `n`.
    /// - `SetGravity(a)` + `SetGravity(b)` → `SetGravity(b)`: a plain
    ///   resource overwrite; the earlier value is unobservable.
    /// - `Count` + `Count` → `Count`: both read the world at execution
    ///   time, which is identical either way.
    ///
    /// Deliberately NOT merged: `Teleport`/`SetSpeed` pairs — floating
    /// point addition and multiplication are not associative, so
    /// `(x + dx1) + dx2` can differ from `x + (dx1 + dx2)` in the last
    /// bit, and anything that changes observable floats is not waste
    /// removal, it is a behavior change. [`Command::Nudge`] falls under
    /// the same rule: same-target impulses must accumulate in submission
    /// order, bit for bit.
    pub fn submit(&mut self, cmd: Command) {
        if let Some(tail) = self.queue.last_mut() {
            let merged = match (tail, &cmd) {
                (Command::Spawn(m), Command::Spawn(n)) => {
                    *m += *n;
                    Some(())
                }
                (Command::SetGravity(prev), Command::SetGravity(new)) => {
                    *prev = *new;
                    Some(())
                }
                (Command::Count, Command::Count) => Some(()),
                _ => None,
            };
            if merged.is_some() {
                self.coalesced += 1;
                return;
            }
        }
        self.queue.push(cmd);
        self.max_pending = self.max_pending.max(self.queue.len());
    }

    /// Commands still waiting in the queue right now.
    pub fn pending(&self) -> usize {
        self.queue.len()
    }

    /// Simple deterministic LCG so replays reproduce identical spawns.
    fn rand(&mut self) -> u64 {
        self.seed = self
            .seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.seed
    }
}

impl System<World> for InferSystem {
    fn name(&self) -> &str {
        "infer"
    }
    fn run(&mut self, ctx: &FrameCtx, world: &mut World) {
        // #69: every frame starts from an empty handle list — "this
        // frame" means this frame. A frame without spawns reads empty;
        // stale handles are a shell bug, not an engine state.
        world.insert_resource(SpawnedThisFrame::default());
        // The allocator's dial for this frame: budget × throttle, never
        // below one command. Unmanaged (allocator off / not registered)
        // reads throttle 1.0 and behaves exactly like the static cap.
        let limit = ctx
            .grants
            .get(self.name())
            .scale_usize(self.frame_budget, 1)
            .min(self.queue.len());
        self.deferred += (self.queue.len() - limit) as u64;
        let mut batch: Vec<Command> = self.queue.drain(..limit).collect();
        // #166: journal what this frame actually executes, in order.
        if let Some(journal) = self.journal.as_mut() {
            for cmd in &batch {
                if journal.len() >= JOURNAL_CAP {
                    let drop = journal.len() - JOURNAL_CAP + 1;
                    journal.drain(0..drop);
                    self.journal_dropped += drop as u64;
                }
                journal.push(JournaledCommand {
                    tick: ctx.frame.0,
                    cmd: cmd.clone(),
                });
            }
        }
        for cmd in batch.drain(..) {
            match cmd {
                Command::Spawn(n) => {
                    let mut handles = Vec::with_capacity(n);
                    for _ in 0..n {
                        let e = world.spawn();
                        handles.push(e);
                        let r1 = self.rand();
                        let r2 = self.rand();
                        world.insert(
                            e,
                            Position {
                                x: (r1 % 800) as f32,
                                y: (r2 % 600) as f32,
                            },
                        );
                        world.insert(
                            e,
                            Velocity {
                                vx: ((r1 % 200) as f32 - 100.0) * 0.01,
                                vy: ((r2 % 200) as f32 - 100.0) * 0.01,
                            },
                        );
                    }
                    // The RNG stream is untouched by bookkeeping, so the
                    // handle order (and thus replay) is identical with or
                    // without this extension.
                    world
                        .resource_mut::<SpawnedThisFrame>()
                        .expect("reset at frame start")
                        .0
                        .extend(handles);
                    self.processed += 1;
                }
                Command::Clear => {
                    world.clear();
                    self.processed += 1;
                }
                Command::SetGravity(g) => {
                    world.insert_resource(Gravity(g));
                    self.processed += 1;
                }
                Command::Teleport(dx, dy) => {
                    world.for_each_mut::<Position>(|_e, p| {
                        p.x += dx;
                        p.y += dy;
                    });
                    self.processed += 1;
                }
                Command::Count => {
                    let entities = world.len();
                    world.insert_resource(Stats { entities });
                    self.processed += 1;
                }
                Command::SetSpeed(k) => {
                    world.for_each_mut::<Velocity>(|_e, v| {
                        v.vx *= k;
                        v.vy *= k;
                    });
                    self.processed += 1;
                }
                Command::Nudge { entity, fx, fy } => {
                    // Additive on the target's velocity only. A dead
                    // handle (despawned, cleared, stale generation) is a
                    // deterministic no-op — the command still executed,
                    // it just had nothing to land on.
                    if let Some(v) = world.get_mut::<Velocity>(entity) {
                        v.vx += fx;
                        v.vy += fy;
                    }
                    self.processed += 1;
                }
                Command::Unknown(_) => {
                    self.rejected += 1;
                }
            }
        }
    }
}

impl Default for InferSystem {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oriera_common::{ComputeGrant, FrameIndex, Grants, Timestamp};

    fn ctx() -> FrameCtx<'static> {
        FrameCtx {
            frame: FrameIndex(0),
            dt: 0.0,
            now: Timestamp(0),
            grants: Grants::EMPTY,
            rng: None,
        }
    }

    /// A context where `infer` is managed at the given throttle. The
    /// one-entry table is leaked: test-only, bounded by the number of
    /// distinct throttles exercised (a handful).
    fn throttled(t: f32) -> FrameCtx<'static> {
        let entries = Box::leak(
            vec![(
                "infer".to_string(),
                ComputeGrant {
                    share_ms: 1.0,
                    throttle: t,
                },
            )]
            .into_boxed_slice(),
        );
        FrameCtx {
            frame: FrameIndex(0),
            dt: 0.0,
            now: Timestamp(0),
            grants: Grants::new(entries),
            rng: None,
        }
    }

    #[test]
    fn spawn_command_creates_entities() {
        let mut world = World::new();
        let mut sys = InferSystem::new();
        sys.submit(Command::Spawn(50));
        sys.run(&ctx(), &mut world);
        assert_eq!(world.len(), 50);
        assert_eq!(world.query::<Position>().count(), 50);
        assert_eq!(sys.processed, 1);
        assert!(sys.queue.is_empty());
    }

    #[test]
    fn clear_and_gravity_commands_touch_the_world() {
        let mut world = World::new();
        let mut sys = InferSystem::new();
        sys.submit(Command::Spawn(10));
        sys.run(&ctx(), &mut world);
        assert_eq!(world.len(), 10);

        sys.submit(Command::Clear);
        sys.submit(Command::SetGravity(9.8));
        sys.run(&ctx(), &mut world);
        assert!(world.is_empty());
        assert_eq!(world.resource::<Gravity>().map(|g| g.0), Some(9.8));
        assert_eq!(sys.processed, 3);
    }

    #[test]
    fn unknown_commands_are_rejected_not_executed() {
        let mut world = World::new();
        let mut sys = InferSystem::new();
        sys.submit(Command::Unknown("make me a sandwich".into()));
        sys.run(&ctx(), &mut world);
        assert_eq!(world.len(), 0);
        assert_eq!(sys.processed, 0);
        assert_eq!(sys.rejected, 1);
    }

    #[test]
    fn spawns_are_deterministic() {
        let run = || {
            let mut world = World::new();
            let mut sys = InferSystem::new();
            sys.submit(Command::Spawn(5));
            sys.run(&ctx(), &mut world);
            world
                .query::<Position>()
                .map(|(_e, p)| (p.x, p.y))
                .collect::<Vec<_>>()
        };
        assert_eq!(run(), run());
    }

    #[test]
    fn teleport_shifts_every_position() {
        let mut world = World::new();
        let e1 = world.spawn();
        world.insert(e1, Position { x: 10.0, y: 20.0 });
        let e2 = world.spawn();
        world.insert(e2, Position { x: 0.0, y: 0.0 });

        let mut sys = InferSystem::new();
        sys.submit(Command::Teleport(5.0, -2.0));
        sys.run(&ctx(), &mut world);

        assert_eq!(world.get::<Position>(e1).unwrap().x, 15.0);
        assert_eq!(world.get::<Position>(e1).unwrap().y, 18.0);
        assert_eq!(world.get::<Position>(e2).unwrap().x, 5.0);
    }

    #[test]
    fn count_writes_stats_without_touching_entities() {
        let mut world = World::new();
        let mut sys = InferSystem::new();
        sys.submit(Command::Spawn(7));
        sys.run(&ctx(), &mut world);

        sys.submit(Command::Count);
        sys.run(&ctx(), &mut world);
        assert_eq!(world.resource::<Stats>().map(|s| s.entities), Some(7));
        assert_eq!(world.len(), 7); // unchanged
    }

    #[test]
    fn set_speed_scales_velocities() {
        let mut world = World::new();
        let e = world.spawn();
        world.insert(e, Velocity { vx: 1.0, vy: -3.0 });

        let mut sys = InferSystem::new();
        sys.submit(Command::SetSpeed(2.0));
        sys.run(&ctx(), &mut world);

        let v = world.get::<Velocity>(e).unwrap();
        assert_eq!(v.vx, 2.0);
        assert_eq!(v.vy, -6.0);
    }

    #[test]
    fn frame_budget_spreads_a_command_flood() {
        let mut world = World::new();
        let mut sys = InferSystem::with_frame_budget(8);
        // Alternate kinds so nothing coalesces — this test measures the
        // frame budget in isolation (coalescing has its own tests).
        for i in 0..10 {
            sys.submit(Command::Spawn(1));
            sys.submit(Command::SetGravity(1.0 + i as f32));
        }
        assert_eq!(sys.pending(), 20);
        assert_eq!(sys.max_pending, 20); // high-water mark of the burst
        assert_eq!(sys.coalesced, 0);

        sys.run(&ctx(), &mut world);
        assert_eq!(sys.processed, 8);
        assert_eq!(sys.deferred, 12); // 12 deferral events this frame
        assert_eq!(world.len(), 4); // 4 spawns in the first 8 commands
        assert_eq!(sys.pending(), 12);

        // Subsequent frames drain the rest.
        sys.run(&ctx(), &mut world);
        sys.run(&ctx(), &mut world);
        assert_eq!(sys.processed, 20);
        assert_eq!(sys.pending(), 0);
        assert_eq!(world.len(), 10);
        // Frame 2 deferred 4 more (12 leftovers, budget 8): 12+4 events.
        assert_eq!(sys.deferred, 16);
        // High-water mark survives the drain — it is a max, not a level.
        assert_eq!(sys.max_pending, 20);
    }

    #[test]
    fn default_budget_covers_typical_bursts() {
        let mut world = World::new();
        let mut sys = InferSystem::new();
        // Mixed kinds: a same-kind burst would coalesce (by design) and
        // this test would measure the merge, not the budget.
        for i in 0..DEFAULT_FRAME_BUDGET {
            sys.submit(if i % 2 == 0 {
                Command::Count
            } else {
                Command::SetGravity(i as f32)
            });
        }
        sys.run(&ctx(), &mut world);
        assert_eq!(sys.processed, DEFAULT_FRAME_BUDGET as u64);
        assert_eq!(sys.deferred, 0);
        assert_eq!(sys.coalesced, 0);
    }

    #[test]
    fn usage_meter_accumulates_across_calls() {
        let mut meter = UsageMeter::default();
        let p = RuleProvider::new();
        p.complete(&[ChatMessage::user("聊聊咖啡豆")]).unwrap();
        meter.record(p.last_usage());
        p.complete(&[ChatMessage::user("引擎跑通了吗")]).unwrap();
        meter.record(p.last_usage());
        assert_eq!(meter.calls, 2);
        assert!(meter.total.total() > 0);
    }

    // ---- v1-a/v1-b: InferWaitMeter ----

    #[test]
    fn wait_meter_split_sync_async_and_by_system() {
        let mut meter = InferWaitMeter::default();
        assert_eq!(meter.wait_ms(), 0.0);
        meter.record_sync("l9-cognition", 5_000);
        meter.record_sync("l9-cognition", 2_500);
        meter.record_async("l9-director", 8_000);
        assert_eq!(meter.sync_wait_us("l9-cognition"), 7_500);
        assert_eq!(meter.async_wait_us("l9-director"), 8_000);
        assert_eq!(meter.wait_ms(), 15.5);

        // Drain returns only async, per system, and clears that bucket.
        let drained = meter.drain_async();
        assert_eq!(drained, vec![("l9-director".to_string(), 8_000)]);
        assert_eq!(meter.async_wait_us("l9-director"), 0);
        // Sync wait survives the async drain (observability bucket untouched).
        assert_eq!(meter.sync_wait_us("l9-cognition"), 7_500);
        assert!(meter.drain_async().is_empty());
    }

    #[test]
    fn wait_meter_saturates_instead_of_wrapping() {
        let mut meter = InferWaitMeter::default();
        meter.record_async("l9-cognition", u64::MAX);
        meter.record_async("l9-cognition", 1);
        assert_eq!(meter.async_wait_us("l9-cognition"), u64::MAX);
    }

    #[test]
    fn zero_wait_records_no_entry() {
        let mut meter = InferWaitMeter::default();
        meter.record_sync("l9-cognition", 0);
        meter.record_async("l9-director", 0);
        assert_eq!(meter.wait_ms(), 0.0);
        assert!(meter.drain_async().is_empty());
    }

    // ---- v0.7 B5: CostMeter (PLAN-deepseek-upgrade) ----

    fn deepseek_price() -> ModelPrice {
        ModelPrice {
            currency: "USD",
            prompt_micro_per_m: 150_000,
            completion_micro_per_m: 600_000,
            cached_micro_per_m: 3_000,
        }
    }

    #[test]
    fn inference_fingerprints_are_stable_and_input_sensitive() {
        use crate::provider::{prompt_fingerprint, response_fingerprint};
        let msgs = [ChatMessage::system("系统词"), ChatMessage::user("输入")];
        let a = prompt_fingerprint("deepseek-chat", Some(7), &msgs);
        let b = prompt_fingerprint("deepseek-chat", Some(7), &msgs);
        assert_eq!(a, b, "same input → same fingerprint");
        assert_ne!(
            prompt_fingerprint("deepseek-chat", None, &msgs),
            a,
            "seed matters"
        );
        assert_ne!(
            prompt_fingerprint("deepseek-chat", Some(7), &[ChatMessage::user("变了")]),
            a,
            "content matters"
        );
        assert_ne!(
            response_fingerprint("回复甲"),
            response_fingerprint("回复乙")
        );
        assert_eq!(
            response_fingerprint("回复甲"),
            response_fingerprint("回复甲")
        );
    }

    #[test]
    fn with_seed_pins_the_spawn_rng_replay() {
        // #102 (#84): same seed + same stream → identical spawns;
        // different seeds must diverge (此前种子是私有常量，复现只是
        // 碰巧共享同一个硬编码值)。
        fn run(seed: u64) -> (u64, u64) {
            let mut sys = InferSystem::with_seed(seed);
            assert_eq!(sys.seed(), seed, "seed getter reports the pinned seed");
            let mut world = World::new();
            let ctx = FrameCtx {
                frame: oriera_common::FrameIndex(0),
                dt: 1.0 / 60.0,
                now: oriera_common::Timestamp(0),
                grants: oriera_common::Grants::EMPTY,
                rng: None,
            };
            sys.submit(Command::Spawn(25));
            sys.submit(Command::Spawn(30));
            sys.run(&ctx, &mut world);
            // run 后 seed() 是 LCG 推进后的当前态——同 seed 双跑推进后的
            // 状态也必须一致（run-ledger 可从该状态恢复续放）。
            (sys.seed(), world.state_hash())
        }
        let (seed_end_a, h_a) = run(0xABCD);
        let (seed_end_a2, h_a2) = run(0xABCD);
        let (_, h_b) = run(0xABCD + 1);
        assert_eq!(seed_end_a, seed_end_a2, "same seed → same RNG end state");
        assert_eq!(h_a, h_a2, "same seed → identical world state");
        assert_ne!(h_a, h_b, "different seeds → diverged spawns");
    }

    #[test]
    fn journal_records_executed_ticks_without_touching_the_world() {
        fn run(journal: bool) -> (u64, Option<Vec<(u64, Command)>>) {
            let mut sys = if journal {
                InferSystem::new().with_journal()
            } else {
                InferSystem::new()
            };
            let mut world = World::new();
            for f in 0..3u64 {
                if f == 0 {
                    sys.submit(Command::Spawn(2));
                }
                if f == 2 {
                    sys.submit(Command::SetGravity(1.0));
                }
                let ctx = FrameCtx {
                    frame: oriera_common::FrameIndex(f),
                    dt: 1.0 / 60.0,
                    now: oriera_common::Timestamp(0),
                    grants: oriera_common::Grants::EMPTY,
                    rng: None,
                };
                sys.run(&ctx, &mut world);
            }
            (
                world.state_hash(),
                sys.journal()
                    .map(|j| j.iter().map(|e| (e.tick, e.cmd.clone())).collect()),
            )
        }
        let (h_on, journaled) = run(true);
        let (h_off, journal_off) = run(false);
        assert_eq!(h_on, h_off, "journaling is observation, not behavior");
        assert_eq!(journal_off, None, "off by default: zero cost");
        let journaled = journaled.expect("journal on");
        assert_eq!(journaled.len(), 2, "one entry per executed command");
        assert_eq!(journaled[0].0, 0, "execution tick, not append order");
        assert_eq!(journaled[1].0, 2);
        assert!(matches!(journaled[0].1, Command::Spawn(2)));
        assert!(matches!(journaled[1].1, Command::SetGravity(_)));
    }

    #[test]
    fn inference_ledger_is_bounded_and_matches_entrywise() {
        let mut ledger = InferenceLedger::default();
        for i in 0..(LEDGER_CAP + 10) {
            ledger.record(
                DeterminismLevel::Strict,
                i as u64,
                i as u64 * 2,
                "rule:rule-v1",
            );
        }
        assert_eq!(ledger.entries.len(), LEDGER_CAP, "bounded, never unbounded");
        assert_eq!(ledger.entries[0].prompt, 10, "oldest dropped");
        assert!(ledger.matches(&ledger.clone()));
        let mut drifted = ledger.clone();
        drifted.entries[3].response ^= 1;
        assert!(!ledger.matches(&drifted));
    }

    #[test]
    fn cost_meter_prices_a_cache_heavy_call_exactly() {
        let mut m = CostMeter::default();
        // 1M prompt (90% cached), 100k completion, deepseek dated price.
        m.record(
            TokenUsage {
                prompt: 1_000_000,
                completion: 100_000,
                cached: 900_000,
            },
            Some(&deepseek_price()),
        );
        // miss 100k × $0.15/M + 100k × $0.60/M = $0.015 + $0.06 = $0.075
        assert_eq!(m.total_micro(), 75_000);
        assert_eq!(m.display(), "$0.0750");
        // saved: 900k × ($0.15 − $0.003)/M = $0.1323
        assert_eq!(m.saved_micro(), 132_300);
        assert_eq!(m.currency, "USD");
        assert_eq!(m.unpriced_calls, 0);
        assert!(!m.mixed_currency);
    }

    #[test]
    fn cost_meter_never_truncates_small_calls_prematurely() {
        let mut m = CostMeter::default();
        let price = deepseek_price();
        // Ten tiny calls: 33 billed tokens each. Per-call truncation
        // would read 10 × 4µ = 40µ; the numerator accumulator keeps the
        // true 49.5µ → 49µ.
        for _ in 0..10 {
            m.record(
                TokenUsage {
                    prompt: 33,
                    completion: 0,
                    cached: 0,
                },
                Some(&price),
            );
        }
        assert_eq!(m.total_micro(), 49);
    }

    #[test]
    fn unpriced_and_mixed_currency_are_counted_not_invented() {
        let mut m = CostMeter::default();
        m.record(TokenUsage::ZERO, None);
        assert_eq!(m.unpriced_calls, 1);
        assert_eq!(m.display(), "—", "nothing valued yet");

        m.record(
            TokenUsage {
                prompt: 1_000_000,
                completion: 0,
                cached: 0,
            },
            Some(&deepseek_price()),
        );
        let eur = ModelPrice {
            currency: "EUR",
            prompt_micro_per_m: 100_000,
            completion_micro_per_m: 300_000,
            cached_micro_per_m: 10_000,
        };
        m.record(
            TokenUsage {
                prompt: 1_000_000,
                completion: 0,
                cached: 0,
            },
            Some(&eur),
        );
        assert!(m.mixed_currency);
        // The EUR call is flagged and excluded, not FX-guessed.
        assert_eq!(m.total_micro(), 150_000);
        assert_eq!(m.calls, 3);
    }

    #[test]
    fn allocator_throttle_shrinks_the_runtime_budget() {
        let mut world = World::new();
        let mut sys = InferSystem::with_frame_budget(8);
        for i in 0..4 {
            sys.submit(Command::Spawn(1));
            sys.submit(Command::SetGravity(1.0 + i as f32));
        }
        // Half throttle: 8 submitted × 0.5 → 4 run this frame.
        sys.run(&throttled(0.5), &mut world);
        assert_eq!(sys.processed, 4);
        assert_eq!(sys.pending(), 4);

        // Full throttle: back to the configured cap.
        for i in 0..4 {
            sys.submit(Command::Spawn(1));
            sys.submit(Command::SetGravity(10.0 + i as f32));
        }
        sys.run(&ctx(), &mut world);
        assert_eq!(sys.processed, 12); // 4 + 8
    }

    #[test]
    fn throttled_queue_never_starves_below_one_command() {
        let mut world = World::new();
        let mut sys = InferSystem::with_frame_budget(8);
        for i in 0..5 {
            sys.submit(if i % 2 == 0 {
                Command::Count
            } else {
                Command::SetGravity(i as f32)
            });
        }
        // Even a near-zero throttle keeps the queue moving.
        sys.run(&throttled(0.0), &mut world);
        assert_eq!(sys.processed, 1);
        assert_eq!(sys.pending(), 4);
    }

    #[test]
    fn adjacent_spawns_coalesce_bit_identically() {
        // World outcome AND the LCG stream must be identical to running
        // the commands unmerged — proven by direct comparison against
        // a system that never coalesces (commands interleaved).
        let run = |coalesced: bool| {
            let mut world = World::new();
            let mut sys = InferSystem::new();
            sys.submit(Command::Spawn(5));
            if !coalesced {
                sys.run(&ctx(), &mut world); // force execution between submits
            }
            sys.submit(Command::Spawn(3));
            sys.run(&ctx(), &mut world);
            if coalesced {
                sys.run(&ctx(), &mut world);
            }
            (
                world
                    .query::<Position>()
                    .map(|(_e, p)| (p.x.to_bits(), p.y.to_bits()))
                    .collect::<Vec<_>>(),
                sys.processed,
            )
        };
        let (merged_world, _) = run(true);
        let (plain_world, _) = run(false);
        assert_eq!(merged_world.len(), 8);
        assert_eq!(merged_world, plain_world); // bit-identical entities
    }

    #[test]
    fn duplicate_gravity_and_count_coalesce() {
        let mut world = World::new();
        let mut sys = InferSystem::new();
        sys.submit(Command::SetGravity(9.8));
        sys.submit(Command::SetGravity(1.6)); // overwrites before execution
        sys.submit(Command::Count);
        sys.submit(Command::Count); // second count is pure waste
        assert_eq!(sys.pending(), 2); // 4 submissions → 2 commands
        assert_eq!(sys.coalesced, 2);
        sys.run(&ctx(), &mut world);
        assert_eq!(world.resource::<Gravity>().map(|g| g.0), Some(1.6));
        assert!(world.resource::<Stats>().is_some());
    }

    #[test]
    fn float_sensitive_commands_are_never_merged() {
        let mut sys = InferSystem::new();
        sys.submit(Command::Teleport(0.1, 0.0));
        sys.submit(Command::Teleport(0.2, 0.0));
        sys.submit(Command::SetSpeed(2.0));
        sys.submit(Command::SetSpeed(2.0)); // *4, not idempotent
        assert_eq!(sys.pending(), 4);
        assert_eq!(sys.coalesced, 0);
    }

    #[test]
    fn different_command_kinds_do_not_coalesce_across_the_tail() {
        let mut sys = InferSystem::new();
        sys.submit(Command::Spawn(5));
        sys.submit(Command::Count); // must run AFTER the spawn lands
        sys.submit(Command::Spawn(2)); // tail is Count, not Spawn
        assert_eq!(sys.pending(), 3);
        assert_eq!(sys.coalesced, 0);
    }

    // ---- #69: per-entity command vocabulary ----

    #[test]
    fn nudge_moves_only_the_targeted_entity() {
        let mut world = World::new();
        let mut sys = InferSystem::new();
        sys.submit(Command::Spawn(3));
        sys.run(&ctx(), &mut world);
        let handles = world.resource::<SpawnedThisFrame>().unwrap().0.clone();
        assert_eq!(handles.len(), 3, "spawn exposes its handles");

        let before: Vec<(f32, f32)> = handles
            .iter()
            .map(|&e| {
                let v = world.get::<Velocity>(e).unwrap();
                (v.vx, v.vy)
            })
            .collect();

        let target = handles[1];
        sys.submit(Command::Nudge {
            entity: target,
            fx: 0.5,
            fy: -0.25,
        });
        sys.run(&ctx(), &mut world);

        for (i, &e) in handles.iter().enumerate() {
            let v = world.get::<Velocity>(e).unwrap();
            if e == target {
                assert_eq!((v.vx, v.vy), (before[i].0 + 0.5, before[i].1 - 0.25));
            } else {
                assert_eq!((v.vx, v.vy), before[i], "only the target may move");
            }
        }
        // Positions are untouched — Nudge is an impulse, not a teleport.
        assert_eq!(sys.processed, 2);
    }

    #[test]
    fn spawned_this_frame_resets_each_frame() {
        let mut world = World::new();
        let mut sys = InferSystem::new();
        sys.submit(Command::Spawn(5));
        sys.run(&ctx(), &mut world);
        assert_eq!(world.resource::<SpawnedThisFrame>().unwrap().0.len(), 5);

        // A frame with no spawns must read empty — never stale handles.
        sys.run(&ctx(), &mut world);
        assert!(world.resource::<SpawnedThisFrame>().unwrap().0.is_empty());

        // Two Spawn commands in one frame accumulate into one list.
        sys.submit(Command::Spawn(2));
        sys.submit(Command::Count); // interleave so nothing coalesces
        sys.submit(Command::Spawn(3));
        sys.run(&ctx(), &mut world);
        assert_eq!(world.resource::<SpawnedThisFrame>().unwrap().0.len(), 5);
    }

    #[test]
    fn nudge_never_coalesces() {
        let mut sys = InferSystem::new();
        let e = Entity {
            index: 0,
            generation: 0,
        };
        sys.submit(Command::Nudge {
            entity: e,
            fx: 0.1,
            fy: 0.0,
        });
        sys.submit(Command::Nudge {
            entity: e,
            fx: 0.2,
            fy: 0.0,
        });
        assert_eq!(sys.pending(), 2, "float-sensitive: never merged");
        assert_eq!(sys.coalesced, 0);
    }

    #[test]
    fn nudge_on_a_dead_handle_is_a_deterministic_noop() {
        let mut world = World::new();
        let mut sys = InferSystem::new();
        sys.submit(Command::Spawn(1));
        sys.run(&ctx(), &mut world);
        let stale = world.resource::<SpawnedThisFrame>().unwrap().0[0];

        sys.submit(Command::Clear);
        sys.run(&ctx(), &mut world); // generations bumped: stale now dead

        sys.submit(Command::Nudge {
            entity: stale,
            fx: 1.0,
            fy: 1.0,
        });
        sys.run(&ctx(), &mut world);
        assert_eq!(sys.processed, 3); // executed, nothing to land on
        assert_eq!(sys.rejected, 0);
        assert!(world.is_empty());
    }

    #[test]
    fn spawn_then_nudge_replays_bit_identically() {
        let run = || {
            let mut world = World::new();
            let mut sys = InferSystem::new();
            sys.submit(Command::Spawn(4));
            sys.run(&ctx(), &mut world);
            let handles = world.resource::<SpawnedThisFrame>().unwrap().0.clone();
            sys.submit(Command::Nudge {
                entity: handles[0],
                fx: 0.3,
                fy: 0.7,
            });
            sys.submit(Command::Nudge {
                entity: handles[2],
                fx: -0.1,
                fy: 0.0,
            });
            sys.run(&ctx(), &mut world);
            (
                handles, // entity sequence
                world
                    .query::<Velocity>()
                    .map(|(_e, v)| (v.vx.to_bits(), v.vy.to_bits()))
                    .collect::<Vec<_>>(), // final state, bit for bit
            )
        };
        let (h1, s1) = run();
        let (h2, s2) = run();
        assert_eq!(h1, h2, "entity sequence replays identically");
        assert_eq!(s1, s2, "final velocities bit-identical");
    }

    #[test]
    fn cost_meter_saved_side_never_exceeds_the_whole_call() {
        let mut m = CostMeter::default();
        // A lying vendor reports cached=999 against prompt=100: spent
        // clamps to zero via billed_prompt, and the savings side must
        // price at most the whole prompt — never 999 tokens worth.
        m.record(
            TokenUsage {
                prompt: 100,
                completion: 0,
                cached: 999,
            },
            Some(&deepseek_price()),
        );
        assert_eq!(m.total_micro(), 0);
        // 100 cached × ($0.15 − $0.003)/M = $0.0147
        assert_eq!(m.saved_micro(), 14);
    }

    #[test]
    fn price_for_label_joins_meter_labels_back_to_preset_rows() {
        // HttpProvider::id() is "kind:model" — the resolver is the
        // bridge from meter labels to registered prices.
        let ds = price_for_label("openai-compat:deepseek-chat").expect("deepseek priced");
        assert_eq!(ds.currency, "USD");
        let oai = price_for_label("openai-compat:gpt-4o-mini").expect("openai priced");
        assert_eq!(oai.cached_micro_per_m, 75_000);
        // Unpriced rows and garbage labels read unpriced — never guessed.
        assert!(price_for_label("zhipu:glm-4-flash").is_none());
        assert!(price_for_label("openai-compat:rule-v1").is_none());
        assert!(price_for_label("rule:rule-v1").is_none());
        assert!(price_for_label("no-colon-here").is_none());
    }

    #[test]
    fn display_marks_mixed_currency_ledgers() {
        let mut m = CostMeter::default();
        m.record(
            TokenUsage {
                prompt: 1_000_000,
                completion: 0,
                cached: 0,
            },
            Some(&deepseek_price()),
        );
        let eur = ModelPrice {
            currency: "EUR",
            prompt_micro_per_m: 100_000,
            completion_micro_per_m: 300_000,
            cached_micro_per_m: 10_000,
        };
        m.record(
            TokenUsage {
                prompt: 1_000_000,
                completion: 0,
                cached: 0,
            },
            Some(&eur),
        );
        assert!(m.display().starts_with("[mixed] "), "{}", m.display());
    }
}
