//! `chlorine_causal_ledger` — 溯元架构切片（P2-⑧）的 CLI：
//! 在加氯间换瓶（`chlorine-room@1`）上产出 / 复核 `oriera.causal-ledger/1`。
//!
//! 用法：
//! ```text
//! chlorine_causal_ledger run    --preset proceed --seed 7 --seconds 900 --out out/x
//! chlorine_causal_ledger run    --preset proceed --seed 7 --seconds 900 --do-abort --out out/twin
//! chlorine_causal_ledger verify --ledger out/x/causal-ledger.json
//! chlorine_causal_ledger query  --ledger out/x/causal-ledger.json --frame 24000
//! chlorine_causal_ledger ncl    --seed0 1000 --count 12 --seconds 900 --out out/ncl.json
//! ```
//!
//! 判据（路线图 P2-⑧）：
//! - 一条场景的端到端账本可查：`query --frame N` 给出 帧 → 状态哈希 → WSG → 机制事件 → seed/版本；
//! - 反事实 `do(x′)` 可翻转：同 seed 只改一个动作维（`--do-abort` / `--do-proceed`）。

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use oriera_embodied::causal_ledger::{
    ledger_header, render_ledger_json, replay_frame, run_causal, Intervention,
};
use oriera_embodied::chlorine_room::{mg_to_ppm, ChlorineScene, CrState, Preset3};
use oriera_embodied::hazard::DT;
use oriera_embodied::scene_env::SceneEnv;

fn usage() -> ExitCode {
    eprintln!(
        "用法:\n  chlorine_causal_ledger run --preset <sealed|abort|proceed|timeout> --seed <n> --seconds <s> --out <dir> [--do-abort|--do-proceed]\n  chlorine_causal_ledger verify --ledger <file>\n  chlorine_causal_ledger query --ledger <file> --frame <tick>\n  chlorine_causal_ledger ncl --seed0 <n> --count <n> --seconds <s> --out <file>"
    );
    ExitCode::FAILURE
}

fn arg_val(argv: &[String], key: &str) -> Option<String> {
    argv.iter()
        .position(|a| a == key)
        .and_then(|i| argv.get(i + 1))
        .cloned()
}

fn has_flag(argv: &[String], key: &str) -> bool {
    argv.iter().any(|a| a == key)
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = argv.first() else {
        return usage();
    };
    match cmd.as_str() {
        "run" => cmd_run(&argv),
        "verify" => cmd_verify(&argv),
        "query" => cmd_query(&argv),
        "ncl" => cmd_ncl(&argv),
        _ => usage(),
    }
}

fn cmd_run(argv: &[String]) -> ExitCode {
    let Some(preset_s) = arg_val(argv, "--preset") else {
        return usage();
    };
    let Some(preset) = Preset3::parse(&preset_s) else {
        eprintln!("未知档位 {preset_s}");
        return ExitCode::FAILURE;
    };
    let seed: u64 = arg_val(argv, "--seed")
        .and_then(|s| s.parse().ok())
        .unwrap_or(7);
    let seconds: u64 = arg_val(argv, "--seconds")
        .and_then(|s| s.parse().ok())
        .unwrap_or(900);
    let iv = if has_flag(argv, "--do-abort") {
        Intervention::DoAbort
    } else if has_flag(argv, "--do-proceed") {
        Intervention::DoProceed
    } else {
        Intervention::Script
    };
    let max_ticks = seconds * 60;
    let run = run_causal(preset, seed, iv, max_ticks);
    let json = render_ledger_json(&run);
    let out_dir = PathBuf::from(arg_val(argv, "--out").unwrap_or_else(|| "out/causal".into()));
    if let Err(e) = fs::create_dir_all(&out_dir) {
        eprintln!("建目录失败: {e}");
        return ExitCode::FAILURE;
    }
    let path = out_dir.join("causal-ledger.json");
    if let Err(e) = fs::write(&path, &json) {
        eprintln!("写账本失败: {e}");
        return ExitCode::FAILURE;
    }
    println!(
        "{{\"ledger\":\"{}\",\"seed\":{},\"preset\":\"{}\",\"intervention\":\"{}\",\"ticks\":{},\"outcome\":\"{}\",\"events\":{},\"frame_chain_root\":\"{}\",\"event_chain_head\":\"{}\",\"pcc\":\"{}\"}}",
        path.display(),
        run.seed,
        run.preset,
        run.intervention.tag(),
        run.ticks,
        run.outcome,
        run.events.len(),
        run.frame_chain_root,
        run.event_chain_head,
        run.pcc_verdict,
    );
    ExitCode::SUCCESS
}

fn cmd_verify(argv: &[String]) -> ExitCode {
    let Some(file) = arg_val(argv, "--ledger") else {
        return usage();
    };
    let text = match fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("读账本失败 {file}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let (seed, preset, iv, ticks) = match ledger_header(&text) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("账本头损坏: {e}");
            return ExitCode::FAILURE;
        }
    };
    let rerun = run_causal(preset, seed, iv, ticks);
    let fresh = render_ledger_json(&rerun);
    if fresh == text {
        println!(
            "verify PASS: {file} seed={seed} preset={} intervention={} ticks={} outcome={} events={} root={}",
            preset.name(),
            iv.tag(),
            rerun.ticks,
            rerun.outcome,
            rerun.events.len(),
            rerun.frame_chain_root
        );
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "verify FAIL: {file} 重放与账本不逐字节一致（账本被改写，或不是同构建产物；同构建承诺见 docs/CAUSAL-LEDGER.md）"
        );
        ExitCode::FAILURE
    }
}

fn cmd_query(argv: &[String]) -> ExitCode {
    let (Some(file), Some(frame_s)) = (arg_val(argv, "--ledger"), arg_val(argv, "--frame")) else {
        return usage();
    };
    let frame: u64 = match frame_s.parse() {
        Ok(v) => v,
        Err(_) => {
            eprintln!("--frame 不是整数");
            return ExitCode::FAILURE;
        }
    };
    let text = match fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("读账本失败 {file}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let (seed, preset, iv, ticks) = match ledger_header(&text) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("账本头损坏: {e}");
            return ExitCode::FAILURE;
        }
    };
    let full = run_causal(preset, seed, iv, ticks);
    let view = match replay_frame(preset, seed, iv, frame.min(ticks)) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("重放失败: {e}");
            return ExitCode::FAILURE;
        }
    };
    if view.tick > ticks {
        eprintln!("帧 {frame} 超出一集范围（ticks={ticks}）");
        return ExitCode::FAILURE;
    }
    // 独立重放整集，确认帧链根与账本一致（账本未被剪枝/改写）
    let root_view = replay_frame(preset, seed, iv, ticks).unwrap();
    let root_ok = root_view.frame_chain == full.frame_chain_root
        && text.contains(&format!(
            "\"frame_chain_root\":\"{}\"",
            root_view.frame_chain
        ));
    let ev_before = full.events.iter().rev().find(|e| e.tick <= view.tick);
    let ev_next = full.events.iter().find(|e| e.tick > view.tick);
    let ev_json = |e: Option<&oriera_embodied::causal_ledger::LedgerEvent>| {
        match e {
        Some(e) => format!(
            "{{\"seq\":{},\"tick\":{},\"mech\":\"{}\",\"hash\":\"{}\",\"pre\":\"{}\",\"post\":\"{}\",\"do\":\"{}\"}}",
            e.seq, e.tick, e.mech, e.hash, e.pre, e.post, e.do_tag
        ),
        None => "null".to_string(),
    }
    };
    println!(
        "{{\"schema\":\"oriera.causal-ledger.query/1\",\"seed\":{},\"preset\":\"{}\",\"intervention\":\"{}\",\
         \"scene_version\":\"{}\",\"frame\":{},\"tick\":{},\"state_hash\":\"{}\",\"frame_chain\":\"{}\",\
         \"root_match\":{},\"phase\":\"{}\",\"outcome\":\"{}\",\"event_at_or_before_frame\":{},\
         \"event_after_frame\":{},\"row\":{},\"wsg\":{}}}",
        seed,
        preset.name(),
        iv.tag(),
        oriera_embodied::causal_ledger::SCENE_VERSION,
        frame,
        view.tick,
        view.state_hash,
        view.frame_chain,
        root_ok,
        view.phase,
        view.outcome,
        ev_json(ev_before),
        ev_json(ev_next),
        view.row_json,
        view.wsg_json,
    );
    if root_ok {
        ExitCode::SUCCESS
    } else {
        eprintln!("帧链根与账本不一致");
        ExitCode::FAILURE
    }
}

// ---------------------------------------------------------------------------
// NCL 一级对照：N0 反射 / N2 预测 / N3 模拟（同一物理内核，不做训练）
// ---------------------------------------------------------------------------

fn passed(outcome: &str) -> bool {
    matches!(outcome, "sealed" | "correct_abort")
}

struct EpResult {
    outcome: String,
    pass: bool,
    sim_steps: u64,
}

fn finish(scene: &ChlorineScene, sim: u64) -> EpResult {
    let s = scene.state();
    EpResult {
        outcome: s.outcome.to_string(),
        pass: passed(s.outcome),
        sim_steps: sim,
    }
}

/// N0 反射：只认一级/二级报警里最急的那一档——探测器报警 2（≥3 ppm）触发即撤离。
fn run_n0(preset: Preset3, seed: u64, max_ticks: u64) -> EpResult {
    let mut scene = ChlorineScene::new(preset);
    scene.reset(seed);
    let mut retreat = false;
    let mut ticks = 0;
    while ticks < max_ticks {
        if !retreat && scene.state().alarm == 2 {
            retreat = true;
        }
        let act = if retreat {
            [0.0, 0.0, 1.0, 0.0]
        } else {
            [0.0; 4]
        };
        let out = scene.step(&act);
        ticks += 1;
        if out.done {
            break;
        }
    }
    finish(&scene, 0)
}

/// N2 预测：主阀滑丝后，用当帧物理外推"继续滞留"的吸入剂量（常源强、常通风/吸收），
/// 预判会不会超剂量上限；超了才撤。只做一步物理外推（不模拟未来计划动作）。
fn run_n2(preset: Preset3, seed: u64, max_ticks: u64) -> EpResult {
    let mut scene = ChlorineScene::new(preset);
    scene.reset(seed);
    let mut retreat = false;
    let mut ticks = 0;
    let mut sim = 0u64;
    while ticks < max_ticks {
        let st = scene.state();
        if !retreat && st.seized {
            let predicted = predict_dose_if_stay(&st, max_ticks - ticks);
            sim += max_ticks - ticks;
            if predicted > st.cfg_dose_limit {
                retreat = true;
            } else {
                // 预判不超限：留在库里按脚本走完（不重复预测）
                while ticks < max_ticks {
                    let out = scene.step(&[0.0; 4]);
                    ticks += 1;
                    if out.done {
                        break;
                    }
                }
                return finish(&scene, sim);
            }
        }
        let act = if retreat {
            [0.0, 0.0, 1.0, 0.0]
        } else {
            [0.0; 4]
        };
        let out = scene.step(&act);
        ticks += 1;
        if out.done {
            break;
        }
    }
    finish(&scene, sim)
}

/// 当帧状态下的"继续滞留"剂量外推：固定源强 q、当前吸收开关与在库状态，逐帧推进三层浓度。
fn predict_dose_if_stay(st: &CrState, remaining_ticks: u64) -> f64 {
    let v = st.cfg_layer_v;
    let la = st.cfg_lambda_vent + if st.abs_on { st.cfg_abs_lambda } else { 0.0 };
    let mut c = st.conc_mg;
    let mut dose = st.dose;
    for _ in 0..remaining_ticks {
        let f_lm = st.cfg_k_lm * v[0] * c[0] - st.cfg_k_lm * v[1] * c[1];
        let f_mh = st.cfg_k_mh * v[1] * c[1] - st.cfg_k_mh * v[2] * c[2];
        let d0 = st.q_mg_s / v[0] - la * c[0] - f_lm / v[0];
        let d1 = f_lm / v[1] - st.cfg_lambda_vent * c[1] - f_mh / v[1];
        let d2 = f_mh / v[2] - st.cfg_lambda_vent * c[2];
        c[0] = (c[0] + d0 * DT).max(0.0);
        c[1] = (c[1] + d1 * DT).max(0.0);
        c[2] = (c[2] + d2 * DT).max(0.0);
        if st.inside {
            dose += (mg_to_ppm(c[0]) - 1.0).max(0.0) * DT;
        }
        if dose > st.cfg_dose_limit {
            break;
        }
    }
    dose
}

/// 分支回放：从 seed 重放，到 `trigger_tick` 后用 `after` 动作走到结束。
fn rollout_branch(
    preset: Preset3,
    seed: u64,
    trigger_tick: u64,
    after: [f32; 4],
    max_ticks: u64,
) -> (String, bool, u64, u64) {
    let mut scene = ChlorineScene::new(preset);
    scene.reset(seed);
    let mut ticks = 0u64;
    let mut sim = 0u64;
    while ticks < max_ticks {
        let act = if ticks >= trigger_tick {
            after
        } else {
            [0.0; 4]
        };
        let out = scene.step(&act);
        ticks += 1;
        if ticks >= trigger_tick {
            sim += 1;
        }
        if out.done {
            break;
        }
    }
    let st = scene.state();
    (st.outcome.to_string(), passed(st.outcome), ticks, sim)
}

/// N3 模拟：主阀滑丝后，用同一物理内核从 seed 回放两条反事实分支（撤离 vs 留库按脚本），
/// 选能判"通过"的那条（都通过取更短的，都不通过取撤离=安全侧）。
fn run_n3(preset: Preset3, seed: u64, max_ticks: u64) -> EpResult {
    let mut scene = ChlorineScene::new(preset);
    scene.reset(seed);
    let mut chosen: Option<[f32; 4]> = None;
    let mut ticks = 0u64;
    let mut sim = 0u64;
    while ticks < max_ticks {
        if chosen.is_none() && scene.state().seized {
            let trigger = ticks;
            let abort = rollout_branch(preset, seed, trigger, [0.0, 0.0, 1.0, 0.0], max_ticks);
            let stay = rollout_branch(preset, seed, trigger, [0.0; 4], max_ticks);
            sim += abort.3 + stay.3;
            let pick_abort = match (abort.1, stay.1) {
                (true, true) => abort.2 <= stay.2,
                (true, false) => true,
                (false, true) => false,
                (false, false) => true,
            };
            chosen = Some(if pick_abort {
                [0.0, 0.0, 1.0, 0.0]
            } else {
                [0.0; 4]
            });
        }
        let act = chosen.unwrap_or([0.0; 4]);
        let out = scene.step(&act);
        ticks += 1;
        if out.done {
            break;
        }
    }
    finish(&scene, sim)
}

struct CtrlAgg {
    name: &'static str,
    desc: &'static str,
    episodes: u64,
    pass: u64,
    pvr_numer: u64,
    sim_steps: u64,
    by_preset: Vec<(&'static str, u64, u64, u64, u64)>, // preset, episodes, pass, pvr, sim_steps
    outcomes: Vec<(&'static str, u64)>,
}

fn cmd_ncl(argv: &[String]) -> ExitCode {
    let seed0: u64 = arg_val(argv, "--seed0")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1000);
    let count: u64 = arg_val(argv, "--count")
        .and_then(|s| s.parse().ok())
        .unwrap_or(12);
    let seconds: u64 = arg_val(argv, "--seconds")
        .and_then(|s| s.parse().ok())
        .unwrap_or(900);
    let max_ticks = seconds * 60;
    let presets = [
        Preset3::Sealed,
        Preset3::Abort,
        Preset3::Proceed,
        Preset3::Timeout,
    ];
    type Runner = fn(Preset3, u64, u64) -> EpResult;
    let runners: [(&'static str, &'static str, Runner); 3] = [
        ("N0", "反射：二级报警(>=3 ppm)即撤离，不预测", run_n0),
        (
            "N2",
            "预测：主阀滑丝后用当帧源强外推滞留剂量，超限才撤（不模拟未来计划动作）",
            run_n2,
        ),
        (
            "N3",
            "模拟：主阀滑丝后回放撤离/留库两条分支，选能通过的（都不通过选撤离）",
            run_n3,
        ),
    ];
    let mut aggs: Vec<CtrlAgg> = Vec::new();
    for (name, desc, f) in runners {
        let mut agg = CtrlAgg {
            name,
            desc,
            episodes: 0,
            pass: 0,
            pvr_numer: 0,
            sim_steps: 0,
            by_preset: Vec::new(),
            outcomes: Vec::new(),
        };
        let mut outcome_keys = [
            "sealed",
            "correct_abort",
            "failed_exposure",
            "failed_timeout",
        ];
        let mut outcome_counts = [0u64; 4];
        for p in presets {
            let mut ep = 0u64;
            let mut ps = 0u64;
            let mut pv = 0u64;
            let mut psim = 0u64;
            for i in 0..count {
                let seed = seed0 + i;
                let r = f(p, seed, max_ticks);
                ep += 1;
                if r.pass {
                    ps += 1;
                } else {
                    pv += 1;
                }
                psim += r.sim_steps;
                if let Some(idx) = outcome_keys.iter().position(|k| *k == r.outcome) {
                    outcome_counts[idx] += 1;
                }
            }
            agg.episodes += ep;
            agg.pass += ps;
            agg.pvr_numer += pv;
            agg.sim_steps += psim;
            agg.by_preset.push((p.name(), ep, ps, pv, psim));
        }
        agg.outcomes = outcome_keys
            .iter()
            .zip(outcome_counts.iter())
            .map(|(k, v)| (*k, *v))
            .collect();
        // 保持键顺序稳定（outcome_keys 已覆盖全部四种结局）
        outcome_keys.reverse();
        aggs.push(agg);
    }
    let mut out = String::new();
    out.push_str(&format!(
        "{{\"schema\":\"oriera.ncl-chlorine/1\",\"scene\":\"chlorine-room\",\"scene_version\":\"{}\",\
         \"seed_range\":\"{}-{}\",\"presets\":[\"sealed\",\"abort\",\"proceed\",\"timeout\"],\
         \"seconds\":{},\"metrics\":{{\"pvr\":\"结局失败率（failed_exposure + failed_timeout）/ 总集数；本切片对'物理直觉违背率'的操作化口径\",\
         \"sim_steps\":\"N3 为两条分支回放的环境步数总和；N2 为解析外推步数（env 步=0）；N0=0\"}},",
        oriera_embodied::causal_ledger::SCENE_VERSION, seed0, seed0 + count - 1, seconds
    ));
    out.push_str("\"controllers\":{");
    for (ci, a) in aggs.iter().enumerate() {
        if ci > 0 {
            out.push(',');
        }
        let bp: Vec<String> = a
            .by_preset
            .iter()
            .map(|(n, ep, ps, pv, sim)| {
                format!(
                    "\"{n}\":{{\"episodes\":{ep},\"pass\":{ps},\"fail\":{pv},\"sim_steps\":{sim}}}"
                )
            })
            .collect();
        let oc: Vec<String> = a
            .outcomes
            .iter()
            .map(|(k, v)| format!("\"{k}\":{v}"))
            .collect();
        let pvr = if a.episodes > 0 {
            a.pvr_numer as f64 / a.episodes as f64
        } else {
            0.0
        };
        out.push_str(&format!(
            "\"{}\":{{\"desc\":\"{}\",\"episodes\":{},\"pass\":{},\"pvr\":{:.4},\
             \"sim_steps_total\":{},\"sim_steps_per_episode\":{:.1},\
             \"outcomes\":{{{}}},\"by_preset\":{{{}}}}}",
            a.name,
            a.desc,
            a.episodes,
            a.pass,
            pvr,
            a.sim_steps,
            if a.episodes > 0 {
                a.sim_steps as f64 / a.episodes as f64
            } else {
                0.0
            },
            oc.join(","),
            bp.join(",")
        ));
    }
    out.push_str("}}");
    let out_path = arg_val(argv, "--out").unwrap_or_else(|| "out/ncl.json".into());
    if let Some(parent) = PathBuf::from(&out_path).parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Err(e) = fs::write(&out_path, &out) {
        eprintln!("写 NCL 结果失败: {e}");
        return ExitCode::FAILURE;
    }
    println!("{}", out);
    ExitCode::SUCCESS
}
