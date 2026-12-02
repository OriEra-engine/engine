//! 语义场景快照 demo（`oriera.scene/1`）——把 reset 后的世界打印成
//! 智能体能读的图，不发一帧、不落数据。
//!
//! ```text
//! cargo run --release -p oriera-agent --example scene_snapshot --features "rigid3d,spec" \
//!   -- --task pick_place --seed 1000
//! cargo run ... -- --task pick_place --seed 1000 --json
//! ```
//!
//! 输出是 `SceneSnapshot::to_prompt()`（人/模型读的紧凑文本）或 `--json`
//! 的 `oriera.scene/1` 原样（第三方对账用）。两者都由同一份快照渲染，
//! 摘要一致——文本不承诺字节稳定，JSON 承诺。

use oriera_agent::embodied_env::{EmbodiedEnv, TableTopEnv, TaskKind};
use oriera_agent::scene_semantic::{Frame, SceneSnapshot};
use oriera_agent::spec::SceneSpec;

fn main() {
    let mut task = TaskKind::PickPlace;
    let mut seed = 1000u64;
    let mut json = false;
    let mut steps = 0u32;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--task" => {
                let v = it.next().expect("--task 需要一个值");
                task = TaskKind::parse(&v).unwrap_or_else(|| {
                    eprintln!("未知 task {v:?}：reach / pick_place / push / ...");
                    std::process::exit(2)
                });
            }
            "--seed" => {
                seed = it
                    .next()
                    .expect("--seed 需要一个值")
                    .parse()
                    .expect("--seed 需要整数");
            }
            "--json" => json = true,
            "--steps" => {
                steps = it
                    .next()
                    .expect("--steps 需要一个值")
                    .parse()
                    .expect("--steps 需要整数");
            }
            "--help" | "-h" => {
                println!("scene_snapshot --task TASK --seed N [--steps N] [--json]");
                return;
            }
            other => {
                eprintln!("未知参数 {other:?}（--help 看用法）");
                std::process::exit(2)
            }
        }
    }

    let spec = SceneSpec::preset(task);
    let spec_hash = spec.spec_hash_hex();
    let mut env: TableTopEnv = spec.to_env();
    let _ = env.reset(seed);
    // 可选：零动作空跑 N tick，观察语义状态随物理变化（不做策略，不承诺动起来）。
    let zeros = vec![0.0f32; env.action_layout().total];
    for _ in 0..steps {
        let _ = env.step(&zeros);
    }
    let snap = SceneSnapshot::from_env(&env, &spec_hash, steps as u64, Frame::Initial);
    if json {
        println!("{}", snap.to_json());
    } else {
        print!("{}", snap.to_prompt());
        println!("digest: {}", snap.digest());
    }
}
