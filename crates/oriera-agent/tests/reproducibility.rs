//! #84 acceptance: two offline runs with the same seed are bit-identical,
//! including the frame random stream and the world hash; systems that
//! ignore the stream are unaffected by the seed (additive default).
//!
//! This drives the real stack — `Scheduler` (fixed dt + `with_rng`) →
//! `InferSystem::with_seed` → `PhysicsSystem` — not a mock, so it fails
//! the day any layer starts reading system randomness behind our back.

use std::cell::RefCell;
use std::rc::Rc;

use oriera_core::{FrameCtx, Scheduler, System};
use oriera_ecs::{Entity, World};
use oriera_infer::{Command, InferSystem, SpawnedThisFrame};
use oriera_subsys::{Gravity, PhysicsSystem, TimeScale};

const DT: f32 = 1.0 / 60.0;
const FRAMES: u64 = 120;

#[derive(Default, Clone)]
struct Trace {
    draws: Vec<u64>,
    hashes: Vec<u64>,
}

struct Sim {
    infer: InferSystem,
    physics: PhysicsSystem,
    drift: bool,
    first: Option<Entity>,
    trace: Rc<RefCell<Trace>>,
}

impl System<World> for Sim {
    fn name(&self) -> &str {
        "sim"
    }

    fn run(&mut self, ctx: &FrameCtx, world: &mut World) {
        let tick = ctx.frame.0;
        if tick == 0 {
            self.infer.submit(Command::Spawn(6));
        }
        if self.drift && tick == 30 {
            let rng = ctx.rng.expect("scheduler must hand out a stream");
            let fx = rng.below(1000) as f32 / 1000.0 - 0.5;
            self.infer.submit(Command::Nudge {
                entity: self.first.expect("spawned on tick 0"),
                fx,
                fy: 0.0,
            });
        }
        self.infer.run(ctx, world);
        if tick == 0 {
            self.first = world
                .resource::<SpawnedThisFrame>()
                .and_then(|s| s.0.first().copied());
        }
        self.physics.run(ctx, world);

        let mut trace = self.trace.borrow_mut();
        trace.draws.push(ctx.rng.expect("seeded").next_u64());
        trace.hashes.push(world.state_hash());
    }
}

fn build_world() -> World {
    let mut world = World::new();
    world.insert_resource(Gravity(9.8));
    world.insert_resource(TimeScale(1.0));
    world
}

/// Run one 120-frame offline session. `drift` makes the sim *consume*
/// the frame stream (one nudge at tick 30); without it the stream is
/// drawn but never fed back into the world.
fn run(seed: u64, drift: bool) -> Trace {
    let trace = Rc::new(RefCell::new(Trace::default()));
    let mut sched = Scheduler::new().with_fixed_dt(DT).with_rng(seed);
    sched.add_system(Box::new(Sim {
        infer: InferSystem::with_seed(0x5EED_5EED),
        physics: PhysicsSystem::new(800.0, 600.0),
        drift,
        first: None,
        trace: trace.clone(),
    }));
    let mut world = build_world();
    for _ in 0..FRAMES {
        sched.tick(&mut world);
    }
    // One draw per frame through Sim, plus the tick-30 nudge when drifting.
    assert_eq!(sched.rng().draws(), FRAMES + u64::from(drift));
    let out = trace.borrow().clone();
    out
}

#[test]
fn same_seed_two_runs_are_bit_identical() {
    let a = run(7, false);
    let b = run(7, false);
    assert_eq!(a.draws, b.draws, "frame stream must match draw for draw");
    assert_eq!(a.hashes, b.hashes, "world hash must match frame by frame");
}

#[test]
fn different_seed_changes_the_stream_but_not_seed_agnostic_systems() {
    let a = run(7, false);
    let b = run(8, false);
    assert_ne!(a.draws, b.draws, "different seeds → different stream");
    assert_eq!(
        a.hashes, b.hashes,
        "a system that never feeds rng back must be seed-agnostic"
    );
}

#[test]
fn consumer_of_the_stream_replays_and_differentiates_by_seed() {
    let a = run(7, true);
    let b = run(7, true);
    let c = run(8, true);
    assert_eq!(a.hashes, b.hashes, "same seed → same nudged trajectory");
    assert_ne!(a.hashes, c.hashes, "different seed → different trajectory");
    // And the drift actually changed the world vs the stream-ignoring run.
    assert_ne!(a.hashes, run(7, false).hashes);
}

#[test]
fn frame_count_matches_the_session() {
    let trace = run(3, true);
    assert_eq!(trace.hashes.len() as u64, FRAMES);
    assert_eq!(trace.draws.len() as u64, FRAMES);
}
