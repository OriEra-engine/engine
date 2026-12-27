//! ONNX 策略评测器（P2-⑨ 闭环回灌）：把训练脚本导出的 `bc.onnx`
//! 接回 `course@v1` 固定 12 seed 协议，走 `oriera-infer::OnnxPolicy`
//! （ONNX Runtime 真执行，非 provider/健康检查占位）。
//!
//! 与 `embodied_sim_baseline.rs`（DLS-IK 基线）同一把尺子：
//! - 同一个 spec（默认金标 `tabletop-4dof-pick.json`）、同一个
//!   `eval::evaluate` 协议（含退化重抽与 `success_criteria` 版本）；
//! - 同一个 `episode fingerprint` / `randomization receipt`；
//! - 策略观测默认 21 维；加 `--time-feat` 时追加第 22 维 `step / --time-scale`
//!   （与 `train_tiny_models.py --time-feat` 的步数相位特征对应），输出 5 维原始 cmd 动作。
//!
//! 用法（需 `onnx` + `rigid3d,spec,urdf` 特性与 `ORT_DYLIB_PATH`）：
//! ```text
//! ORT_DYLIB_PATH=.../libonnxruntime.dylib \
//!   cargo run --release -p oriera-agent --features rigid3d,spec,urdf,onnx \
//!   --example embodied_sim_onnx_policy -- \
//!   --spec crates/oriera-embodied/specs/official/tabletop-4dof-pick.json \
//!   --model results/training-gate/pick_place_bc/bc.onnx --out out/bc_eval/eval_report.json
//! ```
//! Args: `--spec FILE` · `--model FILE`（必填）· `--protocol ID`（默认 course@v1）
//!       `--episodes N` · `--seed0 N` · `--policy-name NAME`（默认 bc-onnx）
//!       `--verify-determinism full|off`（默认 full：整批双跑逐位对账）
//!       `--fail-below RATE`（可选：success_rate 低于该值非零退出）
//!       `--time-feat` · `--time-scale N`（默认 700；ONNX 输入 21+1 步数特征）
//!       `--out FILE`（默认 out/bc_eval/eval_report.json）

use oriera_agent::embodied_env::{task_entry, EmbodiedEnv, TableTopEnv};
use oriera_agent::eval::{
    self, baseline_gate, summarize_success, EpisodeOutcome, EpisodeRow, EvalProtocol, SuccessView,
};
use oriera_agent::spec::SceneSpec;
use oriera_infer::OnnxPolicy;
use oriera_subsys::rigid3d::robot_identity_hash;

struct Args {
    spec: String,
    model: String,
    protocol: String,
    episodes: Option<u32>,
    seed0: Option<u64>,
    policy_name: String,
    verify: Verify,
    fail_below: Option<f64>,
    time_feat: bool,
    time_scale: f32,
    out: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Verify {
    Full,
    Off,
}

fn parse_args() -> Args {
    let mut a = Args {
        spec: "crates/oriera-embodied/specs/official/tabletop-4dof-pick.json".into(),
        model: String::new(),
        protocol: eval::PROTOCOL_COURSE_V1.into(),
        episodes: None,
        seed0: None,
        policy_name: "bc-onnx".into(),
        verify: Verify::Full,
        fail_below: None,
        time_feat: false,
        time_scale: 700.0,
        out: "out/bc_eval/eval_report.json".into(),
    };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        let mut val = || it.next().unwrap_or_else(|| fail(&format!("参数 {k} 缺值")));
        match k.as_str() {
            "--spec" => a.spec = val(),
            "--model" => a.model = val(),
            "--protocol" => a.protocol = val(),
            "--episodes" => {
                a.episodes = Some(
                    val()
                        .parse::<u32>()
                        .unwrap_or_else(|e| fail(&e.to_string())),
                )
            }
            "--seed0" => {
                a.seed0 = Some(
                    val()
                        .parse::<u64>()
                        .unwrap_or_else(|e| fail(&e.to_string())),
                )
            }
            "--policy-name" => a.policy_name = val(),
            "--verify-determinism" => {
                a.verify = match val().as_str() {
                    "full" => Verify::Full,
                    "off" => Verify::Off,
                    v => fail(&format!("--verify-determinism 只支持 full|off，得到 {v}")),
                }
            }
            "--fail-below" => {
                a.fail_below = Some(
                    val()
                        .parse::<f64>()
                        .unwrap_or_else(|e| fail(&e.to_string())),
                )
            }
            "--time-feat" => a.time_feat = true,
            "--time-scale" => {
                a.time_scale = val()
                    .parse::<f32>()
                    .unwrap_or_else(|e| fail(&e.to_string()));
                if !(a.time_scale > 0.0 && a.time_scale.is_finite()) {
                    fail("--time-scale 必须是 > 0 的有限数");
                }
            }
            "--out" => a.out = val(),
            "--help" | "-h" => {
                println!("用法：embodied_sim_onnx_policy --model FILE [--spec FILE] [--protocol course@v1]");
                println!("  [--episodes N] [--seed0 N] [--policy-name bc-onnx]");
                println!("  [--verify-determinism full|off] [--fail-below RATE] [--time-feat] [--time-scale N]");
                println!("  [--out FILE]");
                std::process::exit(0);
            }
            other => fail(&format!("未知参数 {other}（--help 看用法）")),
        }
    }
    if a.model.is_empty() {
        fail("必须给 --model FILE（训练脚本 --export-onnx 的产物）");
    }
    a
}

fn fail(msg: &str) -> ! {
    eprintln!("✗ {msg}");
    std::process::exit(2);
}

struct RunOut {
    rows: Vec<EpisodeRow>,
    views: Vec<SuccessView>,
    draws: u64,
    redraws: u64,
    total_steps: u64,
}

/// 一集闭环：reset(seed) → 每 tick 调 ONNX 策略 → env.step(action)。
/// 与 DLS 基线共用同一 env / obs / step / fingerprint 口径，只换策略。
fn run_episode(
    env: &mut TableTopEnv,
    policy: &mut OnnxPolicy,
    seed: u64,
    time_scale: Option<f32>,
) -> Result<(EpisodeOutcome, SuccessView), String> {
    let mut obs = env.reset(seed);
    let mut step = 0u64;
    let mut terminated = false;
    let mut truncated = false;
    let mut once = false;
    let mut at_end = false;
    let mut reward_sum = 0.0f32;
    let obs_dim = policy.input_dim();
    while step < env.spec().max_steps && !terminated && !truncated {
        let mut input = Vec::with_capacity(obs_dim);
        match time_scale {
            // 步数相位特征：与采集数据 frame_index 同口径，动作用当前步 t。
            Some(scale) => {
                if obs.len() + 1 != obs_dim {
                    return Err(format!(
                        "time-feat 需要 obs {} + step = {}, 但策略 input_dim {}",
                        obs.len(),
                        obs.len() + 1,
                        obs_dim
                    ));
                }
                input.extend_from_slice(&obs);
                input.push(step as f32 / scale);
            }
            None => {
                if obs.len() < obs_dim {
                    return Err(format!(
                        "obs dim {} < policy input_dim {}",
                        obs.len(),
                        obs_dim
                    ));
                }
                input.extend_from_slice(&obs[..obs_dim]);
            }
        }
        let action = policy.act(&input)?;
        let out = env.step(&action);
        obs = out.obs;
        reward_sum += out.reward;
        terminated = out.terminated;
        truncated = out.truncated;
        once |= out.success;
        at_end = out.success;
        step += 1;
    }
    if step < 5 {
        return Ok((EpisodeOutcome::Degenerate, SuccessView::default()));
    }
    let view = SuccessView { once, at_end };
    Ok((
        EpisodeOutcome::Done(EpisodeRow {
            seed,
            success: once,
            success_once: once,
            success_at_end: at_end,
            steps: step,
            reward_sum,
            fingerprint_v1: env.fingerprint(),
            rand: env.randomization_receipt().to_string(),
        }),
        view,
    ))
}

fn run_all(
    env: &mut TableTopEnv,
    policy: &mut OnnxPolicy,
    protocol: &EvalProtocol,
    time_scale: Option<f32>,
) -> Result<RunOut, String> {
    let mut views = Vec::new();
    let mut total_steps = 0u64;
    let result = eval::evaluate(protocol, |seed, _draw| {
        let (out, view) = run_episode(env, policy, seed, time_scale)?;
        if let EpisodeOutcome::Done(row) = &out {
            total_steps += row.steps;
            views.push(view);
        }
        Ok(out)
    })?;
    Ok(RunOut {
        rows: result.rows,
        views,
        draws: result.draws,
        redraws: result.redraws,
        total_steps,
    })
}

fn rows_equal(a: &[EpisodeRow], b: &[EpisodeRow]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.seed == y.seed
                && x.success == y.success
                && x.success_once == y.success_once
                && x.success_at_end == y.success_at_end
                && x.steps == y.steps
                && x.reward_sum.to_bits() == y.reward_sum.to_bits()
                && x.fingerprint_v1 == y.fingerprint_v1
                && x.rand == y.rand
        })
}

fn main() {
    let args = parse_args();
    let spec = SceneSpec::load_file(std::path::Path::new(&args.spec))
        .unwrap_or_else(|e| fail(&format!("spec 加载失败：{e}")))
        .spec;
    spec.validate()
        .unwrap_or_else(|e| fail(&format!("spec 校验失败：{e}")));
    let spec_hash = spec.spec_hash_hex();
    let entry = task_entry(&spec.task.id).unwrap_or_else(|e| fail(&e));
    let protocol = EvalProtocol::parse(&args.protocol, args.episodes, args.seed0.unwrap_or(1000))
        .unwrap_or_else(|e| fail(&e))
        .with_success_criteria(entry.success_criteria)
        .unwrap_or_else(|e| fail(&e));

    let input_dim = if args.time_feat { 22 } else { 21 };
    let time_scale = args.time_feat.then_some(args.time_scale);
    let mut policy = OnnxPolicy::from_file(&args.model, input_dim, 5).unwrap_or_else(|e| {
        fail(&format!(
            "ONNX 策略加载失败（ORT_DYLIB_PATH 设了吗？）：{e}"
        ))
    });
    let mut env = spec.to_env();

    println!("╔════════════════════════════════════════════════════════════╗");
    println!("║  OriEra ONNX 策略闭环评测 · course@v1 固定 12 seed            ║");
    println!("╚════════════════════════════════════════════════════════════╝");
    println!(
        "  策略 {}（onnxruntime · {}→{} · time_feat={} · model {}）",
        args.policy_name,
        policy.input_dim(),
        policy.output_dim(),
        args.time_feat,
        args.model
    );
    println!(
        "  任务 {}（{}，判据 {}） · 协议 {}（{} 集，种子 {}..）",
        entry.phrase,
        spec.task.id,
        entry.success_criteria,
        protocol.id,
        protocol.episodes,
        protocol.seed0
    );
    println!(
        "  spec_hash {} · protocol_hash {}",
        spec_hash,
        protocol.protocol_hash_hex()
    );

    let t0 = std::time::Instant::now();
    let r1 = run_all(&mut env, &mut policy, &protocol, time_scale).unwrap_or_else(|e| fail(&e));
    let secs = t0.elapsed().as_secs_f64();
    let deterministic = match args.verify {
        Verify::Off => None,
        Verify::Full => {
            let mut env2 = spec.to_env();
            let mut policy2 = OnnxPolicy::from_file(&args.model, input_dim, 5)
                .unwrap_or_else(|e| fail(&format!("ONNX 策略二次加载失败：{e}")));
            let r2 = run_all(&mut env2, &mut policy2, &protocol, time_scale)
                .unwrap_or_else(|e| fail(&e));
            let same = rows_equal(&r1.rows, &r2.rows);
            println!(
                "  {} 确定性复核（full 双跑）：{}",
                if same { "✓" } else { "✗" },
                if same {
                    "12 集逐位一致"
                } else {
                    "双跑不一致"
                }
            );
            Some(same)
        }
    };

    let dual = summarize_success(&r1.views);
    let rate = r1.rows.iter().filter(|r| r.success).count() as f64 / r1.rows.len().max(1) as f64;
    let (gate_threshold, gate_why) = baseline_gate(&spec.task.id, &spec.robot.name)
        .unwrap_or((0.0, "本任务不设基线闸（只记录）"));
    let pass = rate >= gate_threshold;
    let verdict_word = if gate_threshold <= 0.0 {
        "not-applied"
    } else if pass {
        "pass"
    } else {
        "fail"
    };

    println!(
        "  ✓ {} 集 · {} transitions · once {}/{}（{:.1}%）· at_end {}/{} · 吞吐 {:.0} steps/s（单跑 {:.2}s）",
        dual.episodes, r1.total_steps, dual.successes_once, dual.episodes,
        dual.success_once_rate * 100.0, dual.successes_at_end, dual.episodes,
        r1.total_steps as f64 / secs.max(1e-9), secs
    );
    println!(
        "  闸（dls-ik 参考）[{verdict_word}] ≥ {:.0}%（{gate_why}）",
        gate_threshold * 100.0
    );

    let per_ep: Vec<serde_json::Value> = r1
        .rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            serde_json::json!({
                "seed": row.seed,
                "success": row.success,
                "success_once": r1.views[i].once,
                "success_at_end": r1.views[i].at_end,
                "steps": row.steps,
                "reward_sum": ((row.reward_sum as f64) * 1000.0).round() / 1000.0,
                "fingerprint_v1": format!("{:016x}", row.fingerprint_v1),
                "rand": row.rand.replace('"', "'"),
            })
        })
        .collect();
    let report = serde_json::json!({
        "task": entry.phrase,
        "task_id": spec.task.id,
        "method": args.policy_name,
        "policy": {
            "backend": "onnxruntime",
            "model": args.model,
            "input_dim": policy.input_dim(),
            "output_dim": policy.output_dim(),
            "input_name": policy.input_name(),
            "output_name": policy.output_name(),
            "time_feat": args.time_feat,
            "time_scale": time_scale,
            "inference_calls": policy.calls(),
        },
        "protocol": {
            "id": protocol.id,
            "parameter_hash": protocol.protocol_hash_hex(),
            "episodes": protocol.episodes,
            "seed0": protocol.seed0,
            "degenerate": protocol.degenerate,
            "gate": protocol.gate,
            "success_criteria": protocol.success_criteria,
        },
        "baseline_gate": {
            "threshold": gate_threshold,
            "why": gate_why,
            "verdict": verdict_word,
        },
        "spec_hash": spec_hash,
        "identity_hash": format!("{:016x}", robot_identity_hash(&spec.robot)),
        "engine": concat!("oriera-engine/", env!("CARGO_PKG_VERSION")),
        "backend": "rigid3d",
        "dt": spec.dt,
        "episodes": dual.episodes,
        "draws": r1.draws,
        "redraws": r1.redraws,
        "successes": dual.successes_once,
        "success_rate": rate,
        "success_once_rate": dual.success_once_rate,
        "success_at_end_rate": dual.success_at_end_rate,
        "wilson95_once": dual.once_wilson95,
        "wilson95_at_end": dual.at_end_wilson95,
        "throughput_steps_per_s": r1.total_steps as f64 / secs.max(1e-9),
        "verify_determinism": match args.verify { Verify::Full => "full", Verify::Off => "off" },
        "deterministic": deterministic,
        "runs": per_ep,
    });
    let out_path = std::path::Path::new(&args.out);
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).unwrap_or_else(|e| fail(&format!("mkdir: {e}")));
        }
    }
    std::fs::write(
        out_path,
        format!("{}\n", serde_json::to_string(&report).unwrap()),
    )
    .unwrap_or_else(|e| fail(&format!("写报告失败：{e}")));
    println!("  ✓ 已写出 {}", out_path.display());

    if let Some(floor) = args.fail_below {
        if rate < floor {
            eprintln!("  ✗ success_rate {:.4} < --fail-below {:.4}", rate, floor);
            std::process::exit(1);
        }
    }
    if deterministic == Some(false) {
        eprintln!("  ✗ ONNX 双跑不一致（非确定性）");
        std::process::exit(1);
    }
}
