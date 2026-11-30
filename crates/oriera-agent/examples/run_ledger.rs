//! run_ledger — 录制一次 run → 落盘 → 按 `oriera.run-ledger/1` 逐帧回放（#166）。
//!
//! 场景 `cafe-particles`：6 个粒子 + 一条命令脚本（spawn / nudge / gravity /
//! teleport / speed / 二次 spawn），固定 dt = 1/60，同步路径。录制的是
//! **执行序**（预算延迟、合并之后真正进帧的命令，带执行帧号），不是应用
//! 提交序；回放重建同一世界、按 tick 重投命令、逐帧断言 `state_hash`，
//! 不一致时报出首个分歧帧。
//!
//! 用法：
//!   run_ledger --record out.json [--frames 120] [--seed 7]
//!   run_ledger --replay out.json
//!
//! 退出码：0 成功；1 回放分歧 / 文件损坏；2 参数错误。

use oriera_agent::parse;
use oriera_agent::run_ledger::{parse_hex_u32, parse_hex_u64, LedgerState, Recording, RunLedger};
use oriera_core::{FrameCtx, System};
use oriera_ecs::{Entity, World};
use oriera_infer::{Command, InferSystem, SpawnedThisFrame};
use oriera_subsys::{Gravity, PhysicsSystem, TimeScale};

const SCENARIO: &str = "cafe-particles";
const DT: f32 = 1.0 / 60.0;

fn usage() -> ! {
    eprintln!(
        "usage:\n  run_ledger --record out.json [--frames 120] [--seed 7]\n  run_ledger --replay out.json"
    );
    std::process::exit(2);
}

fn ctx(tick: u64) -> FrameCtx<'static> {
    FrameCtx {
        frame: oriera_common::FrameIndex(tick),
        dt: DT,
        now: oriera_common::Timestamp(0),
        grants: oriera_common::Grants::EMPTY,
        rng: None,
    }
}

fn build_world() -> World {
    let mut world = World::new();
    world.insert_resource(Gravity(9.8));
    world.insert_resource(TimeScale(1.0));
    world
}

/// The scripted input stream. Replay never calls this — it feeds the
/// journal back — but record uses it so the run is not empty.
fn script(tick: u64, handles: &[Entity]) -> Vec<Command> {
    match tick {
        0 => vec![parse("spawn 6 particles")],
        20 => handles
            .get(2)
            .map(|e| Command::Nudge {
                entity: *e,
                fx: 0.3,
                fy: -0.2,
            })
            .into_iter()
            .collect(),
        40 => vec![parse("set gravity to 4.0")],
        60 => vec![parse("teleport 5 -3")],
        80 => vec![parse("speed 1.5")],
        100 => vec![parse("spawn 2 particles")],
        _ => Vec::new(),
    }
}

fn record(frames: u64, seed: u64) -> RunLedger {
    let mut world = build_world();
    let mut infer = InferSystem::new().with_journal();
    let infer_seed = infer.seed();
    let mut physics = PhysicsSystem::new(800.0, 600.0);
    let mut handles: Vec<Entity> = Vec::new();
    let mut states = Vec::with_capacity(frames as usize);

    for tick in 0..frames {
        for cmd in script(tick, &handles) {
            infer.submit(cmd);
        }
        let c = ctx(tick);
        infer.run(&c, &mut world);
        if tick == 0 {
            handles = world
                .resource::<SpawnedThisFrame>()
                .map(|s| s.0.clone())
                .unwrap_or_default();
        }
        physics.run(&c, &mut world);
        states.push(LedgerState {
            tick,
            hash: format!("{:016x}", world.state_hash()),
        });
    }

    let target = format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS);
    let rec = Recording {
        scenario: SCENARIO,
        frames,
        dt: DT,
        seed,
        infer_seed,
        level: "strict",
        journal_dropped: infer.journal_dropped(),
    };
    RunLedger::from_recording(
        &rec,
        infer.journal().unwrap_or(&[]),
        states,
        env!("CARGO_PKG_VERSION"),
        &target,
    )
}

fn replay(ledger: &RunLedger) -> Result<u64, String> {
    if ledger.run.scenario != SCENARIO {
        return Err(format!(
            "unknown scenario {:?} (this driver builds {SCENARIO:?})",
            ledger.run.scenario
        ));
    }
    let dt = f32::from_bits(parse_hex_u32(&ledger.run.dt_bits)?);
    let infer_seed = parse_hex_u64(&ledger.run.infer_seed)?;

    let mut world = build_world();
    let mut infer = InferSystem::with_seed(infer_seed);
    let mut physics = PhysicsSystem::new(800.0, 600.0);
    let mut next = 0usize;

    for tick in 0..ledger.run.frames {
        while next < ledger.commands.len() && ledger.commands[next].tick == tick {
            infer.submit(ledger.commands[next].op.to_command());
            next += 1;
        }
        let c = FrameCtx {
            frame: oriera_common::FrameIndex(tick),
            dt,
            now: oriera_common::Timestamp(0),
            grants: oriera_common::Grants::EMPTY,
            rng: None,
        };
        infer.run(&c, &mut world);
        physics.run(&c, &mut world);
        let got = format!("{:016x}", world.state_hash());
        let want = &ledger.states[tick as usize].hash;
        if &got != want {
            return Err(format!(
                "first divergence at tick {tick}: ledger {want}, replay {got}"
            ));
        }
    }
    if next != ledger.commands.len() {
        return Err(format!(
            "{} command(s) recorded past the last frame",
            ledger.commands.len() - next
        ));
    }
    Ok(ledger.run.frames)
}

fn main() {
    let mut mode: Option<&'static str> = None;
    let mut path: Option<String> = None;
    let mut frames: u64 = 120;
    let mut seed: u64 = 7;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--record" => {
                mode = Some("record");
                path = Some(args.next().unwrap_or_else(|| usage()));
            }
            "--replay" => {
                mode = Some("replay");
                path = Some(args.next().unwrap_or_else(|| usage()));
            }
            "--frames" => {
                frames = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| usage())
            }
            "--seed" => {
                seed = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| usage())
            }
            "-h" | "--help" => usage(),
            other => {
                eprintln!("unknown argument: {other}");
                usage();
            }
        }
    }
    let path = path.unwrap_or_else(|| usage());

    match mode {
        Some("record") => {
            let ledger = record(frames, seed);
            let json = ledger
                .to_json()
                .unwrap_or_else(|e| panic!("serialize ledger: {e}"));
            std::fs::write(&path, json).unwrap_or_else(|e| panic!("write {path}: {e}"));
            println!(
                "recorded {} frames, {} commands (execution order), infer_seed={} -> {path}",
                ledger.run.frames,
                ledger.commands.len(),
                ledger.run.infer_seed
            );
        }
        Some("replay") => {
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
                eprintln!("read {path}: {e}");
                std::process::exit(2);
            });
            let ledger = match RunLedger::from_json(&text) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("invalid ledger {path}: {e}");
                    std::process::exit(1);
                }
            };
            match replay(&ledger) {
                Ok(frames) => println!("replay PASS: {frames}/{frames} frame hashes match"),
                Err(e) => {
                    eprintln!("replay FAIL: {e}");
                    std::process::exit(1);
                }
            }
        }
        _ => usage(),
    }
}
