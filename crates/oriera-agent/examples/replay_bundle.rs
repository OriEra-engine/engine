//! 回放包一键导出（#156）——把一次世界的 AI 调用录成第三方可独立
//! 验证的「黑匣子」。
//!
//! 跑一个离线咖啡馆世界（规则后端 = strict）：NPC 认知 + AI 导演 +
//! 粒子物理同帧推进，每帧记一条世界状态指纹；结束时导出
//! `oriera.replay-bundle/1`。同一构建、同一参数两次导出逐字节一致，
//! 可用 `scripts/verify_replay_bundle.py` 离线复核（不需要引擎进程、
//! 不需要厂商 key）。
//!
//! 用法：
//!   replay_bundle [--ticks 120] [--seed 7] [--out bundle.json] [--json]
//!
//! 退出码：0 = 导出成功；2 = 参数非法或一帧都没录到。

use oriera_agent::{
    parse, CognitionSystem, DialogueLog, DirectorSystem, MemoryStore, Mood, Persona, WorldStory,
};
use oriera_core::Scheduler;
use oriera_ecs::World;
use oriera_infer::replay::{export_replay_bundle, BundleMeta, ReplayTrail};
use oriera_infer::{InferSystem, RuleProvider};
use oriera_subsys::{Gravity, PhysicsSystem, TimeScale};
use std::sync::Arc;

fn usage() -> ! {
    eprintln!(
        "usage: replay_bundle [--ticks N] [--seed N] [--out PATH] [--json]\n\
         \n\
         --ticks N   模拟帧数（默认 120）\n\
         --seed N    应用级 run seed，写进包的 run.seed（默认 7）\n\
         --out PATH  写包到文件；不给则只打印摘要\n\
         --json      把整包 JSON 打到 stdout（可与 --out 同用）"
    );
    std::process::exit(2);
}

fn main() {
    let mut ticks: u64 = 120;
    let mut seed: u64 = 7;
    let mut out: Option<String> = None;
    let mut print_json = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--ticks" => {
                ticks = args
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
            "--out" => out = Some(args.next().unwrap_or_else(|| usage())),
            "--json" => print_json = true,
            "-h" | "--help" => usage(),
            other => {
                eprintln!("unknown argument: {other}");
                usage();
            }
        }
    }

    // ---- 世界：咖啡馆卡司 + 一阵粒子（给状态指纹一些真实位移） ----
    let mut world = World::new();
    world.insert_resource(Gravity(9.8));
    world.insert_resource(TimeScale(1.0));
    world.insert_resource(DialogueLog::default());
    world.insert_resource(WorldStory {
        day: 1,
        turn: 0,
        beats: vec![],
    });
    world.insert_resource(MemoryStore::new());
    for (name, role, desc) in [
        ("小满", "陪伴者", "记得用户说过的每一件小事"),
        ("用户", "人类", "今晚有点累"),
        ("阿岩", "常客", "总在角落改代码"),
    ] {
        let e = world.spawn();
        world.insert(
            e,
            Persona {
                name: name.into(),
                role: role.into(),
                description: desc.into(),
            },
        );
        world.insert(e, Mood::Neutral);
    }

    let provider = Arc::new(RuleProvider::new());
    let mut infer = InferSystem::new();
    infer.submit(parse("spawn 6 particles"));

    let mut sched: Scheduler<World> =
        Scheduler::with_budget_ns(16_666_666).with_fixed_dt(1.0 / 60.0);
    sched.add_system(Box::new(infer));
    sched.add_system(Box::new(PhysicsSystem::new(800.0, 600.0)));
    sched.add_system(Box::new(CognitionSystem::new(provider.clone(), 1)));
    sched.add_system(Box::new(DirectorSystem::new(provider.clone(), 3)));

    // run seed 是应用层选择（世界/RNG 种子），与每次调用里 provider
    // 自报的 seed 是两回事；包里两个字段分开记。
    world.resource_or_default::<ReplayTrail>().run_seed = Some(seed);

    for tick in 0..ticks {
        sched.tick(&mut world);
        let state = world.state_hash();
        world
            .resource_or_default::<ReplayTrail>()
            .checkpoint(tick, state);
    }

    let trail = world.resource::<ReplayTrail>().cloned().unwrap_or_default();
    if trail.calls.is_empty() {
        eprintln!("replay_bundle: no model calls recorded in {ticks} ticks");
        std::process::exit(2);
    }

    let target = format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS);
    let meta = BundleMeta {
        task: "cafe-replay-audit",
        engine_version: env!("CARGO_PKG_VERSION"),
        target: &target,
        // 空 = 用第一条调用的 provider id（这里 rule:rule-v1）。
        provider: "",
    };
    let json = export_replay_bundle(&trail, &meta);

    if let Some(path) = &out {
        if let Err(e) = std::fs::write(path, &json) {
            eprintln!("replay_bundle: write {path} failed: {e}");
            std::process::exit(2);
        }
    }
    if print_json {
        print!("{json}");
    }

    let calls = trail.calls.len();
    let directors = trail
        .calls
        .iter()
        .filter(|c| c.system == "director")
        .count();
    let states = trail.states.len();
    let bundle_digest = oriera_infer::replay::bundle_digest(&trail, &meta);
    let summary = format!(
        "replay bundle: calls={calls} (director={directors}) states={states} \
         trail={:016x} bundle={bundle_digest:016x}",
        oriera_infer::replay::trail_digest(&trail)
    );
    // --json 时 stdout 只留整包 JSON（可直接管道喂验证器），摘要走 stderr。
    if print_json {
        eprintln!("{summary}");
    } else {
        println!("{summary}");
    }
    if let Some(path) = &out {
        let line = format!("wrote {path} ({} bytes)", json.len());
        if print_json {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    }
}
