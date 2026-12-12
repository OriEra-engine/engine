//! `hazard_valve` — 危化泄漏处置切片（`examples/18-hazard-valve`）的一次采集。
//!
//! 一条命令跑完一集，落三样东西到 `--out`：
//!
//! - `trace.jsonl`：逐 tick 的四数读数 + 逐条判据 + 当时那句人话理由
//!   （页面的时间轴就拖在这份文件上，页面不算模型、不算判据）；
//! - `summary.json`：结算（耗时 / 峰值浓度 / 累计暴露 / 中途反弹 / 卡在哪一条）；
//! - `trace.meta.json`：seed、步长、阈值、场景常数——页面顶部挂的那份说明。
//!
//! 用法：
//! ```text
//! cargo run -q -p oriera-agent --example hazard_valve -- --seed 7 --out out/hazard-7
//! ```
//!
//! 确定性：同 seed 两次跑出来 `trace.jsonl` 逐字节相同（`cmp` 就能验）。

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use oriera_embodied::hazard::{self, HazardConfig, Preset, Scenario};
use oriera_embodied::hazard_policy::ResidualPolicy;

fn main() -> ExitCode {
    let mut seed: u64 = 7;
    let mut out = PathBuf::from("out/hazard-valve");
    let mut seconds: f64 = 90.0;
    // 判成之后再多看几 tick（测试用：pick_place 就是在「判成那一刻」之后翻的）
    let mut tail: u64 = 0;
    // 覆盖初开度（测试用：0° / 30° / 60° / 90° 边界）
    let mut open0: Option<f64> = None;
    // 扫 λ 边界用：压过档位给的衰减系数，只为把曲线画出来，不改档位定义。
    let mut lambda: Option<f64> = None;
    // 难度档：nominal = 加档位之前的默认行为
    let mut preset = Preset::Nominal;
    // 挂一份训练出来的残差策略（页面 `?policy=trained` 读的就是它跑出来的 trace）
    let mut policy: Option<ResidualPolicy> = None;
    let mut policy_path: Option<PathBuf> = None;
    let mut argv = std::env::args().skip(1);
    while let Some(a) = argv.next() {
        match a.as_str() {
            "--seed" => match argv.next().and_then(|v| v.parse().ok()) {
                Some(v) => seed = v,
                None => return usage("--seed 要一个整数"),
            },
            "--out" => match argv.next() {
                Some(v) => out = PathBuf::from(v),
                None => return usage("--out 要一个目录"),
            },
            "--seconds" => match argv.next().and_then(|v| v.parse::<f64>().ok()) {
                // 演示「跑到一半就停、卡在哪条」用：--seconds 15
                Some(v) if v > 0.0 => seconds = v,
                _ => return usage("--seconds 要一个正数"),
            },
            "--tail" => match argv.next().and_then(|v| v.parse::<u64>().ok()) {
                Some(v) => tail = v,
                None => return usage("--tail 要一个非负整数（tick 数）"),
            },
            "--open0" => match argv.next().and_then(|v| v.parse::<f64>().ok()) {
                Some(v) if (0.0..=90.0).contains(&v) => open0 = Some(v),
                _ => return usage("--open0 要 0..=90 的度数"),
            },
            "--lambda" => match argv.next().and_then(|v| v.parse::<f64>().ok()) {
                Some(v) if v > 0.0 && v.is_finite() => lambda = Some(v),
                _ => return usage("--lambda 要一个正数"),
            },
            "--preset" => match argv.next().as_deref().and_then(Preset::parse) {
                Some(p) => preset = p,
                None => return usage("--preset 只认 nominal|stiff|novent|compound|marginal"),
            },
            "--policy" => match argv.next() {
                Some(v) => policy_path = Some(PathBuf::from(v)),
                None => return usage("--policy 要一个 JSON 路径"),
            },
            "-h" | "--help" => return usage(""),
            other => return usage(&format!("不认识的参数 {other}")),
        }
    }

    let mut cfg = HazardConfig::default();
    let mut sc = Scenario::from_seed(seed);
    if let Some(v) = open0 {
        sc.open0_deg = v;
    }
    preset.apply(&mut cfg, &mut sc);
    if let Some(v) = lambda {
        cfg.decay_lambda = v;
    }
    let t0 = std::time::Instant::now();
    let budget = ((seconds / hazard::DT).round() as u64).max(1);
    if let Some(p) = &policy_path {
        let txt = match fs::read_to_string(p) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("读不到策略 {}: {e}", p.display());
                return ExitCode::FAILURE;
            }
        };
        match ResidualPolicy::from_json(&txt) {
            Some(rp) => policy = Some(rp),
            None => {
                eprintln!("策略解析失败 {}", p.display());
                return ExitCode::FAILURE;
            }
        }
    }
    let ep = hazard::run_full_with(&cfg, &sc, budget, tail, policy.as_ref());
    let wall = t0.elapsed().as_secs_f64();

    if let Err(e) = fs::create_dir_all(&out) {
        eprintln!("建目录失败 {}: {e}", out.display());
        return ExitCode::FAILURE;
    }

    let mut trace = String::with_capacity(ep.rows.len() * 220);
    for r in &ep.rows {
        trace.push_str(&hazard::row_json(r));
        trace.push('\n');
    }
    let meta = format!(
        "{{\"schema\":\"oriera.hazard-valve.trace/1\",\"spec\":{},\
         \"model_note\":\"流体与扩散是一阶简化模型（集中参数、三个采样点、无网格），不是 CFD\",\
         \"judge\":\"开度≤5° ∧ 流量≤额定5% ∧ 三点浓度≤阈值 ∧ 臂在安全位，连续保持 2.0 s\"}}",
        hazard::spec_snapshot_preset(&cfg, &sc, preset)
    );
    let mut summary = format!(
        "{{\"schema\":\"oriera.hazard-valve.summary/1\",\"seed\":{seed},\
         \"ticks\":{},\"duration_s\":{:.3},\"done_tick\":{},\"done_s\":{},\
         \"peak_conc_mg_m3\":{:.4},\"exposure_mg_s_m3\":{:.3},\"rebound\":{},\
         \"hold_ticks\":{},\"verdict\":\"{}\"}}",
        ep.rows.len(),
        ep.rows.last().map(|r| r.t).unwrap_or(0.0),
        ep.done_tick
            .map(|t| t.to_string())
            .unwrap_or_else(|| "null".into()),
        ep.done_tick
            .map(|t| format!("{:.3}", t as f64 * hazard::DT))
            .unwrap_or_else(|| "null".into()),
        ep.peak_conc,
        ep.exposure,
        ep.rebound,
        hazard::HOLD_TICKS,
        ep.verdict,
    );

    // 挂了残差策略才写这两个字段，不挂的产物保持原样。
    if policy.is_some() {
        summary = summary.replacen("\"ticks\"", "\"policy\":\"residual-trained\",\"ticks\"", 1);
    }
    // 默认档不写 preset 字段：入库的 seed 7 那份 data/trace.json 因此逐字节不变。
    if preset != Preset::Nominal {
        summary = summary.replacen(
            "\"ticks\"",
            &format!("\"preset\":\"{}\",\"ticks\"", preset.name()),
            1,
        );
    }

    for (name, body) in [
        ("trace.jsonl", &trace),
        ("trace.meta.json", &meta),
        ("summary.json", &summary),
    ] {
        if let Err(e) = fs::write(out.join(name), body) {
            eprintln!("写 {name} 失败: {e}");
            return ExitCode::FAILURE;
        }
    }

    println!("{}", ep.verdict);
    println!(
        "峰值 {:.2} mg/m³ · 累计暴露 {:.1} mg·s/m³ · 中途反弹 {} · {} tick · {:.0} ms（{}）",
        ep.peak_conc,
        ep.exposure,
        if ep.rebound { "有" } else { "无" },
        ep.rows.len(),
        wall * 1000.0,
        preset.name()
    );
    println!("写出 {}", out.display());
    ExitCode::SUCCESS
}

fn usage(msg: &str) -> ExitCode {
    if !msg.is_empty() {
        eprintln!("{msg}");
    }
    eprintln!(
        "用法: hazard_valve [--seed N] [--out DIR] [--seconds S] [--tail N] [--open0 DEG] \
         [--preset nominal|stiff|novent|compound|marginal] [--lambda L]"
    );
    ExitCode::from(2)
}
