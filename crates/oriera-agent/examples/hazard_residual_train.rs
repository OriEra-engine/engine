//! 残差策略训练：ARS（无梯度）+ 手写前馈网络（40→24→4，1084 参数）。
//!
//! 动作 = 脚本策略输出 + 网络输出（缩放后裁剪）；判据代码一个字没动。
//! 训练集是**混合档位**：`marginal` 20 个 seed（主指标）+ `nominal`/`stiff` 各 6 个
//! （防止把已知答案练坏）。主指标看 `marginal` 的成功数。
//!
//! 确定性：方向由固定种子的 xorshift64* 采样，评估顺序固定，同一份代码同一份日志
//! 逐字节可复现；权重导出成 JSON（CLI/页面读同一份）。
//!
//! 用法：
//!   hazard_residual_train --iters 120 --dirs 16 --out policy.json --log curve.csv
//!   hazard_residual_train --eval policy.json        # 三档全量 20 seed 的 before/after
//!   hazard_residual_train --init policy.json ...    # 热启动继续练
//!   hazard_residual_train --probe                   # 诊断：手写「抓握期先关一点」的上限

use oriera_embodied::hazard::{HazardConfig, HazardEnv, Preset, Scenario, OBS_DIM, RESIDUAL_DIM};
use oriera_embodied::hazard_policy::ResidualPolicy;

const SEEDS: [u64; 20] = [
    7, 3, 61, 88, 128, 199, 251, 317, 402, 466, 519, 587, 633, 700, 744, 801, 862, 907, 951, 998,
];
/// 训练时 nominal / stiff 各自只取前 6 个 seed（省时间，验收再跑全 20）。
const GUARD_SEEDS: usize = 6;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn uniform(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / 16_777_216.0
    }
    fn gauss(&mut self) -> f32 {
        let u1 = self.uniform().max(1e-7);
        let u2 = self.uniform();
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f32::consts::PI * u2).cos()
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Rollout {
    ok: bool,
    done_tick: Option<u64>,
    ret: f64,
    /// 收尾时的保持进度（tick），失败集的连续信号
    hold: u64,
}

fn new_env(preset: Preset) -> HazardEnv {
    let cfg = HazardConfig::default();
    let sc = Scenario::from_seed(0);
    HazardEnv::with_preset(&cfg, &sc, preset, 90 * 60)
}

fn rollout(policy: &ResidualPolicy, preset: Preset, seed: u64) -> Rollout {
    let mut env = new_env(preset);
    env.reset(seed);
    let mut obs = env.observe();
    let mut ret = 0.0;
    loop {
        let out = env.step(policy.act(&obs));
        ret += out.reward;
        obs = out.obs;
        if out.done {
            return Rollout {
                ok: env.done_tick().is_some(),
                done_tick: env.done_tick(),
                ret,
                hold: env.hold_ticks(),
            };
        }
    }
}

/// 并行跑一批 (preset, seed)；每个 episode 独立、无共享状态。
fn evaluate_batch(policy: &ResidualPolicy, eps: &[(Preset, u64)], threads: usize) -> Vec<Rollout> {
    let n = eps.len();
    let chunk = n.div_ceil(threads.max(1));
    let mut out = vec![Rollout::default(); n];
    std::thread::scope(|s| {
        for (ci, half) in out.chunks_mut(chunk).enumerate() {
            let p = policy.clone();
            let lo = ci * chunk;
            let hi = (lo + half.len()).min(n);
            let slice = &eps[lo..hi];
            s.spawn(move || {
                for (i, r) in half.iter_mut().enumerate() {
                    *r = rollout(&p, slice[i].0, slice[i].1);
                }
            });
        }
    });
    out
}

/// 诊断用的手写残留：抓握期抢着闭阀。它的成绩 = 这片动作空间的「手算上限」，
/// 用来判断学不出来是网络不行还是动作空间本来就没那么大。
fn probe_act(obs: &[f32; OBS_DIM]) -> [f32; RESIDUAL_DIM] {
    let mut a = [0.0f32; RESIDUAL_DIM];
    let phase = (obs[19] * 6.0).round() as i32;
    let open = obs[7] * 90.0;
    // 只有「抓握中」阀才动（手没抓住时 `step` 直接不改开度），
    // 所以在抓握那 24 tick 里抢着先关一点，是残差唯一能提前的时间。
    if phase == 1 && open > 5.0 {
        a[3] = -1.0;
    }
    a
}

fn mean_ret(rs: &[Rollout]) -> f64 {
    rs.iter().map(|r| r.ret).sum::<f64>() / rs.len().max(1) as f64
}

fn count_ok(rs: &[Rollout]) -> usize {
    rs.iter().filter(|r| r.ok).count()
}

/// 主指标是 marginal 成功数；差几 tick 的失败按保持进度给一点部分分
///（回报几乎纯二值，没有这一项 ARS 就是逐个 seed 乱翻）。
/// 守护档（nominal/stiff）只看成功数，每丢一集扣 1.5 集主指标。
fn fitness(rs: &[Rollout], n_main: usize) -> f64 {
    let mut main = 0.0;
    for r in &rs[..n_main] {
        main += if r.ok {
            1.0
        } else {
            0.5 * (r.hold as f64 / 120.0)
        };
    }
    let guard_ok = count_ok(&rs[n_main..]) as f64;
    let guard_n = (rs.len() - n_main) as f64;
    main + 0.02 * mean_ret(rs) - 1.5 * (guard_n - guard_ok)
}

fn main() {
    // ---- 诊断：手写预热残留 ----
    if std::env::args().any(|a| a == "--probe") {
        for (name, preset) in [
            ("marginal", Preset::Marginal),
            ("stiff", Preset::Stiff),
            ("nominal", Preset::Nominal),
        ] {
            let mut ok = 0;
            let mut times = Vec::new();
            for seed in SEEDS {
                let mut env = new_env(preset);
                env.reset(seed);
                let mut obs = env.observe();
                loop {
                    let o = env.step(probe_act(&obs));
                    obs = o.obs;
                    if o.done {
                        break;
                    }
                }
                if let Some(t) = env.done_tick() {
                    ok += 1;
                    times.push(t as f64 / 60.0);
                } else {
                    println!(
                        "   seed {seed:>4} 差 {} tick（保持 {:>3}/120）",
                        120u64.saturating_sub(env.hold_ticks()),
                        env.hold_ticks()
                    );
                }
            }
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!(
                "{name}: {ok}/20  完成 {:.2}/{:.2}/{:.2}",
                times.first().copied().unwrap_or(0.0),
                times.get(times.len() / 2).copied().unwrap_or(0.0),
                times.last().copied().unwrap_or(0.0)
            );
        }
        return;
    }

    let mut iters = 120usize;
    let mut dirs = 16usize;
    let mut alpha = 0.03f32;
    let mut delta = 0.02f32;
    let mut threads = 8usize;
    let mut rng_seed = 1u64;
    let mut out_path = "/tmp/hz_policy.json".to_string();
    let mut log_path = "/tmp/hz_curve.csv".to_string();
    let mut eval_path: Option<String> = None;
    let mut init_path: Option<String> = None;

    let argv: Vec<String> = std::env::args().collect();
    let mut it = argv.iter().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--iters" => iters = it.next().and_then(|v| v.parse().ok()).unwrap_or(iters),
            "--dirs" => dirs = it.next().and_then(|v| v.parse().ok()).unwrap_or(dirs),
            "--alpha" => alpha = it.next().and_then(|v| v.parse().ok()).unwrap_or(alpha),
            "--delta" => delta = it.next().and_then(|v| v.parse().ok()).unwrap_or(delta),
            "--threads" => threads = it.next().and_then(|v| v.parse().ok()).unwrap_or(threads),
            "--rng" => rng_seed = it.next().and_then(|v| v.parse().ok()).unwrap_or(rng_seed),
            "--eval" => eval_path = it.next().cloned(),
            "--init" => init_path = it.next().cloned(),
            "--out" => out_path = it.next().cloned().unwrap_or(out_path),
            "--log" => log_path = it.next().cloned().unwrap_or(log_path),
            other => {
                eprintln!("不认识的参数 {other}");
                std::process::exit(2);
            }
        }
    }

    // ---- 评测模式：三档全量 20 seed ----
    if let Some(path) = eval_path {
        let txt = std::fs::read_to_string(&path).expect("读策略");
        let policy = ResidualPolicy::from_json(&txt).expect("解析策略");
        for (name, preset) in [
            ("nominal", Preset::Nominal),
            ("stiff", Preset::Stiff),
            ("marginal", Preset::Marginal),
        ] {
            let eps: Vec<(Preset, u64)> = SEEDS.iter().map(|s| (preset, *s)).collect();
            let rs = evaluate_batch(&policy, &eps, threads);
            let mut times: Vec<f64> = rs
                .iter()
                .filter_map(|r| r.done_tick.map(|t| t as f64 / 60.0))
                .collect();
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            for (seed, r) in SEEDS.iter().zip(rs.iter()) {
                if !r.ok {
                    let mut env = new_env(preset);
                    env.reset(*seed);
                    let mut obs = env.observe();
                    while env.tick() < env.max_ticks() {
                        let o = env.step(policy.act(&obs));
                        obs = o.obs;
                        if o.done {
                            break;
                        }
                    }
                    println!(
                        "   seed {seed:>4} 未完成 tick {} 峰值 {:.3} 暴露 {:.1} 保持 {:.2}s",
                        env.tick(),
                        env.peak_conc(),
                        env.exposure(),
                        env.hold_ticks() as f64 / 60.0
                    );
                }
            }
            println!(
                "{name}: {}/20  完成 min {:.2} 中位 {:.2} max {:.2}",
                count_ok(&rs),
                times.first().copied().unwrap_or(0.0),
                times.get(times.len() / 2).copied().unwrap_or(0.0),
                times.last().copied().unwrap_or(0.0)
            );
        }
        return;
    }

    // ---- 训练集：marginal 全 20 + nominal/stiff 各 6 ----
    let mut train: Vec<(Preset, u64)> = SEEDS.iter().map(|s| (Preset::Marginal, *s)).collect();
    let n_main = train.len();
    for s in SEEDS.iter().take(GUARD_SEEDS) {
        train.push((Preset::Nominal, *s));
    }
    for s in SEEDS.iter().take(GUARD_SEEDS) {
        train.push((Preset::Stiff, *s));
    }

    let mut policy = match init_path {
        Some(ref p) => {
            let txt = std::fs::read_to_string(p).expect("读初始策略");
            ResidualPolicy::from_json(&txt).expect("解析初始策略")
        }
        None => ResidualPolicy::zeros(),
    };
    let mut theta = policy.params();
    let nparam = theta.len();
    let mut rng = Rng::new(rng_seed);
    let t0 = std::time::Instant::now();

    let base = evaluate_batch(&policy, &train, threads);
    let mut best_score = fitness(&base, n_main);
    let mut best_theta = theta.clone();
    println!(
        "脚本基线（零残留）：marginal {}/20，nominal {}/{}，stiff {}/{}",
        count_ok(&base[..n_main]),
        count_ok(&base[n_main..n_main + GUARD_SEEDS]),
        GUARD_SEEDS,
        count_ok(&base[n_main + GUARD_SEEDS..]),
        GUARD_SEEDS
    );

    let mut log = String::from("iter,marginal_ok,nominal_ok,stiff_ok,mean_ret,best_score\n");
    log.push_str(&format!(
        "0,{},{},{},{:.4},{:.4}\n",
        count_ok(&base[..n_main]),
        count_ok(&base[n_main..n_main + GUARD_SEEDS]),
        count_ok(&base[n_main + GUARD_SEEDS..]),
        mean_ret(&base),
        best_score
    ));

    for iter in 1..=iters {
        let mut vs: Vec<Vec<f32>> = Vec::with_capacity(dirs);
        for _ in 0..dirs {
            let mut v: Vec<f32> = (0..nparam).map(|_| rng.gauss()).collect();
            let norm = (v.iter().map(|x| x * x).sum::<f32>()).sqrt().max(1e-12);
            for x in v.iter_mut() {
                *x /= norm;
            }
            vs.push(v);
        }

        let mut results: Vec<(f32, Vec<f32>)> = Vec::with_capacity(dirs * 2);
        for v in &vs {
            for sign in [1.0f32, -1.0f32] {
                let mut cand = theta.clone();
                for i in 0..nparam {
                    cand[i] = theta[i] + sign * delta * v[i];
                }
                policy.set_params(&cand);
                let rs = evaluate_batch(&policy, &train, threads);
                let signed: Vec<f32> = v.iter().map(|x| x * sign).collect();
                results.push((fitness(&rs, n_main) as f32, signed));
            }
        }

        // 按排名加权（ARS v2 的 rank scaling）
        let mut order: Vec<usize> = (0..results.len()).collect();
        order.sort_by(|&a, &b| results[a].0.partial_cmp(&results[b].0).unwrap());
        let m = results.len();
        let mut update = vec![0.0f32; nparam];
        for (rank, &idx) in order.iter().enumerate() {
            let w = (rank as f32 / (m.max(2) - 1) as f32) * 2.0 - 1.0;
            let v = &results[idx].1;
            for i in 0..nparam {
                update[i] += w * v[i];
            }
        }
        let step = alpha / (dirs as f32 * delta);
        for i in 0..nparam {
            theta[i] = (theta[i] + step * update[i]).clamp(-4.0, 4.0);
        }

        policy.set_params(&theta);
        let cur = evaluate_batch(&policy, &train, threads);
        let score = fitness(&cur, n_main);
        if score > best_score {
            best_score = score;
            best_theta = theta.clone();
        }
        let mok = count_ok(&cur[..n_main]);
        let nok = count_ok(&cur[n_main..n_main + GUARD_SEEDS]);
        let sok = count_ok(&cur[n_main + GUARD_SEEDS..]);
        log.push_str(&format!(
            "{},{},{},{},{:.4},{:.4}\n",
            iter,
            mok,
            nok,
            sok,
            mean_ret(&cur),
            best_score
        ));
        if iter % 5 == 0 || iter == 1 {
            println!(
                "iter {:>3}  marginal {}/20  nominal {}/{}  stiff {}/{}  回报 {:+.3}  最好 {:.3}  用时 {:.0}s",
                iter,
                mok,
                nok,
                GUARD_SEEDS,
                sok,
                GUARD_SEEDS,
                mean_ret(&cur),
                best_score,
                t0.elapsed().as_secs_f32()
            );
        }
    }

    policy.set_params(&best_theta);
    std::fs::write(&out_path, policy.to_json()).expect("写策略");
    std::fs::write(&log_path, log).expect("写日志");
    println!(
        "最好 fitness {:.3}；{} 参数；导出 {} / {}",
        best_score,
        ResidualPolicy::param_count(),
        out_path,
        log_path
    );
}
