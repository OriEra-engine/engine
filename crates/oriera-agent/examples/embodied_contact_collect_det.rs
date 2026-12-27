//! P2-⑭ 接触轴确定性采集器（TRAINING-PLAN §7.8，report-only）：在 P2-⑫ 协议之上
//! 将采集热路径的 sinf/cosf/atan2f/acosf/sqrtf 全部换为 libm 纯 Rust 实现，
//! 构建时开启 oriera-agent/rigid3d-det（rapier3d/parry3d enhanced-determinism），
//! 消除 glibc libm 按 CPU 分派造成的跨主机 1 ulp 差异（P2-⑬ CI vs 落库 Linux）。
//! 协议（335 tick、period 12、amp 0.12、holding 过滤、12 集双带）与原版完全一致，
//! 仅数值库与输出 protocol id 不同；原 `embodied_contact_collect.rs` 保持冻结。
//!
//! 与 `embodied_sim_collect` 分开：不改动 P2-⑩/⑪ 的源码锚点与任何既有路径。
//! 协议：pick_place 前 5 个脚本相位（接近/下降/夹取/抬升/搬到目标上方，
//! 70+60+40+70+95 = 335 tick）之后夹爪保持闭合，在目标上方 0.20 m 保持姿态
//! 叠加绕各关节相位的开环正弦抖动（默认周期 12 tick、幅值 0.12 rad），
//! 只写出 `observation.state`（21 维，含 holding 位）与 `action`（5 维），
//! 供 `scripts/identify_contact_pd.py` 从 tick 335 起做 holding == true
//! 过滤的 j0 PD 回归。采集口径复刻 `course@v1` 的 12 集种子带（seed0 +
//! 退化重抽 65536 位移带），确定性：同 seed 双跑逐位一致。
//!
//! Run:
//!   cargo build --release -p oriera-agent --example embodied_contact_collect_det \
//!     --features rigid3d,cam,spec,urdf,rigid3d-det
//!   target/release/examples/embodied_contact_collect_det \
//!     --spec crates/oriera-embodied/specs/official/tabletop-4dof-pick.json \
//!     --episodes 12 --seed0 1000 --density-scale 2.00 \
//!     --out /tmp/contact-pd/main/dens200

use oriera_agent::embodied_env::{EmbodiedEnv, ObsLayout, PhysicsPerturbation, TableTopEnv};
use oriera_agent::spec::SceneSpec;
use oriera_subsys::RobotSpec;
use std::io::Write as _;
use std::path::Path;

// P2-⑭：rapier3d 0.36 关节求解器内部仍直接调用 f32::sin_cos/exp/pow 等（走 glibc libm，
// 按 CPU 分派产生 1 ulp 跨主机差；enhanced-determinism 未覆盖这些直接调用）。在采集器
// 可执行文件内定义同名 C 符号并转发到 libm 纯 Rust 实现，链接时优先绑定到本二进制，
// 使整条采集/物理求解路径的超越函数与主机 CPU 无关。只影响本 example 的二进制。
#[no_mangle]
pub extern "C" fn sinf(x: f32) -> f32 {
    libm::sinf(x)
}

#[no_mangle]
pub extern "C" fn cosf(x: f32) -> f32 {
    libm::cosf(x)
}

#[no_mangle]
pub unsafe extern "C" fn sincosf(x: f32, s: *mut f32, c: *mut f32) {
    let (sin, cos) = libm::sincosf(x);
    *s = sin;
    *c = cos;
}

#[no_mangle]
pub extern "C" fn acosf(x: f32) -> f32 {
    libm::acosf(x)
}

#[no_mangle]
pub extern "C" fn asinf(x: f32) -> f32 {
    libm::asinf(x)
}

#[no_mangle]
pub extern "C" fn atan2f(y: f32, x: f32) -> f32 {
    libm::atan2f(y, x)
}

#[no_mangle]
pub extern "C" fn powf(x: f32, y: f32) -> f32 {
    libm::powf(x, y)
}

#[no_mangle]
pub extern "C" fn expf(x: f32) -> f32 {
    libm::expf(x)
}

#[no_mangle]
pub extern "C" fn log2f(x: f32) -> f32 {
    libm::log2f(x)
}

struct Args {
    spec: String,
    episodes: u64,
    seed0: u64,
    density_scale: f32,
    friction_delta: f32,
    period: f32,
    amp: f32,
    out: String,
}

const USAGE: &str = "embodied_contact_collect --spec FILE --out DIR [options]
  --episodes N        kept episodes（默认 12；course@v1 种子带含退化重抽）
  --seed0 S           抽签种子（默认 1000；main=1000 / holdout=2000）
  --density-scale X   物体密度缩放（默认 1.0；诊断档 2.00）
  --friction-delta X  物体摩擦加性偏移（默认 0.0；诊断档 ±0.30）
  --period N          正弦周期 tick（默认 12）
  --amp X             正弦幅值 rad（默认 0.12）
  --help              显示本帮助";

fn fail(msg: &str) -> ! {
    eprintln!("✗ embodied_contact_collect: {msg}");
    std::process::exit(2);
}

fn parse_args() -> Args {
    let mut a = Args {
        spec: "crates/oriera-embodied/specs/official/tabletop-4dof-pick.json".into(),
        episodes: 12,
        seed0: 1000,
        density_scale: 1.0,
        friction_delta: 0.0,
        period: 12.0,
        amp: 0.12,
        out: String::new(),
    };
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < argv.len() {
        let k = argv[i].as_str();
        let mut next = || -> String {
            i += 1;
            argv.get(i)
                .cloned()
                .unwrap_or_else(|| fail(&format!("{k} 需要参数值；--help 看用法")))
        };
        match k {
            "--help" | "-h" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            "--spec" => a.spec = next(),
            "--out" => a.out = next(),
            "--episodes" => {
                a.episodes = next().parse().unwrap_or_else(|_| fail("--episodes 需整数"))
            }
            "--seed0" => a.seed0 = next().parse().unwrap_or_else(|_| fail("--seed0 需整数")),
            "--density-scale" => {
                a.density_scale = next()
                    .parse()
                    .unwrap_or_else(|_| fail("--density-scale 需数字"))
            }
            "--friction-delta" => {
                a.friction_delta = next()
                    .parse()
                    .unwrap_or_else(|_| fail("--friction-delta 需数字"))
            }
            "--period" => a.period = next().parse().unwrap_or_else(|_| fail("--period 需数字")),
            "--amp" => a.amp = next().parse().unwrap_or_else(|_| fail("--amp 需数字")),
            other => fail(&format!("未知参数 {other}；--help 看用法")),
        }
        i += 1;
    }
    if a.out.is_empty() {
        fail("缺 --out DIR");
    }
    if a.episodes == 0 || a.period < 2.0 || a.amp < 0.0 {
        fail("--episodes 需 >0，--period 需 >=2，--amp 需 >=0");
    }
    a
}

/// One phase of the scripted pick_place baseline (same geometry as
/// `embodied_sim_collect::pick_place_phases`, first 5 phases only).
struct Phase {
    gripper: f32,
    ticks: u64,
    target: fn(obj: [f32; 3], goal: [f32; 3]) -> [f32; 3],
}

fn above(p: [f32; 3], h: f32) -> [f32; 3] {
    [p[0], p[1] + h, p[2]]
}

fn contact_phases() -> Vec<Phase> {
    vec![
        Phase {
            gripper: 0.0,
            ticks: 70,
            target: |o, _g| above(o, 0.12),
        },
        Phase {
            gripper: 0.0,
            ticks: 60,
            target: |o, _g| above(o, 0.030),
        },
        Phase {
            gripper: 1.0,
            ticks: 40,
            target: |o, _g| above(o, 0.030),
        },
        Phase {
            gripper: 1.0,
            ticks: 70,
            target: |o, _g| above(o, 0.20),
        },
        Phase {
            gripper: 1.0,
            ticks: 95,
            target: |_o, g| above(g, 0.20),
        },
    ]
}

/// Arm geometry read off the RobotSpec (same analytic IK as the collect
/// example's scripted baseline; bit-for-bit identical inputs/formulas).
struct IkArm {
    base: [f32; 3],
    shoulder_y: f32,
    links: [f32; 3],
    limits: [(f32, f32); 4],
}

impl IkArm {
    fn from_robot(r: &RobotSpec) -> Result<Self, String> {
        if r.dof() != 4 {
            return Err(format!(
                "接触轴协议只认 4-DoF 桌面臂预设（yaw + 2R + wrist pitch），当前 robot 有 {} 个关节",
                r.dof()
            ));
        }
        let g = r
            .gripper
            .as_ref()
            .ok_or("接触轴协议需要 gripper（tcp_offset 定义指尖）")?;
        let shoulder_link = r.joints[1].child_link;
        Ok(Self {
            base: r.base,
            shoulder_y: r.links[shoulder_link].origin[1],
            links: [
                r.joints[2].anchor[0],
                r.joints[3].anchor[0],
                g.tcp_offset[0],
            ],
            limits: [
                r.joints[0].limits,
                r.joints[1].limits,
                r.joints[2].limits,
                r.joints[3].limits,
            ],
        })
    }
}

fn ik(arm: &IkArm, target: [f32; 3]) -> [f32; 4] {
    let (l1, l2) = (arm.links[0], arm.links[1]);
    let shoulder_y = arm.shoulder_y;
    let dx = target[0] - arm.base[0];
    let dz = target[2] - arm.base[2];
    let yaw = libm::atan2f(-dz, dx);
    let d = libm::sqrtf(dx * dx + dz * dz).clamp(0.06, l1 + l2 - 0.005);
    let h = (target[1] + arm.links[2] - shoulder_y).clamp(-0.38, 0.30);
    let cos_e = ((d * d + h * h - l1 * l1 - l2 * l2) / (2.0 * l1 * l2)).clamp(-1.0, 1.0);
    let elbow = -libm::acosf(cos_e);
    let shoulder =
        libm::atan2f(h, d) - libm::atan2f(l2 * libm::sinf(elbow), l1 + l2 * libm::cosf(elbow));
    let wrist = -std::f32::consts::FRAC_PI_2 - shoulder - elbow;
    let clamp = |v: f32, i: usize| v.clamp(arm.limits[i].0, arm.limits[i].1);
    [
        clamp(yaw, 0),
        clamp(shoulder, 1),
        clamp(elbow, 2),
        clamp(wrist, 3),
    ]
}

struct ObsIdx {
    ee: usize,
    obj_rel: usize,
    goal_rel: usize,
}

impl ObsIdx {
    fn from_layout(layout: &ObsLayout) -> Result<Self, String> {
        let find = |n: &str| {
            layout
                .index_of(n)
                .ok_or_else(|| format!("obs layout 缺少 {n}（接触协议需要 ee/obj_rel/goal_rel）"))
        };
        Ok(Self {
            ee: find("ee.x")?,
            obj_rel: find("obj_rel.x")?,
            goal_rel: find("goal_rel.x")?,
        })
    }
}

fn contact_excite_action(
    obs: &[f32],
    idx: &ObsIdx,
    phases: &[Phase],
    step: u64,
    arm: &IkArm,
    period: f32,
    amp: f32,
) -> [f32; 5] {
    let ee = [obs[idx.ee], obs[idx.ee + 1], obs[idx.ee + 2]];
    let o = idx.obj_rel;
    let g = idx.goal_rel;
    let obj = [ee[0] + obs[o], ee[1] + obs[o + 1], ee[2] + obs[o + 2]];
    let goal = [ee[0] + obs[g], ee[1] + obs[g + 1], ee[2] + obs[g + 2]];
    let mut total = 0u64;
    for phase in phases {
        total += phase.ticks;
    }
    if step < total {
        let mut ticks = 0u64;
        for phase in phases {
            ticks += phase.ticks;
            if step < ticks {
                let mut a = ik(arm, (phase.target)(obj, goal)).to_vec();
                a.push(phase.gripper);
                return a.try_into().expect("5 action dims");
            }
        }
    }
    // 保持段：目标上方 0.20 m，夹爪闭合，绕保持姿态做正弦抖动。
    let mut a = ik(arm, above(goal, 0.20)).to_vec();
    let t = (step - total) as f32;
    let period = period.max(2.0);
    for (i, v) in a.iter_mut().enumerate() {
        *v = (*v + amp * libm::sinf(std::f32::consts::TAU * t / period + i as f32 * 0.7))
            .clamp(arm.limits[i].0, arm.limits[i].1);
    }
    a.push(1.0);
    a.try_into().expect("5 action dims")
}

fn arr_json(v: &[f32]) -> String {
    let mut s = String::with_capacity(v.len() * 12 + 2);
    s.push('[');
    for (i, x) in v.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!("{x}"));
    }
    s.push(']');
    s
}

fn main() {
    let args = parse_args();
    let loaded = SceneSpec::load_file(Path::new(&args.spec))
        .unwrap_or_else(|e| fail(&format!("spec 加载失败：{e}")));
    let spec = loaded.spec;
    let mut env: TableTopEnv = spec.to_env();
    env.perturbation = PhysicsPerturbation {
        density_scale: args.density_scale,
        friction_delta: args.friction_delta,
        ..Default::default()
    };
    let arm = IkArm::from_robot(&env.robot).unwrap_or_else(|e| fail(&e));
    let idx = ObsIdx::from_layout(env.obs_layout()).unwrap_or_else(|e| fail(&e));
    let phases = contact_phases();
    let hold_start: u64 = phases.iter().map(|p| p.ticks).sum();

    let data_dir = Path::new(&args.out)
        .join("lerobot-v21")
        .join("data")
        .join("chunk-000");
    std::fs::create_dir_all(&data_dir)
        .unwrap_or_else(|e| fail(&format!("创建 {:?} 失败：{e}", data_dir)));
    std::fs::create_dir_all(Path::new(&args.out).join("meta"))
        .unwrap_or_else(|e| fail(&format!("创建 meta 目录失败：{e}")));

    // course@v1 抽签：seed0 + draw_index；一旦出现退化集（出生在目标区），
    // 后续 draw 位移到 +65536 带（例：seed0=1000 → 1000, 66538..66548）。
    let mut kept = 0u64;
    let mut draw = 0u64;
    let mut redraw = false;
    let mut kept_seeds: Vec<u64> = Vec::new();
    while kept < args.episodes {
        let seed = if redraw {
            args.seed0 + 65536 + draw
        } else {
            args.seed0 + draw
        };
        draw += 1;
        if !redraw && draw > args.episodes + 1 {
            fail("抽签超过预算仍未凑满集数（异常）");
        }
        let mut obs = env.reset(seed);
        if env.spawn_in_goal_zone() {
            redraw = true;
            continue;
        }
        let ep_path = data_dir.join(format!("episode_{kept:06}.jsonl"));
        let mut fh = std::fs::File::create(&ep_path)
            .unwrap_or_else(|e| fail(&format!("写 {} 失败：{e}", ep_path.display())));
        let max_steps = env.max_steps;
        let mut step = 0u64;
        let mut terminated = false;
        while step < max_steps && !terminated {
            let action =
                contact_excite_action(&obs, &idx, &phases, step, &arm, args.period, args.amp);
            let line = format!(
                "{{\"observation.state\":{},\"action\":{},\"frame_index\":{},\"episode_index\":{},\"index\":{}}}\n",
                arr_json(&obs),
                arr_json(&action),
                step,
                kept,
                kept * max_steps + step
            );
            fh.write_all(line.as_bytes())
                .unwrap_or_else(|e| fail(&format!("写 {} 失败：{e}", ep_path.display())));
            let out = env.step(&action);
            obs = out.obs;
            terminated = out.terminated;
            step += 1;
        }
        kept_seeds.push(seed);
        kept += 1;
    }

    let rep = serde_json::json!({
        "schema": "oriera.contact_miner_report/1",
        "dt": env.dt,
        "episodes": kept,
        "seeds": kept_seeds,
        "spec_hash": spec.spec_hash_hex(),
        "randomization": env.randomization_receipt().to_string(),
        "protocol": {
            "id": "contact@v1-det",
            "seed0": args.seed0,
            "episodes": kept,
            "note": "接触轴确定性采集器：同 course@v1 种子带/退化重抽；trig=libm；不跑 success 闸门",
        },
        "contact_protocol": {
            "period_ticks": args.period,
            "amp_rad": args.amp,
            "hold_start_skip_ticks": hold_start,
            "density_scale": args.density_scale,
            "friction_delta": args.friction_delta,
            "deterministic_trig": "libm-0.2.16+rapier3d/enhanced-determinism",
        },
        "success_rate": 0.0,
        "success_once_rate": 0.0,
    });
    std::fs::write(
        Path::new(&args.out).join("eval_report.json"),
        serde_json::to_string_pretty(&rep).unwrap_or_else(|e| fail(&e.to_string())),
    )
    .unwrap_or_else(|e| fail(&format!("写 eval_report.json 失败：{e}")));
    eprintln!(
        "✓ contact det miner: {} 集 seed0={} → {}（hold_start={hold_start} tick, period={}, amp={}, trig=libm）",
        kept, args.seed0, args.out, args.period, args.amp
    );
}
