//! `env_cli` — 场景契约的命令行入口：`list` 看规格，`run` 跑一集落盘。
//!
//! 场景不是写死在 CLI 里的：`run --scene leak2` 走的全是 `Box<dyn SceneEnv>`，
//! 加场景只改注册表（`scene_env::build`），这个文件不用动。
//!
//! 用法：
//! ```text
//! env_cli list
//! env_cli run --scene leak2 --preset stuck_branch --seed 402 --out /tmp/leak2-402
//! ```
//!
//! 产物与场景 1 同一套三件：`trace.jsonl` / `trace.meta.json` / `summary.json`，
//! 所以 `scripts/pack.py` 照样能打成页面读的单文件。

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use oriera_embodied::scene_env;

fn usage(msg: &str) -> ExitCode {
    if !msg.is_empty() {
        eprintln!("{msg}");
    }
    eprintln!(
        "用法:\n  env_cli list\n  env_cli run --scene <hazard|leak2> --preset <name> --seed <n> --out <dir> [--seconds <s>] [--tail <tick>]"
    );
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = argv.first() else {
        return usage("");
    };
    match cmd.as_str() {
        "list" => {
            print!("{}", scene_env::list_text());
            ExitCode::SUCCESS
        }
        "run" => {
            let mut scene = "hazard".to_string();
            let mut preset = "nominal".to_string();
            let mut seed: u64 = 7;
            let mut out = PathBuf::from("out/env");
            let mut seconds: f64 = 90.0;
            let mut tail: u64 = 0;
            let mut it = argv.iter().skip(1);
            while let Some(a) = it.next() {
                match a.as_str() {
                    "--scene" => match it.next() {
                        Some(v) => scene = v.clone(),
                        None => return usage("--scene 要一个场景 id"),
                    },
                    "--preset" => match it.next() {
                        Some(v) => preset = v.clone(),
                        None => return usage("--preset 要一个档位名"),
                    },
                    "--seed" => match it.next().and_then(|v| v.parse().ok()) {
                        Some(v) => seed = v,
                        None => return usage("--seed 要一个整数"),
                    },
                    "--out" => match it.next() {
                        Some(v) => out = PathBuf::from(v),
                        None => return usage("--out 要一个目录"),
                    },
                    "--seconds" => match it.next().and_then(|v| v.parse::<f64>().ok()) {
                        Some(v) if v > 0.0 => seconds = v,
                        _ => return usage("--seconds 要一个正数"),
                    },
                    "--tail" => match it.next().and_then(|v| v.parse::<u64>().ok()) {
                        Some(v) => tail = v,
                        None => return usage("--tail 要一个非负整数（tick 数）"),
                    },
                    other => return usage(&format!("不认识的参数 {other}")),
                }
            }

            let mut env = match scene_env::build(&scene, &preset) {
                Ok(e) => e,
                Err(e) => return usage(&e),
            };
            let budget =
                ((seconds / oriera_embodied::hazard::DT).round() as u64).clamp(1, env.max_ticks());
            let actions = vec![0.0f32; env.spec().act.dim()];

            let t0 = std::time::Instant::now();
            env.reset(seed);
            let mut rows = String::with_capacity(budget as usize * 220);
            let mut done_at: Option<u64> = None;
            while env.tick() < budget {
                let out_step = env.step(&actions);
                rows.push_str(&env.row_json());
                rows.push('\n');
                if out_step.done {
                    if let Some(d) = env.done_tick() {
                        done_at = Some(d);
                        if env.tick() >= d + 1 + tail {
                            break;
                        }
                    } else {
                        break;
                    }
                }
            }
            let wall = t0.elapsed().as_secs_f64();

            if let Err(e) = fs::create_dir_all(&out) {
                eprintln!("建目录失败 {}: {e}", out.display());
                return ExitCode::FAILURE;
            }
            for (name, body) in [
                ("trace.jsonl", rows),
                ("trace.meta.json", env.meta_json(&preset)),
                ("summary.json", env.summary_json()),
            ] {
                if let Err(e) = fs::write(out.join(name), body) {
                    eprintln!("写 {name} 失败: {e}");
                    return ExitCode::FAILURE;
                }
            }
            println!(
                "{} · {} · seed {} · {} tick · {:.0} ms → {}",
                env.spec().id,
                preset,
                seed,
                env.tick(),
                wall * 1000.0,
                out.display()
            );
            match done_at {
                Some(t) => println!("判成 @ tick {t}"),
                None => match env.failed_tick() {
                    Some(t) => println!("终局失败 @ tick {t}：{}", env.verdict()),
                    None => println!("未完成（预算 {} s）", seconds),
                },
            }
            ExitCode::SUCCESS
        }
        "-h" | "--help" => usage(""),
        other => usage(&format!("不认识的子命令 {other}")),
    }
}
