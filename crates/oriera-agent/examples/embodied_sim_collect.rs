// Embodied 3D collection (PLAN-embodied-sim) — the lab batch runner.
//
// Drives [`TableTopEnv`] (L9 environment contract × L6 `rigid3d`
// multibody backend) with analytic-IK scripted baselines across the
// task family, records every step into a **LeRobotDataset v2.1** tree
// (JSONL rows + camera PNG frames + full meta; `--lerobot-v3` adds the
// v3.0 tree) and pins the reproducibility claim: with
// `--verify-determinism=full` (the default) the whole collection runs
// TWICE and both runs must be bit-identical — dataset, rewards and the
// per-episode `sim_fingerprint` receipts (#66 + #67 at sim
// granularity).
//
// **M0a (PLAN-embodied-general)**: the experiment is a spec. `--spec`
// loads a `oriera.scene/2` JSON (v1 drafts auto-migrate, `extends`
// overlays resolve against `specs/official/`), `--set a.b=v` overrides
// fields (they enter the hash), and the legacy `--task` path builds
// the exact same spec through `SceneSpec::preset` — both paths run the
// same code and the receipt carries `spec_hash`. The scripted IK
// baseline reads the arm geometry from the RobotSpec (4-DoF preset
// only — honest error otherwise).
//
// **M0b (PLAN §四 M0b / §9.1 P-1/P-3/P-5/P-10)**:
// - versioned protocols: `--protocol course@v1` (default = the
//   classroom contract, 12 episodes + 90% hard gate) or
//   `paper@v1` (≥100 episodes, record-only) — one `evaluate()` entry,
//   protocol id + parameter hash in every report;
// - provenance: a `run_manifest.json` (resolved spec, spec_hash, git
//   SHA+dirty, Cargo.lock hash, rustc/rapier, features, OS/arch,
//   command line) lands next to every dataset;
// - batch flags: `--seed N` (overrides seed0), `--gate=hard|report`,
//   `--verify-determinism=full|sample|off`, `--runs-root runs/` →
//   `runs/<hash8>/<method-p<proto8>>/<seed>/` layout with
//   skip-if-done resume, `--fingerprints FILE` → the scheme-v2 golden
//   fingerprint file (`contracts/golden/embodied_fingerprints.v2.json`
//   is generated with exactly this flag);
// - 脱敏导出（P-B3）：`--sanitize` 让 manifest 不带 resolved spec 全文，
//   只留 spec_hash；oriera_spec.json 不落盘。对外交换数据用。
//
// - `eval_report.json` carries the three fingerprint views
//   (`episode_state_hashes` pure-state, `_v1` legacy, `_v2`
//   identity-complete) plus the Wilson interval and gate verdict.
//
// An `eval_report.json` lands next to the dataset: per-episode
// outcome plus the success rate with a Wilson 95% interval — the
// reporting format lab experiments are held to.
//
// **P1-A1 (PLAN-embodied-v3 §二 #11) — episode 级断点续跑**：run 级
// skip 名不副实（paper@v1 100 集崩在第 99 集 = 40 分钟归零）。每完成
// 一集即把该集行写到**最终 v2.1 布局**（`lerobot-v21/data/chunk-000/
// episode_XXXXXX.jsonl`——converter 本来就吃这个文件——加相机 PNG 帧
// 目录与 `meta/episodes.jsonl` 追加行），并把抽签日志（seed / 成功 /
// steps / 指纹 / 是否退化重抽）原子提交到 `lerobot-v21/progress.json`。
// 同一 `--out`/`--runs-root` 目录中途崩溃后重跑同一条命令：日志里已有
// 的抽签按记录重放——保留集直接从盘上读回（不重采），退化重抽按日志
// 还原 65536 位移种子带——只补缺的集。结束时 `write_dir` 照旧全量重写
// meta（info/stats/tasks/episodes/MANIFEST）+ receipt，converter 不用
// 改；resume 跑与连续跑的最终数据树逐位一致。`--force` 清空 checkpoint
// 全量重采；`--runs-root` 的「完成即跳过」（eval_report.json 在 = 跳）
// 语义不变，两种布局都支持续跑。
//
// **M2 (PLAN §9.1 U-8)**: `--export npz` additionally writes the same
// rows as bare numpy archives (`<out>/npz/episode_{i:06}.npz`:
// `obs_{i}.npy` / `act_{i}.npy` float32 + `meta.json`; hand-written
// stored ZIP, zero new crates) next to — not instead of — the LeRobot
// trees. Without `--export` nothing changes. There is no
// `--export parquet`: parquet stays on the pyarrow converter
// (`scripts/jsonl_to_lerobot_v21.py`), Rust adds no parquet crate.
//
// **P1-B1 (PLAN-embodied-v3 §二 #12，PUGC 第一公里) — `--urdf-robot`
// 全链 CLI**：自家 URDF 一条命令进采集。`--urdf-robot <file.urdf>` 走
// `UrdfReport::to_robot_spec` 全链导入（N 轴串联链 + mimic/prismatic
// 两指夹爪 + mesh→凸包/包络诚实降级）并**替换**所选 preset（`--spec`/
// `--task`，默认金标）的 robot——scene/task/DR 沿用 preset，组合成 v2
// spec 后走同一 evaluate 管线（spec_hash 自然不同 = 新实验）。
// `--urdf-gripper <file.urdf>` 外部两指夹爪挂末体法兰；
// `--mesh-base <dir>` / `--mesh-package <name=dir>` 透传
// RobotSpecOpts（STL→凸包点集）；`--urdf-mount <x,y,z>` 落地安装位
// （默认 = 被替换 preset 的 base，即桌沿）；`--urdf-mount-rpy <r,p,y>`
// base 安装朝向（P2：URDF 世界系 rpy，先于 Z-up→Y-up 施加；缺省零 =
// 只平移）；`--dump-robot-spec <file>`
// 导出解析后的 RobotSpec JSON（含 skipped 降级清单与坑位警告）。
// 与旧 `--urdf`（4 轴投影）互斥，同给即人话报错。
//
// 采集策略随 robot 走：4 轴预设臂保持解析 IK 脚本（金标路径逐位不动）；
// `--urdf-robot` 导入的构型没有标定好的解析 IK——自动切换「settle+
// 跟踪」smoke 策略（home 稳定 + 关节小行程正弦跟踪 + 夹爪开合），并
// 把 course@v1 的 90% 硬闸自动降为 report（除非显式 `--gate`）——
// smoke 不解决问题，成功率如实报告，跑的是导入链端到端的采集管线。
// 坑位治理（用户角色集群 PUGC-2/3/4）：gap_closed≈0 / home=URDF 零位 /
// base 朝向（P2 起按零位链几何可判：水平伸展偏离 OriEra +X > 45° 报警
// 并给出 `--urdf-mount-rpy 0,0,<yaw>` 修正值）打人话警告（非致命）。
//
// Run:
// `cargo run -p oriera-agent --example embodied_sim_collect --features rigid3d,cam,spec,urdf -- --task pick_place --episodes 12 --cam`
// `… -- --spec crates/oriera-embodied/specs/tabletop-4dof-pick.json --episodes 12`
// `… -- --urdf-robot arm.urdf --mesh-base meshes/ --dump-robot-spec robot.json --episodes 2`
// Args: `--task reach|pick_place|push` · `--spec FILE` · `--set a.b=v`
//       `--episodes N` · `--seed0 S` / `--seed N` · `--cam` / `--no-cam`
//       `--cameras-from-spec` (M3-A: render spec.scene.cameras —
//       multi RGB/depth video tracks — instead of the top view)
//       `--out DIR` · `--runs-root DIR` · `--lerobot-v3` · `--export npz`
//       `--migrate FILE` · `--validate FILE` · `--urdf FILE` · `--protocol ID`
//       `--gate hard|report` · `--verify-determinism full|sample|off`
//       `--fingerprints FILE` · `--force`
//       `--failure-phases`（P2 opt-in 遥测，与 `embodied_sim_baseline` 同款
//       `failure_phase@v1`：eval_report 增 `failure_phases` 块 + 每集
//       `failure_phase`/`phase_signals`；不给则不折信号、报告逐字节不变。
//       判定规则 docs/LAB-GUIDE.md §2.2）
//       `--scene-graph`（`oriera.scene/1` 语义快照：每集 initial/final
//       两帧落 `<out>/scene_graph/`，整数微米 + 逐集摘要；派生物，
//       不进 dataset 摘要、不改轨迹。契约 docs/SEMANTIC-SCENE.md）
//       `--urdf-robot FILE` · `--urdf-gripper FILE` · `--mesh-base DIR`
//       `--mesh-package name=dir` · `--urdf-mount x,y,z` · `--urdf-mount-rpy r,p,y`
//       `--dump-robot-spec FILE` (P1-B1 URDF full-chain family)
// Output: `<out>/lerobot-v21/` [+ `<out>/lerobot-v30/`] [+ `<out>/npz/`] +
//         `<out>/eval_report.json` + `<out>/run_manifest.json`
// 注：头部用普通注释而非 inner doc（//!），因为 det 变体
// embodied_sim_collect_det.rs 以 include! 复用本文件，inner doc
// 在 include 展开处不合法。内容不变，仅注释形式。

use oriera_agent::embodied_env::{CameraFrame, EmbodiedEnv, ObsLayout, TableTopEnv, TaskKind};
use oriera_agent::eval::{
    self, classify_failure, summarize_failure_phases, EpisodeOutcome, EpisodeRow, EvalProtocol,
    EvalResult, FailurePhaseRules, Gate, PhaseSignals,
};
use oriera_agent::lerobot::LeRobotV21;
use oriera_agent::manifest::{write_run_manifest_opts, ManifestExtra};
use oriera_agent::scene_semantic::{fold_hex, Frame, SceneSnapshot};
use oriera_agent::spec::SceneSpec;
use oriera_subsys::rigid3d::robot_identity_hash;
use oriera_subsys::RobotSpec;
use std::io::Write as _;

/// One phase of a scripted baseline: an IK waypoint lifted from the
/// observation, a gripper demand, and a dwell long enough for the PD
/// motors to converge.
struct Phase {
    gripper: f32,
    ticks: u64,
    target: fn(obj: [f32; 3], goal: [f32; 3]) -> [f32; 3],
}

fn above(p: [f32; 3], h: f32) -> [f32; 3] {
    [p[0], p[1] + h, p[2]]
}

/// A point `d` from `p` along the horizontal unit direction `dir`
/// (the behind-the-cube waypoint for the push baseline).
fn toward(p: [f32; 3], dir: [f32; 3], d: f32) -> [f32; 3] {
    let n = (dir[0] * dir[0] + dir[2] * dir[2]).sqrt().max(1e-6);
    [p[0] + dir[0] / n * d, p[1], p[2] + dir[2] / n * d]
}

fn pick_place_phases() -> Vec<Phase> {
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
        Phase {
            gripper: 1.0,
            ticks: 70,
            target: |_o, g| above(g, 0.06),
        },
        Phase {
            gripper: 0.0,
            ticks: 35,
            target: |_o, g| above(g, 0.06),
        },
        Phase {
            gripper: 0.0,
            ticks: 45,
            target: |_o, g| above(g, 0.22),
        },
    ]
}

fn reach_phases() -> Vec<Phase> {
    vec![
        Phase {
            gripper: 0.0,
            ticks: 70,
            target: |o, _g| above(o, 0.12),
        },
        Phase {
            gripper: 0.0,
            ticks: 70,
            target: |o, _g| above(o, 0.030),
        },
        Phase {
            gripper: 0.0,
            ticks: 400,
            target: |o, _g| above(o, 0.030),
        },
    ]
}

fn push_phases() -> Vec<Phase> {
    // Contact push: approach a point 9cm behind the cube (relative to
    // the goal), then drive the tip THROUGH the goal at cube-centre
    // height, nudging the cube along. Gripper stays open — the honest
    // non-prehensile baseline (drag-by-attachment stays legal in the
    // env but doesn't count as pushing).
    vec![
        Phase {
            gripper: 0.0,
            ticks: 70,
            target: |o, g| above(toward(o, [o[0] - g[0], 0.0, o[2] - g[2]], 0.09), 0.12),
        },
        Phase {
            gripper: 0.0,
            ticks: 60,
            target: |o, g| above(toward(o, [o[0] - g[0], 0.0, o[2] - g[2]], 0.09), 0.035),
        },
        Phase {
            gripper: 0.0,
            ticks: 180,
            target: |_o, g| above(g, 0.035),
        },
        Phase {
            gripper: 0.0,
            ticks: 60,
            target: |_o, g| above(g, 0.20),
        },
    ]
}

/// 采集策略（P1-B1）：二选一，`run_episode_once` 只对策略说话。
/// - [`Policy::Scripted`]：解析 IK 脚本基线——只认 4 轴预设臂几何
///   （金标路径，逐位不动）。
/// - [`Policy::Smoke`]：`--urdf-robot` 导入构型的「settle+跟踪」smoke——
///   前段稳在 home（settle），之后所有关节绕 home 做小行程正弦跟踪 +
///   夹爪周期开合。它不解决问题（成功率如实报告、闸自动降 report），
///   跑的是 N 轴导入链端到端的采集管线（env/数据集/指纹/续跑）。
enum Policy {
    Scripted {
        arm: IkArm,
        phases: Vec<Phase>,
    },
    Smoke {
        home: Vec<f32>,
        limits: Vec<(f32, f32)>,
        dof: usize,
        /// 正弦周期（tick）；`--excite-period`，默认 240（4s @60Hz）。
        period: f32,
        /// 正弦幅值（rad）；`--excite-amp`，默认 0.12。
        amp: f32,
    },
}

impl Policy {
    /// 按 env 与入口选策略：`--urdf-robot` 导入的 robot 一律 smoke
    /// （解析 IK 的几何假设——4 轴、锚沿 +X、tcp 沿 +X——对任意 URDF
    /// 不成立，跑出来的数据是假的；宁可诚实地跑管线冒烟）。否则走
    /// 原样脚本基线（相位机按 env.task 选，金标路径逐位不动）。
    fn for_env(
        env: &TableTopEnv,
        urdf_import: bool,
        period: f32,
        amp: f32,
    ) -> Result<Self, String> {
        if urdf_import {
            return Ok(Self::Smoke {
                home: env.robot.home.clone(),
                limits: env.robot.joints.iter().map(|j| j.limits).collect(),
                dof: env.robot.dof(),
                period,
                amp,
            });
        }
        let phases = match env.task {
            TaskKind::Reach => reach_phases(),
            TaskKind::PickPlace => pick_place_phases(),
            TaskKind::Push => push_phases(),
        };
        Ok(Self::Scripted {
            arm: IkArm::from_robot(&env.robot)?,
            phases,
        })
    }

    /// 本步动作（关节目标 + 末位夹爪）。
    fn action(&self, obs: &[f32], idx: &ObsIdx, step: u64) -> Vec<f32> {
        match self {
            Policy::Scripted { arm, phases } => policy(obs, idx, phases, step, arm).to_vec(),
            Policy::Smoke {
                home,
                limits,
                dof,
                period,
                amp,
            } => {
                // settle：前 120 tick 稳在 home；之后绕 home 的小行程
                // 正弦跟踪（相位随关节错开），夹爪每 120 tick 开/合一次。
                // `--excite-period` / `--excite-amp` 只改波形参数（默认值
                // 240 tick / 0.12 rad = 旧行为逐位不变）。
                let mut a: Vec<f32> = home.clone();
                if step >= 120 {
                    let t = (step - 120) as f32;
                    let period = period.max(2.0);
                    for (i, v) in a.iter_mut().enumerate() {
                        *v += amp * (std::f32::consts::TAU * t / period + i as f32 * 0.7).sin();
                    }
                }
                for (v, lim) in a.iter_mut().zip(limits) {
                    *v = v.clamp(lim.0, lim.1);
                }
                a.truncate(*dof);
                a.push(if (step / 120) & 1 == 0 { 0.0 } else { 1.0 });
                a
            }
        }
    }
}

/// The arm geometry the analytic IK needs, read off the RobotSpec
/// (M0a: the spec is the authority — no `ArmDescription` side channel).
/// Every float is the exact value the preset projection stored, so the
/// legacy `ik(&ArmDescription)` numbers are reproduced bit for bit.
struct IkArm {
    base: [f32; 3],
    shoulder_y: f32,
    /// shoulder→elbow, elbow→wrist, wrist→tip.
    links: [f32; 3],
    limits: [(f32, f32); 4],
}

impl IkArm {
    fn from_robot(r: &RobotSpec) -> Result<Self, String> {
        if r.dof() != 4 {
            return Err(format!(
                "脚本 IK 基线只认 4-DoF 桌面臂预设（yaw + 2R + wrist pitch），当前 robot 有 {} 个关节 —— \
                 其他构型的基线策略是 M2（DLS 数值 IK）",
                r.dof()
            ));
        }
        let g = r
            .gripper
            .as_ref()
            .ok_or("脚本 IK 基线需要 gripper（tcp_offset 定义指尖）")?;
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

/// Analytic IK for the OriEra arm: base yaw + planar 2R (shoulder,
/// elbow) + wrist pitch aiming the tip straight down. Returns clamped
/// joint targets — the policy speaks target angles, the L6 PD motors
/// do the tracking.
fn ik(arm: &IkArm, target: [f32; 3]) -> [f32; 4] {
    let (l1, l2) = (arm.links[0], arm.links[1]);
    let shoulder_y = arm.shoulder_y;
    let dx = target[0] - arm.base[0];
    let dz = target[2] - arm.base[2];
    let yaw = f32::atan2(-dz, dx);
    let d = (dx * dx + dz * dz).sqrt().clamp(0.06, l1 + l2 - 0.005);
    // The 2R solves the WRIST position; the tip hangs l3 below it, so
    // aim the wrist l3 above the desired tip point.
    let h = (target[1] + arm.links[2] - shoulder_y).clamp(-0.38, 0.30);
    let cos_e = ((d * d + h * h - l1 * l1 - l2 * l2) / (2.0 * l1 * l2)).clamp(-1.0, 1.0);
    let elbow = -cos_e.acos();
    let shoulder = f32::atan2(h, d) - f32::atan2(l2 * elbow.sin(), l1 + l2 * elbow.cos());
    let wrist = -std::f32::consts::FRAC_PI_2 - shoulder - elbow;
    let clamp = |v: f32, i: usize| v.clamp(arm.limits[i].0, arm.limits[i].1);
    [
        clamp(yaw, 0),
        clamp(shoulder, 1),
        clamp(elbow, 2),
        clamp(wrist, 3),
    ]
}

/// Where the policy reads its waypoints in the observation vector —
/// looked up by name in the [`ObsLayout`], not hardcoded indices.
struct ObsIdx {
    ee: usize,
    obj_rel: usize,
    goal_rel: usize,
}

impl ObsIdx {
    fn from_layout(layout: &ObsLayout) -> Self {
        let find = |n: &str| {
            layout.index_of(n).unwrap_or_else(|| {
                fail(&format!(
                    "obs layout 缺少 {n}（脚本基线需要 ee/obj_rel/goal_rel）——\
                     当前 spec 的任务/机器人不提供这些观测维度，脚本基线跑不了它"
                ))
            })
        };
        Self {
            ee: find("ee.x"),
            obj_rel: find("obj_rel.x"),
            goal_rel: find("goal_rel.x"),
        }
    }
}

/// The scripted baseline policy: pure function of the observation —
/// the same contract a trained policy would consume.
fn policy(obs: &[f32], idx: &ObsIdx, phases: &[Phase], step: u64, arm: &IkArm) -> [f32; 5] {
    let ee = [obs[idx.ee], obs[idx.ee + 1], obs[idx.ee + 2]];
    let o = idx.obj_rel;
    let g = idx.goal_rel;
    let obj = [ee[0] + obs[o], ee[1] + obs[o + 1], ee[2] + obs[o + 2]];
    let goal = [ee[0] + obs[g], ee[1] + obs[g + 1], ee[2] + obs[g + 2]];
    let mut ticks = 0u64;
    for phase in phases {
        ticks += phase.ticks;
        if step < ticks {
            let mut a = ik(arm, (phase.target)(obj, goal)).to_vec();
            a.push(phase.gripper);
            return a.try_into().expect("5 action dims");
        }
    }
    // Past the script: hover above the goal, gripper open.
    let mut a = ik(arm, above(goal, 0.22)).to_vec();
    a.push(0.0);
    a.try_into().expect("5 action dims")
}

/// `--verify-determinism` modes: `full` = the whole collection runs
/// twice and must be bit-identical (the pre-M0b behaviour, default);
/// `sample` = single full pass + a bit-check re-run of the first kept
/// episode; `off` = single pass, trust the seed (batch sweeps use this).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verify {
    Full,
    Sample,
    Off,
}

struct Args {
    /// `--task` / `--phrase` (None ⇒ the spec's task, or pick_place).
    task: Option<TaskKind>,
    /// `--spec FILE` (None ⇒ the preset spec of `task`).
    spec: Option<String>,
    /// `--set a.b=v` overrides (applied after load, enter the hash).
    sets: Vec<String>,
    /// `--episodes N` (None ⇒ the protocol's default: course 12 / paper 100).
    episodes: Option<u32>,
    /// `--seed0 S` / `--seed N` (both set seed0; `--seed` wins).
    seed0: u64,
    cam: bool,
    out: String,
    /// Also write the LeRobot v3.0 tree (`<out>/lerobot-v30/`).
    lerobot_v3: bool,
    /// `--export npz`: also write the bare numpy archives (`<out>/npz/`).
    export_npz: bool,
    /// U1: URDF→SceneSpec 导出路径（设置即只做导入不采集）。
    urdf: Option<String>,
    /// P1-B1 `--urdf-robot FILE`：RobotSpec 全链导入（to_robot_spec），
    /// 替换所选 preset 的 robot；scene/task/DR 沿用 preset。
    urdf_robot: Option<String>,
    /// P1-B1 `--urdf-gripper FILE`：外部两指夹爪 URDF（可选拳手，
    /// to_robot_spec_with_gripper 挂末体法兰）。
    urdf_gripper: Option<String>,
    /// P1-B1 `--mesh-base DIR`：STL mesh 解析根目录（透传
    /// RobotSpecOpts.mesh_base_dir；STL→凸包点集）。
    mesh_base: Option<String>,
    /// P1-B1 `--mesh-package name=dir`（可多次）：`package://name/…`
    /// 的包根表。
    mesh_packages: Vec<String>,
    /// P1-B1 `--urdf-mount x,y,z`：根 link 落地安装位（缺省 = 被替换
    /// preset 的 robot.base，即桌沿）。
    urdf_mount: Option<[f32; 3]>,
    /// P2 `--urdf-mount-rpy r,p,y`：根 link 的 base 安装朝向（URDF 世界系
    /// rpy 弧度，先于 Z-up→Y-up；缺省零 = 只平移，旧行为）。
    urdf_mount_rpy: Option<[f32; 3]>,
    /// P1-B1 `--dump-robot-spec FILE`：导出解析后的 RobotSpec JSON
    /// （含 skipped 降级清单与坑位警告）。需与 --urdf-robot 同用。
    dump_robot_spec: Option<String>,
    /// `--migrate FILE`: v1 → v2 spec 落盘（不采集）。
    migrate: Option<String>,
    /// `--validate FILE`: 只校验 + 打印 spec_hash（不采集）。
    validate: Option<String>,
    /// `--no-validity`（FOUNDATION v2 法则一·场景准入门）：跳过物理有效性
    /// 三道门（互穿/支撑/可达）。默认严格——未过门的 spec 不产出评测结果；
    /// 过门报告（无论通过与否）随 eval_report 落盘，跳过显式留痕。
    no_validity: bool,
    /// `--protocol course@v1|paper@v1` (default course@v1).
    protocol: Option<String>,
    /// `--gate hard|report` (default: the protocol's own gate).
    gate: Option<Gate>,
    /// `--verify-determinism full|sample|off` (default full).
    verify: Verify,
    /// `--runs-root runs/`: write into `runs/<hash8>/<method>/<seed>/`
    /// with skip-if-done resume instead of direct `--out` writes.
    runs_root: Option<String>,
    /// `--fingerprints FILE`: write the scheme-v2 golden fingerprint
    /// file (the `contracts/golden/embodied_fingerprints.v2.json`
    /// generator flag).
    fingerprints: Option<String>,
    /// `--cameras-from-spec`: render the spec's `scene.cameras`
    /// (M3-A pinhole pipeline, multi RGB/depth tracks) instead of the
    /// legacy top view. Needs `--features cam`.
    cameras_from_spec: bool,
    /// `--sanitize`（P-B3 脱敏导出）：manifest 不带 resolved spec 全文，
    /// 只留 spec_hash；oriera_spec.json 不落盘。
    sanitize: bool,
    /// `--force`: re-run even when the runs-layout directory is done.
    force: bool,
    /// `--out` 是否显式给出（`--runs-root` 同给时打忽略警告——SRE 遗留）。
    out_given: bool,
    /// P2 `--failure-phases`：失败相位遥测进报告（opt-in，与
    /// `embodied_sim_baseline` 同款 `failure_phase@v1`）。不给 = 不折信号、
    /// 不出新键——默认路径的数据集/回执/eval_report 逐字节不变。
    failure_phases: bool,
    /// `--trace FILE`：逐 step 落一行 JSONL（obs / action / reward /
    /// terminated / cube / ee / goal / holding），调查跨目标分歧用
    /// （docs/DETERMINISM.md）。默认关；开着只多写文件，不改轨迹。
    trace: Option<String>,
    /// `--scene-graph`：额外写语义场景快照（`<out>/scene_graph/`，
    /// `oriera.scene/1`：每集 initial/final 两帧 + 整包摘要）。派生物，
    /// 不进 dataset 摘要、不影响轨迹与指纹。
    scene_graph: bool,
    /// `--probe`：接动力学一致性残差探针（report-only，TRAINING-PLAN
    /// M0·b）。只写 `<out>/probe_report.json`，不改数据集/回执/success。
    probe: bool,
    /// `--pd-identify`：第五道检查（report-only）——在线最小二乘 PD 参数
    /// 辨识（TRAINING-PLAN §7.4），只写 `<out>/pd_report.json`，不改任何
    /// 控制流/数据集/回执/success。
    pd_identify: bool,
    /// `--excite`：开环激励协议（复用 `Policy::Smoke` 的正弦跟踪，
    /// 动作**不看观测**）。闭环 PD 会把参数扰动大部分吃掉，开环才把它
    /// 显出来——D3 的对照实验用这个开关。
    excite: bool,
    /// `--excite-period N` / `--excite-amp X`：开环正弦激励的周期（tick）
    /// 与幅值（rad）。默认 240 / 0.12 = 旧 `--excite` 行为逐位不变。
    excite_period: f32,
    excite_amp: f32,
    /// `--mass-scale` / `--density-scale` / `--friction-delta` /
    /// `--dt-scale`：确定性物理扰动（D3 扰动注入）。全部缺省 = 恒等。
    mass_scale: f32,
    density_scale: f32,
    friction_delta: f32,
    dt_scale: f32,
    /// `--perturb-ulp x,y,z`：**初始状态的 ±1 ulp 扰动**（flip_rate 的「reset
    /// 处扰动」半边，SSD-1 DT-2）。每分量是「挪几个 ulp」，缺省 `0,0,0` = 恒等
    /// ——默认路径一位不动。只作用于 props[0] 的初始摆放，判据一个字节不改。
    perturb_ulp: [i32; 3],
}

const USAGE: &str = "--task/--phrase/--spec/--set/--episodes/--seed0/--seed/--no-validity/--cam/--no-cam/--cameras-from-spec/--out/--runs-root/--lerobot-v3/--export/--migrate/--validate/--urdf/--urdf-robot/--urdf-gripper/--mesh-base/--mesh-package/--urdf-mount/--urdf-mount-rpy/--dump-robot-spec/--protocol/--gate/--verify-determinism/--fingerprints/--failure-phases/--scene-graph/--probe/--pd-identify/--excite/--excite-period/--excite-amp/--mass-scale/--density-scale/--friction-delta/--dt-scale/--sanitize/--force/--help（--help 看分节说明）";

/// `--export FMT[,FMT]` → whether npz was requested. `parquet` is
/// refused with the converter route (no parquet crate in Rust — the
/// dependency discipline); anything else names the legal values.
fn parse_export(v: &str) -> bool {
    let mut npz = false;
    for fmt in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        match fmt {
            "npz" => npz = true,
            "parquet" => fail(
                "--export parquet：引擎不直接写 parquet（Rust 侧没有零依赖的 parquet 写器，不为此引新 crate）——\
                 请走现有转换器：python scripts/jsonl_to_lerobot_v21.py <out>/lerobot-v21/（pyarrow 落 parquet）",
            ),
            other => fail(&format!("--export {other:?}：可选值只有 npz（numpy 直读的裸数组）")),
        }
    }
    if !npz {
        fail("--export 需要一个格式：npz");
    }
    npz
}

/// `--help` / `-h`: the full flag reference (USAGE above is the
/// one-line arg list for the unknown-arg error).
fn print_help() -> ! {
    println!(
        "OriEra rigid3d × LeRobot v2.1 批量采集（embodied_sim_collect）

用法
  cargo run -p oriera-agent --example embodied_sim_collect --features rigid3d,cam,spec,urdf -- [参数]

实验定义
  --task reach|pick_place|push    任务预设（默认 pick_place）
  --phrase \"...\"                  自然语言短语 → 任务（最小 NLU 桥）
  --spec FILE                     oriera.scene/2 JSON（v1 自动迁移；extends 对 specs/official/ 解析）
  --set a.b=v                     覆盖 spec 字段（进入 spec_hash）
  --urdf FILE                     URDF → SceneSpec 落盘（不采集；旧 4 轴投影，仅兼容保留）

自家 URDF 全链采集（P1-B1——N 轴 + mimic 夹爪 + mesh，替换 preset 的 robot）
  --urdf-robot FILE               RobotSpec 全链导入并采集（与 --urdf 互斥）；
                                  scene/task/DR 沿用所选 preset（默认金标），spec_hash 即新实验
  --urdf-gripper FILE             可选：外部两指夹爪 URDF（mimic/prismatic 对）挂臂末体法兰
  --mesh-base DIR                 STL mesh 解析根目录（<collision><mesh> STL→凸包点集；不给则包络降级）
  --mesh-package name=dir         package://name/… 的包根（可多次）
  --urdf-mount x,y,z              根 link 落地安装位（缺省 = 被替换 preset 的 base，即桌沿）
  --urdf-mount-rpy r,p,y          根 link 安装朝向（URDF 世界系 rpy 弧度，先于 Z-up→Y-up；
                                  吊装 3.14159,0,0 · 主轴朝 −X 的臂 0,0,3.14159；缺省零 = 只平移）
  --dump-robot-spec FILE          导出解析后的 RobotSpec JSON（含 skipped 降级清单 + 坑位警告）
  （坑位警告，非致命：① 夹爪 gap_closed≈0 → 指板闭合位相触，运行时会挤飞方块，
   参考 preset 的 0.046，--set robot.gripper.gap_closed=0.046 覆盖；
   ② home 全零 = URDF 零位（可能竖直/奇异），--set \"robot.home=[q1,q2,...]\" 覆盖；
   ③ base 朝向：零位链水平伸展偏离 OriEra +X > 45° → 警告并给出 --urdf-mount-rpy 0,0,<yaw>，
   详见 docs/URDF-IMPORT.md「base 朝向」节）
  （采集策略：URDF 导入构型自动走 settle+跟踪 smoke——不解决问题、成功率如实报告，
   course@v1 硬闸自动降为 report；显式 --gate 可覆盖）

  --migrate FILE / --validate FILE  spec v1→v2 落盘 / 只校验并打印 hash

协议与预算
  --protocol course@v1|paper@v1   course@v1 = 12 集 + 90% 硬闸（默认）；paper@v1 = ≥100 集只记录
  --episodes N                    集数覆盖（默认随协议）
  --seed0 S / --seed N            首集种子（--seed 优先；默认 1000）
  --gate hard|report              覆盖协议闸（paper@v1 拒绝 hard）

采集与输出
  --out DIR                       输出目录（默认 out/embodied-sim）
  --runs-root DIR                 改写 runs/<spec8>/<method-p<proto8>>/<seed>/ 布局（完成即跳过）；
                                  与 --out 同给时 --out 被忽略（会打警告）
  --cam / --no-cam                相机轨开关（默认 off——正交软光栅约吃一半吞吐）
  --cameras-from-spec             渲染 spec.scene.cameras（多 RGB/depth 轨；需 --features cam）
  --lerobot-v3                    额外写 LeRobot v3.0 树（<out>/lerobot-v30/）
  --export npz                    额外写 numpy 裸数组（<out>/npz/；无 parquet 直写：
                                  python scripts/jsonl_to_lerobot_v21.py <out>/lerobot-v21/）
  --sanitize                      脱敏导出（manifest 不带 spec 全文，只留 spec_hash）
  --scene-graph                   额外写语义场景快照 <out>/scene_graph/episode_XXXXXX.json
                                  （oriera.scene/1：每集 initial/final 两帧 + 整包摘要；
                                   派生物，不参与 dataset 摘要）

开环激励（TRAINING-PLAN §7.4 PD 参数辨识）
  --excite                        开环正弦激励（复用 settle+跟踪 smoke，动作不看观测）
  --excite-period N               正弦周期（tick，默认 240 = 4s @60Hz；24 ≈ 0.4s 贴近 j0 固有周期）
  --excite-amp X                  正弦幅值（rad，默认 0.12；试 0.15–0.30 提高信噪比）
  --pd-identify                   第五道检查（report-only）：在线 OLS 辨识每关节 a/b，写 <out>/pd_report.json
                                  （配 --excite --excite-period 12 --excite-amp 0.15；不碰 success/指纹）

确定性与金标
  --verify-determinism full|sample|off
                                  full = 双跑逐位一致（默认）；sample = 首集复核；off = 单跑信任种子
  --fingerprints FILE             写 scheme-v2 金标指纹文件

评测遥测（P2，opt-in）
  --failure-phases                失败相位归因 failure_phase@v1（与 embodied_sim_baseline 同款）：
                                  失败集按 reach/grasp/lift/place 归因，eval_report 增 failure_phases 块
                                  + 每集 failure_phase/phase_signals；不给则报告逐字节不变（LAB-GUIDE §2.2）

断点续跑（P1-A1）
  每完成一集即落盘 checkpoint：episode JSONL + 相机帧（最终 v2.1 布局）+ progress.json
  抽签日志。同一输出目录中途崩溃/kill 后，重跑同一条命令即续采——已记录的抽签按日志
  重放（保留集读回不重采，退化重抽按日志还原种子带），只补缺的集。结束时照旧写出全部
  meta 与 receipt（converter 不用改，resume 跑与连续跑逐位一致）。
  --force                         清空 checkpoint 与派生导出，全量重采
  （--runs-root 布局的「完成即跳过」：eval_report.json 已在则整跑跳过，语义不变）

其他
  --help / -h                     打印本说明

输出
  <out>/lerobot-v21/  [+ <out>/lerobot-v30/] [+ <out>/npz/] [+ <out>/scene_graph/]
  + <out>/eval_report.json + run_manifest.json"
    );
    std::process::exit(0)
}

fn parse_args() -> Args {
    let mut a = Args {
        task: None,
        spec: None,
        sets: Vec::new(),
        episodes: None,
        seed0: 1000,
        no_validity: false,
        cam: false,
        out: "out/embodied-sim".into(),
        lerobot_v3: false,
        export_npz: false,
        urdf: None,
        urdf_robot: None,
        urdf_gripper: None,
        mesh_base: None,
        mesh_packages: Vec::new(),
        urdf_mount: None,
        urdf_mount_rpy: None,
        dump_robot_spec: None,
        migrate: None,
        validate: None,
        protocol: None,
        gate: None,
        verify: Verify::Full,
        runs_root: None,
        fingerprints: None,
        cameras_from_spec: false,
        sanitize: false,
        force: false,
        out_given: false,
        failure_phases: false,
        trace: None,
        scene_graph: false,
        probe: false,
        pd_identify: false,
        excite: false,
        excite_period: 240.0,
        excite_amp: 0.12,
        mass_scale: 1.0,
        density_scale: 1.0,
        friction_delta: 0.0,
        dt_scale: 1.0,
        perturb_ulp: [0, 0, 0],
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--help" | "-h" => print_help(),
            "--task" => {
                let v = it
                    .next()
                    .unwrap_or_else(|| fail(&format!("{arg} 需要一个值：reach|pick_place|push")));
                a.task =
                    Some(TaskKind::parse(&v).unwrap_or_else(|| {
                        fail(&format!("--task {v:?}：须为 reach|pick_place|push"))
                    }));
            }
            "--spec" => {
                a.spec = Some(
                    it.next()
                        .unwrap_or_else(|| fail(&format!("{arg} 需要一个文件路径"))),
                )
            }
            "--set" => a.sets.push(
                it.next()
                    .unwrap_or_else(|| fail(&format!("{arg} 需要 a.b.c=v"))),
            ),
            "--urdf" => {
                a.urdf = Some(
                    it.next()
                        .unwrap_or_else(|| fail(&format!("{arg} 需要一个文件路径"))),
                )
            }
            // P1-B1：自家 URDF 全链族。
            "--urdf-robot" => {
                a.urdf_robot = Some(
                    it.next()
                        .unwrap_or_else(|| fail(&format!("{arg} 需要一个文件路径"))),
                )
            }
            "--urdf-gripper" => {
                a.urdf_gripper = Some(
                    it.next()
                        .unwrap_or_else(|| fail(&format!("{arg} 需要一个文件路径"))),
                )
            }
            "--mesh-base" => {
                a.mesh_base = Some(
                    it.next()
                        .unwrap_or_else(|| fail(&format!("{arg} 需要一个目录"))),
                )
            }
            "--mesh-package" => {
                let v = it
                    .next()
                    .unwrap_or_else(|| fail(&format!("{arg} 需要 <包名>=<目录> 形式")));
                if !v.contains('=') {
                    fail(&format!(
                        "--mesh-package {v:?}：须为 <包名>=<目录> 形式（package://<包名>/… 的包根）"
                    ));
                }
                a.mesh_packages.push(v);
            }
            "--urdf-mount" => {
                let v = it
                    .next()
                    .unwrap_or_else(|| fail(&format!("{arg} 需要 x,y,z（米）")));
                let m: Vec<f32> = v
                    .split(',')
                    .map(|s| {
                        s.trim().parse().unwrap_or_else(|_| {
                            fail(&format!(
                                "--urdf-mount {v:?}：须为三个逗号分隔的数（例：0.02,0.5,0）"
                            ))
                        })
                    })
                    .collect();
                if m.len() != 3 {
                    fail(&format!(
                        "--urdf-mount {v:?}：须为三个逗号分隔的数（例：0.02,0.5,0）"
                    ));
                }
                a.urdf_mount = Some([m[0], m[1], m[2]]);
            }
            "--urdf-mount-rpy" => {
                let v = it
                    .next()
                    .unwrap_or_else(|| fail(&format!("{arg} 需要 r,p,y（弧度）")));
                let bad = || -> ! {
                    fail(&format!(
                        "--urdf-mount-rpy {v:?}：须为三个逗号分隔的有限弧度（URDF 外旋 XYZ；例：吊装 3.14159,0,0）"
                    ))
                };
                let m: Vec<f32> = v
                    .split(',')
                    .map(|s| s.trim().parse().unwrap_or_else(|_| bad()))
                    .collect();
                if m.len() != 3 || !m.iter().all(|x| x.is_finite()) {
                    bad();
                }
                a.urdf_mount_rpy = Some([m[0], m[1], m[2]]);
            }
            "--dump-robot-spec" => {
                a.dump_robot_spec = Some(
                    it.next()
                        .unwrap_or_else(|| fail(&format!("{arg} 需要一个文件路径"))),
                )
            }
            "--migrate" => {
                a.migrate = Some(
                    it.next()
                        .unwrap_or_else(|| fail(&format!("{arg} 需要一个文件路径"))),
                )
            }
            "--validate" => {
                a.validate = Some(
                    it.next()
                        .unwrap_or_else(|| fail(&format!("{arg} 需要一个文件路径"))),
                )
            }
            "--phrase" => {
                // 语言→具身最小桥：自然语言短语解析出任务（NLU→seed 组合
                // 由调用方继续），例如 --phrase "pick up the cube"。
                let v = it
                    .next()
                    .unwrap_or_else(|| fail(&format!("{arg} 需要一个值")));
                a.task = Some(TaskKind::from_phrase(&v).unwrap_or_else(|| {
                    fail(&format!(
                        "无法从短语解析任务：{v:?}（试试 --task reach|pick_place|push）"
                    ))
                }));
            }
            "--episodes" => {
                let v = it
                    .next()
                    .unwrap_or_else(|| fail(&format!("{arg} 需要一个正整数")));
                a.episodes = Some(v.parse().unwrap_or_else(|_| {
                    fail(&format!("--episodes {v:?} 不是正整数（例：--episodes 12）"))
                }));
            }
            "--seed0" | "--seed" => {
                let v = it
                    .next()
                    .unwrap_or_else(|| fail(&format!("{arg} 需要一个值")));
                a.seed0 = v
                    .parse()
                    .unwrap_or_else(|_| fail(&format!("{arg} {v:?} 不是非负整数")));
            }
            "--protocol" => {
                // 校验在 main（paper@v1 的集数下限要等 --episodes 到齐）
                a.protocol = Some(
                    it.next()
                        .unwrap_or_else(|| fail(&format!("{arg} 需要一个值：course@v1|paper@v1"))),
                );
            }
            "--no-validity" => {
                a.no_validity = true;
            }
            "--gate" => {
                let v = it
                    .next()
                    .unwrap_or_else(|| fail(&format!("{arg} 需要一个值")));
                a.gate = Some(match v.as_str() {
                    "hard" => Gate::Hard90,
                    "report" => Gate::Report,
                    other => fail(&format!(
                        "--gate {other:?}：须为 hard（90% 硬闸）或 report（只记录）"
                    )),
                });
            }
            "--verify-determinism" => {
                let v = it
                    .next()
                    .unwrap_or_else(|| fail(&format!("{arg} 需要一个值")));
                a.verify = match v.as_str() {
                    "full" => Verify::Full,
                    "sample" => Verify::Sample,
                    "off" => Verify::Off,
                    other => fail(&format!(
                        "--verify-determinism {other:?}：须为 full（双跑逐位，默认）| sample（抽一集复核）| off（单跑）"
                    )),
                };
            }
            "--runs-root" => {
                a.runs_root = Some(
                    it.next()
                        .unwrap_or_else(|| fail(&format!("{arg} 需要一个目录"))),
                )
            }
            "--fingerprints" => {
                a.fingerprints = Some(
                    it.next()
                        .unwrap_or_else(|| fail(&format!("{arg} 需要一个文件路径"))),
                )
            }
            "--sanitize" => a.sanitize = true,
            "--scene-graph" => a.scene_graph = true,
            "--force" => a.force = true,
            "--probe" => a.probe = true,
            "--pd-identify" => a.pd_identify = true,
            "--excite" => a.excite = true,
            "--excite-period" => {
                a.excite_period = it
                    .next()
                    .and_then(|v| v.parse::<f32>().ok())
                    .filter(|v| *v >= 2.0 && v.is_finite())
                    .unwrap_or_else(|| fail("--excite-period 需要一个 ≥2 的 tick 周期（如 24）"))
            }
            "--excite-amp" => {
                a.excite_amp = it
                    .next()
                    .and_then(|v| v.parse::<f32>().ok())
                    .filter(|v| *v > 0.0 && *v <= 1.5 && v.is_finite())
                    .unwrap_or_else(|| {
                        fail("--excite-amp 需要一个 >0 且 ≤1.5 的幅值（rad，如 0.15）")
                    })
            }
            "--mass-scale" => {
                a.mass_scale = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| fail("--mass-scale 需要一个数（如 1.05）"))
            }
            "--density-scale" => {
                a.density_scale = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| fail("--density-scale 需要一个数（如 1.10）"))
            }
            "--friction-delta" => {
                a.friction_delta = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| fail("--friction-delta 需要一个数（如 -0.30）"))
            }
            "--dt-scale" => {
                a.dt_scale = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| fail("--dt-scale 需要一个数（如 1.02）"))
            }
            "--perturb-ulp" => {
                let v = it
                    .next()
                    .unwrap_or_else(|| fail("--perturb-ulp 需要 x,y,z（如 1,0,0 或 -1,0,0）"));
                let parts: Vec<i32> = v
                    .split(',')
                    .map(|p| {
                        p.trim()
                            .parse()
                            .unwrap_or_else(|_| fail("--perturb-ulp 的三个分量都要是整数"))
                    })
                    .collect();
                if parts.len() != 3 {
                    fail("--perturb-ulp 需要恰好三个整数（x,y,z）");
                }
                a.perturb_ulp = [parts[0], parts[1], parts[2]];
            }
            "--failure-phases" => a.failure_phases = true,
            "--trace" => {
                a.trace = Some(
                    it.next()
                        .unwrap_or_else(|| fail("--trace 需要一个文件路径（如 out/trace.jsonl）")),
                );
            }
            "--out" => {
                a.out = it
                    .next()
                    .unwrap_or_else(|| fail(&format!("{arg} 需要一个值")));
                a.out_given = true;
            }
            // P0-8：默认翻 off——正交软光栅吃掉 native 52% 吞吐（性能
            // 审查实测 2121→1027），评测入口不需要渲染；要图轨显式 --cam。
            "--cam" => a.cam = true,
            "--no-cam" => a.cam = false,
            "--cameras-from-spec" => a.cameras_from_spec = true,
            "--lerobot-v3" => a.lerobot_v3 = true,
            "--export" => {
                let v = it
                    .next()
                    .unwrap_or_else(|| fail("--export 需要一个格式：npz"));
                a.export_npz |= parse_export(&v);
            }
            other => fail(&format!("未知参数 {other}（可用 {USAGE}）")),
        }
    }
    a
}

/// Resolve the experiment spec: `--spec` (v2, or v1 auto-migrated,
/// `extends` overlays resolved against `specs/official/`) + `--set`
/// overrides, else the preset of `--task` (default pick_place). Both
/// roads yield a validated [`SceneSpec`] — one code path. `sets` 参数
/// 供 `--urdf-robot` 传空：robot.* 的覆盖要等 URDF robot 替换后才有
/// 意义（6 轴的 `robot.home` 配 4 关节 preset 必炸），见 main。
fn resolve_spec_with(args: &Args, sets: &[String]) -> SceneSpec {
    let mut spec = match &args.spec {
        Some(path) => {
            let loaded = SceneSpec::load_file(std::path::Path::new(path))
                .unwrap_or_else(|e| fail(&format!("spec 加载失败：{e}")));
            if loaded.migrated {
                println!("  · {path} 是 v1 草案，已自动迁移为 oriera.scene/2（落盘用 --migrate）");
            }
            let mut s = loaded.spec;
            if let Some(t) = args.task {
                s.task.id = t.id().into();
            }
            s
        }
        None => SceneSpec::preset(args.task.unwrap_or(TaskKind::PickPlace)),
    };
    spec.apply_sets(sets)
        .unwrap_or_else(|e| fail(&format!("--set 失败：{e}")));
    spec.validate()
        .unwrap_or_else(|e| fail(&format!("spec 校验失败：{e}")));
    spec
}

fn resolve_spec(args: &Args) -> SceneSpec {
    resolve_spec_with(args, &args.sets)
}

/// Human-readable fatal error (no backtrace noise for students).
fn fail(msg: &str) -> ! {
    eprintln!("错误：{msg}");
    std::process::exit(1)
}

/// 一集的结局摘要（`RunResult` 层）。成功的两种口径都留在这里：`success`
/// 是历史字段（= `terminated`，`terminate_on_success=true` 时与 `once` 同义），
/// `success_once` / `success_at_end` 是 SSD-1 SS-8 的双口径。确定性复核比的是
/// 整个结构，所以三列也一起被逐位复核。
#[derive(Clone, Debug, PartialEq)]
struct EpisodeMini {
    seed: u64,
    success: bool,
    success_once: bool,
    success_at_end: bool,
    steps: u64,
    reward_sum: f32,
}

struct RunResult {
    ds: LeRobotV21,
    /// Per-episode outcome summary (see [`EpisodeMini`]).
    rows: Vec<EpisodeMini>,
    hashes: Vec<u64>,
    /// Per-episode randomization receipts (draws differ per episode).
    rand_receipts: Vec<String>,
    /// Total env steps taken (the throughput denominator).
    total_steps: u64,
    /// Total draws and degenerate re-draws (from `evaluate`).
    draws: u64,
    redraws: u64,
    /// P2 `--failure-phases` 信号（保留集按抽签序，与 `rows` 一一对齐）。
    /// 只在开关下折叠；不给开关恒为空（默认路径不读任何额外通道）。
    signals: Vec<PhaseSignals>,
    /// 探针读数（保留集按抽签序，与 `rows` 一一对齐）。`--probe` 关闭时
    /// 恒为空——默认路径不读、不算、不写。
    probe: Vec<ProbeEp>,
}

/// 一集的动力学一致性读数（report-only；`scored=0` = 未接线/读回集）。
#[derive(Debug, Clone, Default)]
struct ProbeEp {
    seed: u64,
    scored: u64,
    alerts: u64,
    mean_rms: f32,
    median_rms: f32,
    max_rms: f32,
    argmax_step: u64,
    mode_switch: u64,
    ballistic: u64,
    inconsistent: bool,
}

impl ProbeEp {
    fn snapshot(seed: u64, st: &oriera_agent::embodied_env::ProbeStats) -> Self {
        Self {
            seed,
            scored: st.scored,
            alerts: st.alerts,
            mean_rms: st.mean_rms(),
            median_rms: st.median_rms(),
            max_rms: st.max_rms,
            argmax_step: st.argmax_step,
            mode_switch: st.mode_switch,
            ballistic: st.ballistic,
            inconsistent: st.inconsistent(&oriera_agent::embodied_env::ProbeThresholds::default()),
        }
    }
}

// ===================== episode 级 checkpoint/resume（P1-A1） =====================

/// progress.json 的格式代号（身份字段不兼容时人话拒绝续跑，不静默混采）。
const PROGRESS_FORMAT: &str = "oriera-progress/1";

/// 抽签日志的一条记录：本次抽签抽到的 seed 与结果。保留集带完整
/// [`EpisodeRow`]；退化重抽只记事实——正是这条事实钉住 65536 位移
/// 种子带，按日志重放即可逐位还原后续 seed 序列。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct DrawRecord {
    draw: u64,
    seed: u64,
    degenerate: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    row: Option<EpisodeRow>,
}

/// `progress.json`：一次采集的全部抽签日志 + 实验身份（spec/协议/种子/
/// 集数）。身份字段不匹配的续跑被人话拒绝——不同实验的集不能混。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Progress {
    format: String,
    spec_hash: String,
    protocol_id: String,
    protocol_parameter_hash: String,
    seed0: u64,
    episodes: u32,
    task: String,
    engine_commit: String,
    draws: Vec<DrawRecord>,
}

/// 一次采集 pass 的 checkpoint sink。`None` = 纯内存（`--verify-
/// determinism=full` 的第二跑必须真跑物理复核，不能对着日志自我印证）。
struct CollectIo<'a> {
    /// `<out>/lerobot-v21`——checkpoint 树根（与最终 v2.1 布局同路径）。
    root: &'a std::path::Path,
    /// 抽签日志（resume 时从 progress.json 播种，否则从空开始）。
    draws: Vec<DrawRecord>,
    /// 身份快照：每集写 progress 时用（spec_hash / git SHA 一次算好，
    /// 不逐集重算——git_provenance 会 shell out git）。
    spec_hash: String,
    engine_commit: String,
}

/// 读取并校验 progress.json 对当前实验身份。任何不匹配都是人话致命错：
/// 不同 spec/协议的 checkpoint 混进本跑会产出四不像的数据集。
fn load_progress(
    path: &std::path::Path,
    spec: &SceneSpec,
    protocol: &EvalProtocol,
) -> Result<Progress, String> {
    let text = std::fs::read_to_string(path).map_err(|e| {
        format!(
            "progress.json 读取失败（{}）：{e}——删掉该文件或用 --force 全量重跑",
            path.display()
        )
    })?;
    let p: Progress = serde_json::from_str(&text)
        .map_err(|e| format!("progress.json 解析失败：{e}——文件损坏，删掉或用 --force 全量重跑"))?;
    if p.format != PROGRESS_FORMAT {
        return Err(format!(
            "progress.json 格式是 {:?}，本引擎只认 {PROGRESS_FORMAT:?}——不兼容的旧 checkpoint，用 --force 全量重跑",
            p.format
        ));
    }
    let here_spec = spec.spec_hash_hex();
    if p.spec_hash != here_spec {
        return Err(format!(
            "progress.json 属于 spec_hash {}，本跑是 {here_spec}——spec 变了不能混采，用 --force 全量重跑",
            p.spec_hash
        ));
    }
    if p.protocol_id != protocol.id || p.protocol_parameter_hash != protocol.protocol_hash_hex() {
        return Err(format!(
            "progress.json 属于协议 {}（参数 hash {}），本跑是 {}（{}）——协议变了不能混采，用 --force 全量重跑",
            p.protocol_id,
            p.protocol_parameter_hash,
            protocol.id,
            protocol.protocol_hash_hex()
        ));
    }
    if p.seed0 != protocol.seed0 {
        return Err(format!(
            "progress.json 的 seed0 是 {}，本跑是 {}——种子带不同不能续，用 --force 全量重跑",
            p.seed0, protocol.seed0
        ));
    }
    if p.episodes != protocol.episodes {
        return Err(format!(
            "progress.json 的目标集数是 {}，本跑是 {}——集数不同不能续，用 --force 全量重跑",
            p.episodes, protocol.episodes
        ));
    }
    Ok(p)
}

/// 重写 progress.json（tmp+rename 原子提交——这是每集的 checkpoint
/// commit 点：数据文件先落，日志后提交，kill 掉在中间 = 该集不在日志、
/// 下次重采，绝不出现「日志说有、盘上没有」的半集）。
fn write_progress(io: &CollectIo, protocol: &EvalProtocol, task: &str) -> Result<(), String> {
    let p = Progress {
        format: PROGRESS_FORMAT.into(),
        spec_hash: io.spec_hash.clone(),
        protocol_id: protocol.id.clone(),
        protocol_parameter_hash: protocol.protocol_hash_hex(),
        seed0: protocol.seed0,
        episodes: protocol.episodes,
        task: task.into(),
        engine_commit: io.engine_commit.clone(),
        draws: io.draws.clone(),
    };
    let json =
        serde_json::to_string_pretty(&p).map_err(|e| format!("progress.json 序列化失败：{e}"))?;
    std::fs::create_dir_all(io.root)
        .map_err(|e| format!("checkpoint 目录创建失败（{}）：{e}", io.root.display()))?;
    let tmp = io.root.join("progress.json.tmp");
    std::fs::write(&tmp, format!("{json}\n"))
        .map_err(|e| format!("progress.json 写入失败（{}）：{e}", tmp.display()))?;
    std::fs::rename(&tmp, io.root.join("progress.json"))
        .map_err(|e| format!("progress.json 提交失败：{e}"))?;
    Ok(())
}

/// 把刚完成的一集（`ds.episodes` 的最后一集）落到 checkpoint 树的
/// **最终 v2.1 路径**：逐集 JSONL（与 `LeRobotV21::write_dir` 的行格式
/// 逐字节相同——最短往返浮点）、相机 PNG 帧目录、`meta/episodes.jsonl`
/// 追加行。结束时 write_dir 会按内存里的同一份内容原样重写这些文件，
/// 所以中间态只多不少、最终逐位一致。
fn checkpoint_episode(root: &std::path::Path, ds: &LeRobotV21) -> Result<(), String> {
    let ep_index = ds.episodes.len() - 1;
    let ep = &ds.episodes[ep_index];
    let data_dir = root.join("data/chunk-000");
    std::fs::create_dir_all(&data_dir)
        .map_err(|e| format!("checkpoint 数据目录创建失败（{}）：{e}", data_dir.display()))?;
    let global_start: u64 = ds.episodes[..ep_index]
        .iter()
        .map(|e| e.rows.len() as u64)
        .sum();
    let mut body = String::new();
    for (global, (ri, r)) in (global_start..).zip(ep.rows.iter().enumerate()) {
        // LeRobotV21::row_jsonl 的逐字节复刻（该方法是 crate 私有——
        // 行格式是 converter 契约的一部分，test 钉住两者一致）。
        body.push_str(&format!(
            concat!(
                "{{\"observation.state\":{:?},\"action\":{:?},",
                "\"timestamp\":{:.6},\"frame_index\":{},\"episode_index\":{},",
                "\"index\":{},\"task_index\":{}}}\n"
            ),
            r.state,
            r.action,
            ri as f32 / ds.fps,
            ri,
            ep_index,
            global,
            ep.task_index
        ));
    }
    std::fs::write(data_dir.join(format!("episode_{ep_index:06}.jsonl")), body).map_err(|e| {
        format!(
            "checkpoint episode_{ep_index:06}.jsonl 写入失败（{}）：{e}
常见原因：磁盘满 / 权限不足——清空间后重跑同一条命令即可续采",
            data_dir.display()
        )
    })?;
    // 相机帧按最终路径落盘（PNG 字节原样）。
    for cam in &ds.cameras {
        let track = ep.tracks.iter().find(|t| t.cam == cam.name);
        let (rgb, depth): (&[Vec<u8>], &[Vec<u8>]) = match track {
            Some(t) => (&t.rgb, &t.depth),
            None => (&[], &[]),
        };
        let write_frames = |prefix: &str, frames: &[Vec<u8>]| -> Result<(), String> {
            if frames.is_empty() {
                return Ok(());
            }
            let dir = root.join(format!("videos/chunk-000/{prefix}/episode_{ep_index:06}"));
            std::fs::create_dir_all(&dir)
                .map_err(|e| format!("checkpoint 相机目录创建失败（{}）：{e}", dir.display()))?;
            for (k, png) in frames.iter().enumerate() {
                std::fs::write(dir.join(format!("frame_{k:06}.png")), png).map_err(|e| {
                    format!(
                        "checkpoint {prefix}/episode_{ep_index:06}/frame_{k:06}.png 写入失败：{e}"
                    )
                })?;
            }
            Ok(())
        };
        write_frames(&format!("observation.images.{}", cam.name), rgb)?;
        write_frames(&format!("depth.{}", cam.name), depth)?;
    }
    // meta/episodes.jsonl 追加（converter 面向的集表；write_dir 最后
    // 会按全量重写规范版）。任务短语含引号/反斜杠则转义。
    let task = &ds.tasks[ep.task_index as usize];
    let esc = task.replace('\\', "\\\\").replace('"', "\\\"");
    let line = format!(
        "{{\"episode_index\":{ep_index},\"tasks\":[\"{esc}\"],\"length\":{}}}\n",
        ep.rows.len()
    );
    let meta_dir = root.join("meta");
    std::fs::create_dir_all(&meta_dir).map_err(|e| {
        format!(
            "checkpoint meta 目录创建失败（{}）：{e}",
            meta_dir.display()
        )
    })?;
    let episodes_path = meta_dir.join("episodes.jsonl");
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&episodes_path)
        .map_err(|e| format!("checkpoint {} 打开失败：{e}", episodes_path.display()))?;
    f.write_all(line.as_bytes())
        .map_err(|e| format!("checkpoint {} 追加失败：{e}", episodes_path.display()))?;
    Ok(())
}

/// 续跑路径：把一集 checkpoint 从盘上读回 `ds`（行来自逐集 JSONL，
/// 相机帧来自 PNG 目录——字节原样，浮点经最短往返无损）。所有编号
/// 交叉校验必须成立；不一致 = 目录损坏或不是本跑的树，人话拒绝。
fn load_episode_into_ds(
    root: &std::path::Path,
    ds: &mut LeRobotV21,
    ep_index: usize,
    row: &EpisodeRow,
    task: &str,
) -> Result<(), String> {
    let path = root.join(format!("data/chunk-000/episode_{ep_index:06}.jsonl"));
    let text = std::fs::read_to_string(&path).map_err(|e| {
        format!(
            "断点续跑：读 checkpoint {} 失败：{e}
（若该目录已转换成 parquet——JSONL 移进了 raw_jsonl/——续跑数据源已不在，用 --force 全量重跑）",
            path.display()
        )
    })?;
    ds.start_episode(task);
    let task_index = ds.tasks.iter().position(|t| t == task).unwrap_or_default() as u32;
    let base = ds.total_frames() as u64;
    let mut n_rows = 0usize;
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let v: serde_json::Value = serde_json::from_str(line)
            .map_err(|e| format!("checkpoint {} 第 {i} 行不是合法 JSON：{e}", path.display()))?;
        let nums = |key: &str| -> Result<Vec<f32>, String> {
            let arr = v
                .get(key)
                .and_then(|x| x.as_array())
                .ok_or_else(|| format!("checkpoint {} 第 {i} 行缺 {key}", path.display()))?;
            arr.iter()
                .map(|x| {
                    x.as_f64().map(|f| f as f32).ok_or_else(|| {
                        format!("checkpoint {} 第 {i} 行 {key} 含非数字", path.display())
                    })
                })
                .collect()
        };
        let state = nums("observation.state")?;
        let action = nums("action")?;
        for (key, expect, what) in [
            ("frame_index", i as u64, "帧号"),
            ("episode_index", ep_index as u64, "集号"),
            ("index", base + i as u64, "全局行号"),
            ("task_index", task_index as u64, "任务号"),
        ] {
            let got = v
                .get(key)
                .and_then(|x| x.as_u64())
                .ok_or_else(|| format!("checkpoint {} 第 {i} 行缺 {key}", path.display()))?;
            if got != expect {
                return Err(format!(
                    "checkpoint {} 第 {i} 行 {what}（{key}）{got} ≠ 期望 {expect}——目录与本跑不一致，用 --force 全量重跑",
                    path.display()
                ));
            }
        }
        ds.push_step(&state, &action)
            .map_err(|e| format!("checkpoint {} 第 {i} 行读回失败：{e}", path.display()))?;
        n_rows += 1;
    }
    if n_rows != row.steps as usize {
        return Err(format!(
            "checkpoint {} 行数 {n_rows} ≠ progress 记录的 steps {}——目录与本跑不一致，用 --force 全量重跑",
            path.display(),
            row.steps
        ));
    }
    // 相机帧：PNG 字节原样往返。（先快照相机名——push_frame 要可变借
    // ds，不能在 &ds.cameras 的循环里做。深度轨目录只在有帧时存在，
    // 按名探测即可，无需声明。）
    let cams: Vec<String> = ds.cameras.iter().map(|c| c.name.clone()).collect();
    for name in &cams {
        let rgb = read_frame_dir(&root.join(format!(
            "videos/chunk-000/observation.images.{name}/episode_{ep_index:06}"
        )))?;
        if !rgb.is_empty() && rgb.len() != n_rows {
            return Err(format!(
                "checkpoint 相机 {name}（episode {ep_index}）帧数 {} ≠ 行数 {n_rows}——目录不完整，用 --force 全量重跑",
                rgb.len()
            ));
        }
        let depth = read_frame_dir(&root.join(format!(
            "videos/chunk-000/depth.{name}/episode_{ep_index:06}"
        )))?;
        if !depth.is_empty() && depth.len() != n_rows {
            return Err(format!(
                "checkpoint 深度轨 {name}（episode {ep_index}）帧数 {} ≠ 行数 {n_rows}——目录不完整，用 --force 全量重跑",
                depth.len()
            ));
        }
        if rgb.is_empty() && depth.is_empty() {
            continue;
        }
        for k in 0..n_rows {
            ds.push_frame(CameraFrame {
                cam: name.clone(),
                rgb_png: rgb.get(k).cloned(),
                depth_png: depth.get(k).cloned(),
            })
            .map_err(|e| format!("checkpoint 相机帧读回失败（episode {ep_index}）：{e}"))?;
        }
    }
    ds.finish_episode();
    Ok(())
}

/// 读 `frame_000000.png …` 帧目录（按名排序、编号必须连续）。目录不
/// 存在 = 该轨这一集没有帧（纯状态跑）——空 Vec 而非错误。
fn read_frame_dir(dir: &std::path::Path) -> Result<Vec<Vec<u8>>, String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(format!(
                "checkpoint 相机目录 {} 读取失败：{e}",
                dir.display()
            ))
        }
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("frame_") && n.ends_with(".png"))
        .collect();
    names.sort();
    for (i, name) in names.iter().enumerate() {
        if *name != format!("frame_{i:06}.png") {
            return Err(format!(
                "checkpoint {} 帧序不连续（{name} ≠ frame_{i:06}.png）——目录不完整，用 --force 全量重跑",
                dir.display()
            ));
        }
    }
    names
        .iter()
        .map(|n| {
            std::fs::read(dir.join(n))
                .map_err(|e| format!("checkpoint 帧 {} 读取失败：{e}", dir.join(n).display()))
        })
        .collect()
}

fn make_env(
    spec: &SceneSpec,
    #[cfg_attr(not(feature = "cam"), allow(unused_variables))] cam: bool,
) -> TableTopEnv {
    #[cfg_attr(not(feature = "cam"), allow(unused_mut))]
    let mut env: TableTopEnv = spec.to_env();
    #[cfg(feature = "cam")]
    if cam {
        env.set_camera(Some(oriera_subsys::camera::CameraView::default()));
    }
    env
}

/// Mount the camera tracks: `--cameras-from-spec` puts the spec's
/// `scene.cameras` through the pinhole pipeline (multi RGB/depth
/// tracks, M3-A); the default `--cam` keeps the legacy top view
/// (byte-frozen). Returns the env ready to collect.
fn make_env_with_cameras(spec: &SceneSpec, args: &Args) -> Result<TableTopEnv, String> {
    #[cfg_attr(not(feature = "cam"), allow(unused_mut))]
    let mut env = spec.to_env();
    env.reset_ulp = args.perturb_ulp;
    #[cfg(feature = "cam")]
    if args.cam && args.cameras_from_spec {
        if spec.scene.cameras.is_empty() {
            return Err(
                "--cameras-from-spec：spec.scene.cameras 为空——该 spec 没有声明相机（用带 cameras 字段的 spec，或去掉该 flag 走默认俯视）".into(),
            );
        }
        env.set_cameras(spec.scene.cameras.clone());
    } else if args.cam {
        env.set_camera(Some(oriera_subsys::camera::CameraView::default()));
    }
    #[cfg(not(feature = "cam"))]
    let _ = args;
    Ok(env)
}

/// The dataset's camera-track declarations mirror the env's mounts.
fn declare_camera_tracks(
    ds: &mut LeRobotV21,
    env: &TableTopEnv,
    spec: &SceneSpec,
    args: &Args,
) -> Result<(), String> {
    #[cfg(feature = "cam")]
    if args.cam && args.cameras_from_spec {
        for c in &spec.scene.cameras {
            let p = c.pinhole();
            // spec channels 一一对应：rgb=false 即深度-only 相机（只声明/
            // 只落盘 depth.{name} 轨，P2-W1-D）。
            ds.add_camera_channels(
                oriera_agent::lerobot::CameraTrack {
                    name: c.name.clone(),
                    w: p.width,
                    h: p.height,
                    fps: (1.0 / env.dt).round(),
                    depth: p.channels.depth,
                },
                p.channels.rgb,
            )?;
        }
    } else if args.cam {
        ds.set_camera(oriera_agent::lerobot::CameraTrack {
            name: "top".into(),
            w: 168,
            h: 168,
            fps: (1.0 / env.dt).round(), // 与控制率同频（60Hz 双轨错位修复）
            depth: false,
        });
    }
    #[cfg(not(feature = "cam"))]
    {
        let _ = (ds, env, spec, args);
    }
    Ok(())
}

/// `--scene-graph` 的落盘目标：`<out>/scene_graph/` + 本跑 spec_hash。
///
/// 每集一份 `episode_XXXXXX.json`（`oriera.scene-pack/1`），内含 initial
/// （reset 后）与 final（episode 结束）两帧，以及两帧摘要的整包摘要。
/// 派生物：不进 LeRobot 树、不进 dataset 摘要、不影响轨迹。
struct SceneGraphSink<'a> {
    dir: &'a std::path::Path,
    spec_hash: &'a str,
}

impl SceneGraphSink<'_> {
    fn write(
        &self,
        ep: usize,
        initial: &SceneSnapshot,
        final_frame: &SceneSnapshot,
    ) -> Result<(), String> {
        std::fs::create_dir_all(self.dir)
            .map_err(|e| format!("scene_graph 目录创建失败（{}）：{e}", self.dir.display()))?;
        let frames = [
            serde_json::to_value(initial).map_err(|e| format!("scene_graph 帧序列化失败：{e}"))?,
            serde_json::to_value(final_frame)
                .map_err(|e| format!("scene_graph 帧序列化失败：{e}"))?,
        ];
        let body = serde_json::json!({
            "schema": "oriera.scene-pack/1",
            "episode": ep,
            "spec_hash": self.spec_hash,
            "frames": frames,
        });
        let bytes =
            serde_json::to_vec(&body).map_err(|e| format!("scene_graph 包序列化失败：{e}"))?;
        let digest = fold_hex(&bytes);
        let mut pack = body;
        pack["digest"] = serde_json::Value::String(digest);
        let path = self.dir.join(format!("episode_{ep:06}.json"));
        std::fs::write(
            &path,
            serde_json::to_vec_pretty(&pack)
                .map_err(|e| format!("scene_graph 包序列化失败：{e}"))?,
        )
        .map_err(|e| format!("scene_graph 写入失败（{}）：{e}", path.display()))
    }
}

/// `--scene-graph` 的字节落盘上下文：目标 sink + 本集在数据集里的序号。
/// 参数打包成一个（`run_episode_once` 的参数已经不少，别再多两个）。
#[derive(Clone, Copy)]
struct GraphCtx<'a, 'b> {
    sink: &'a SceneGraphSink<'b>,
    ep_index: usize,
}

/// `--trace FILE` 的落盘器：逐 step 一行 JSONL。
///
/// 为什么用 `{:?}` 写 f32：Rust 的 Debug 对 f32 输出**最短往返**表示，
/// 解析回 f32 逐位还原——跨目标对拍必须做到这一点，否则"差 1e-9"
/// 可能只是十进制截断的假象（实测踩过：naive 用 %.6 会造出 3.8e-9 的假差）。
///
/// 只读 env 的公开 getter（cube_pos / ee_pos / goal / holding），
/// 不碰物理，不改变轨迹；`d_obj_goal` / `d_ee_obj` 按 env 里同一公式
/// （三点平方和开方）现算，纯报告用。
struct TraceSink {
    out: std::io::BufWriter<std::fs::File>,
    ep: u32,
}

/// 一行轨迹里除「env 侧快照」之外的内容（快照由 `TraceSink::row` 现取）。
struct StepRec<'a> {
    seed: u64,
    step: i64,
    obs: &'a [f32],
    action: Option<&'a [f32]>,
    reward: f32,
    terminated: bool,
}

impl TraceSink {
    fn new(path: &str) -> Result<Self, String> {
        let f = std::fs::File::create(path).map_err(|e| format!("--trace 打不开 {path}：{e}"))?;
        Ok(Self {
            out: std::io::BufWriter::new(f),
            ep: 0,
        })
    }

    fn next_episode(&mut self) {
        self.ep += 1;
    }

    /// `step = -1` 的 reset 行；其余行都是「动作 k 执行之后」的状态。
    fn row(&mut self, env: &TableTopEnv, rec: StepRec<'_>) -> Result<(), String> {
        let cube = env.cube_pos();
        let ee = env.ee_pos();
        let goal = env.goal();
        let dist = |a: [f32; 3], b: [f32; 3]| {
            ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
        };
        let act = match rec.action {
            Some(a) => format!("{a:?}"),
            None => "null".to_string(),
        };
        writeln!(
            self.out,
            concat!(
                "{{\"ep\":{},\"seed\":{},\"step\":{},\"obs\":{:?},\"action\":{},",
                "\"reward\":{:?},\"terminated\":{},\"cube\":{:?},\"ee\":{:?},\"goal\":{:?},",
                "\"holding\":{},\"d_obj_goal\":{:?},\"d_ee_obj\":{:?},",
                // `@v2` 判据的两个输入（命令侧夹爪、静止计数）+ 目标：离线重算
                // 判据必须拿得到 env 真正比较的那两个量，而 obs 里只有**测得**
                // 的 gripper.pos。只加键、不改已有键，不影响数据集与指纹。
                "\"grip\":{:?},\"still\":{},\"goal_tol\":{:?}}}"
            ),
            self.ep,
            rec.seed,
            rec.step,
            rec.obs,
            act,
            rec.reward,
            rec.terminated,
            cube,
            ee,
            goal,
            env.holding(),
            dist(cube, goal),
            dist(ee, cube),
            env.gripper_target(),
            env.obj_still_steps(),
            env.task_params.goal_xz_tol,
        )
        .map_err(|e| format!("--trace 写失败：{e}"))
    }
}

/// One episode, exactly as the pre-M0b loop drove it: env.reset(seed),
/// the policy (P1-B1: scripted analytic-IK phases or the settle+track
/// smoke), dataset rows+frames, the degenerate check (spawn already
/// inside the goal zone → discard, redraw — a physical test on the
/// reset frame, not a step budget). When `ds` is `None` the episode
/// runs "dry" (the `sample` determinism re-check).
///
/// `sig`（P2 `--failure-phases`）= `Some` 时从 env 只读通道（TCP / 物体 /
/// 目标 / holding，全是 `&self` getter）逐 tick 折叠失败相位信号，与
/// `embodied_sim_baseline` 同口径（reset 后定 obj0，每次 `step` 后 observe）；
/// `None`（默认路径）一条额外调用都不做——轨迹、数据集、指纹逐位不动。
// 8 个参数：四个位置参数（env/seed/strat/idx）+ 四个互斥的可选旁路
// （数据集 / 失败相位 / 场景快照 / 逐 step 轨迹）。打包成结构体只会把这四个
// `None` 从调用点搬到构造处，读起来更长——旁路彼此独立，params 自然。
#[allow(clippy::too_many_arguments)]
fn run_episode_once(
    env: &mut TableTopEnv,
    seed: u64,
    strat: &Policy,
    idx: &ObsIdx,
    mut ds: Option<&mut LeRobotV21>,
    mut sig: Option<&mut PhaseSignals>,
    graph: Option<GraphCtx<'_, '_>>,
    mut trace: Option<&mut TraceSink>,
) -> Result<EpisodeOutcome, String> {
    let mut obs = env.reset(seed);
    // 退化滤器（课程集口径）：判据是**出生点已经在目标区内**这个物理事实，
    // 不看这一集跑了多少步、也不看它属于哪个判据版本。旧规则 `step < 5`
    // 与判据版本耦合：`@v2` 最早也要等静止窗满（spawn-in-goal 的种子到
    // step 19 才成立），同一个种子在 `@v1` 下被剔除、在 `@v2` 下被当成功
    // 收下，课程集会静默从「1000 + 66538..66548」变成「1000..1011」。
    // 放在写 trace / 开数据集之前：退化集不进任何产物。
    if env.spawn_in_goal_zone() {
        return Ok(EpisodeOutcome::Degenerate);
    }
    if let Some(t) = trace.as_deref_mut() {
        t.row(
            env,
            StepRec {
                seed,
                step: -1,
                obs: &obs,
                action: None,
                reward: 0.0,
                terminated: false,
            },
        )?;
    }
    // `--scene-graph`：reset 之后的第一帧（此时 RNG 已落位、物体在出生点）。
    let graph_initial =
        graph.map(|g| SceneSnapshot::from_env(env, g.sink.spec_hash, 0, Frame::Initial));
    if let Some(ds) = ds.as_deref_mut() {
        ds.start_episode(env.task.phrase());
    }
    if let Some(s) = sig.as_deref_mut() {
        *s = PhaseSignals::start(env.cube_pos());
    }
    let mut step = 0u64;
    let mut terminated = false;
    let mut reward_sum = 0.0f32;
    // 双口径（SSD-1 SS-8）：`once` = 任一 tick 判据成立，`at_end` = 末帧仍成立。
    // v1 判据在成功即终止，因此两者按定义相等；`@v2` + `terminate_on_success=false`
    // 才会分开——那时真正的对照来自离线重算（scripts/recompute_success.py）。
    let mut success_once = false;
    let mut success_at_end = false;
    let max_steps = env.spec().max_steps;
    while step < max_steps && !terminated {
        let action = strat.action(&obs, idx, step);
        // env.step FIRST — it captures frame t for state_t — then
        // row t = (state_t, action_t), then drain. Frame count ==
        // row count by construction (off-by-one, round-2 review).
        let out = env.step(&action);
        if let Some(s) = sig.as_deref_mut() {
            s.observe(env.ee_pos(), env.cube_pos(), env.goal(), env.holding());
        }
        if let Some(ds) = ds.as_deref_mut() {
            ds.push_step(&obs, &action)?;
            #[cfg(feature = "cam")]
            for (_ft, frame) in env.take_frames() {
                ds.push_frame(frame)?;
            }
        }
        obs = out.obs;
        reward_sum += out.reward;
        terminated = out.terminated;
        success_once |= out.success;
        success_at_end = out.success;
        if let Some(t) = trace.as_deref_mut() {
            // 行 = 「动作 step 执行之后」的状态，与 wasm 侧工具同形（step 从 0 起）。
            t.row(
                env,
                StepRec {
                    seed,
                    step: step as i64,
                    obs: &obs,
                    action: Some(&action),
                    reward: out.reward,
                    terminated,
                },
            )?;
        }
        step += 1;
    }
    // 退化集已经在 reset 之后按物理判据剔除（见函数开头），这里不再按步数判：
    // 一个「出生在区外、又在前 5 步内结束」的集在物理上不该出现，若出现，
    // 它是应当被报出来的失败（带 steps 与 reward），而不是被静默丢弃。
    let fp = env.fingerprint();
    let rand = env.randomization_receipt().to_string();
    if std::env::var("ORIERA_SIM_DEBUG").is_ok() {
        let c = env.cube_pos();
        let g = env.goal();
        eprintln!(
            "seed {seed}: ok={terminated} hold={} cube=({:.3},{:.3},{:.3}) goal=({:.3},{:.3})",
            env.holding(),
            c[0],
            c[1],
            c[2],
            g[0],
            g[2]
        );
    }
    if let Some(ds) = ds {
        ds.finish_episode();
    }
    // `--scene-graph`：episode 结束态再取一帧；两帧一起落盘。
    if let (Some(g), Some(init)) = (graph, graph_initial) {
        let fin = SceneSnapshot::from_env(env, g.sink.spec_hash, step, Frame::Final);
        g.sink.write(g.ep_index, &init, &fin)?;
    }
    Ok(EpisodeOutcome::Done(EpisodeRow {
        seed,
        success: terminated,
        success_once,
        success_at_end,
        steps: step,
        reward_sum,
        fingerprint_v1: fp,
        rand,
    }))
}

/// The whole protocol, through the ONE `evaluate()` entry (P-1):
/// seed band, degenerate redraw policy and episode budget all live in
/// `oriera_agent::eval`; this closure only knows how to run an episode.
/// `io` = `Some` 时逐集落盘 checkpoint 并续跑抽签日志（P1-A1）；`None`
/// = 纯内存（确定性复核的第二跑——必须真跑物理，不能对日志自我印证）。
fn collect(
    args: &Args,
    spec: &SceneSpec,
    protocol: &EvalProtocol,
    mut io: Option<&mut CollectIo>,
) -> Result<RunResult, String> {
    let mut env = make_env_with_cameras(spec, args)?;
    // 确定性扰动（D3）：恒等时与不设逐位相同；非恒等时写进 randomization
    // receipt（`perturb=…`），因此"被扰动的跑"自带痕迹。
    env.perturbation = oriera_agent::embodied_env::PhysicsPerturbation {
        mass_scale: args.mass_scale,
        density_scale: args.density_scale,
        friction_delta: args.friction_delta,
        dt_scale: args.dt_scale,
    };
    // 第四道检查（report-only）：`--probe` 才接线。资产解析失败 ⇒ 明确
    // 报错而不是静默降级成"没有探针"（诊断跑的读数不能假装存在）。
    if args.probe {
        env.residual_probe = Some(
            oriera_agent::embodied_env::ResidualProbe::bundled()
                .cloned()
                .ok_or_else(|| {
                    "内嵌残差探针无法解析（assets/residual_probe_v1.bin）——重跑 scripts/train_residual_probe.py".to_string()
                })?,
        );
    }
    let mut probe_rows: Vec<ProbeEp> = Vec::new();
    // 第五道检查（report-only）：`--pd-identify` 才接线。只累计、不拦任何路径。
    let mut pd_rows: Vec<serde_json::Value> = Vec::new();
    let mut pd_pool: Option<oriera_agent::embodied_env::PdStats> = None;
    if args.pd_identify {
        env.pd_identify = Some(oriera_agent::embodied_env::PdStats::new(env.robot.dof()));
    }
    // P1-B1：策略随 robot 走——`--urdf-robot` 导入构型 = settle+跟踪
    // smoke；预设 4 轴臂 = 解析 IK 脚本（金标路径逐位不动）。
    let strat = Policy::for_env(
        &env,
        args.urdf_robot.is_some() || args.excite,
        args.excite_period,
        args.excite_amp,
    )?;
    let idx = ObsIdx::from_layout(env.obs_layout());
    // Dataset metadata derives from the env's layouts (P-8): dim names
    // are joint names, modality groups are layout slices, robot_type is
    // the RobotSpec name.
    let mut ds = LeRobotV21::from_layout(
        (1.0 / env.dt).round(),
        &env.robot.name,
        env.obs_layout(),
        env.action_layout(),
    );
    declare_camera_tracks(&mut ds, &env, spec, args)?;
    // 身份快照只算一次（git_provenance 会 shell out git，spec_hash 要
    // 全量序列化 spec——都不该逐集重算）。
    if let Some(io) = io.as_deref_mut() {
        io.spec_hash = spec.spec_hash_hex();
        io.engine_commit = oriera_agent::manifest::git_provenance().0;
    }
    let task_phrase = env.task.phrase().to_string();
    // `--scene-graph`：快照落在 <out>/scene_graph/（CollectIo.root 是
    // <out>/lerobot-v21，父目录即 out）。只在真正落盘的跑里写——确定性
    // 复核的第二跑（io=None）不产生任何文件。
    let graph_spec_hash = spec.spec_hash_hex();
    let graph_dir = if args.scene_graph {
        io.as_ref()
            .map(|i| i.root.parent().unwrap_or(i.root).join("scene_graph"))
    } else {
        None
    };
    let graph_sink = graph_dir.as_deref().map(|dir| SceneGraphSink {
        dir,
        spec_hash: &graph_spec_hash,
    });
    let mut total_steps = 0u64;
    // `--trace FILE`：只在真正采集的路径上落（复核的第二跑 io=None，不写文件）。
    let mut trace = match (&args.trace, io.is_some()) {
        (Some(path), true) => Some(TraceSink::new(path)?),
        _ => None,
    };
    // `<trace>.meta.json`：让离线重算（scripts/recompute_success.py）不必猜
    // ——判据类别/版本、容差、rest_* 全在 spec 里，这里把「这一跑到底用的哪套
    // 参数」固定下来。与 trace 同生命周期（只在采集跑写）。
    if let (Some(path), Some(_)) = (&args.trace, trace.as_ref()) {
        let meta_task = oriera_agent::embodied_env::make_task(&spec.task.id, spec.task.params)
            .unwrap_or_else(|e| fail(&format!("trace meta：{e}")));
        let meta = serde_json::json!({
            "schema": "oriera.trace-meta/1",
            "engine": concat!("oriera-engine/", env!("CARGO_PKG_VERSION")),
            "spec_hash": spec.spec_hash_hex(),
            "task_id": env.task_id(),
            // 从 spec 现算，不读 env：`task_impl` 要到第一次 `reset()` 才切到
            // 目标族（构造期是 TaskKind 默认那一族），reset 前读会把 v2 跑标成 v1。
            "task_class": meta_task.class().as_str(),
            "success_criteria": meta_task.success_criteria(),
            "dt": env.dt,
            "max_steps": env.spec().max_steps,
            "terminate_on_success": env.task_params.terminate_on_success,
            "task_params": env.task_params,
            "reset_ulp": args.perturb_ulp,
            "obs_dim": env.reset(0).len(),
        });
        std::fs::write(
            format!("{path}.meta.json"),
            serde_json::to_string_pretty(&meta)
                .map_err(|e| format!("trace meta 序列化失败：{e}"))?,
        )
        .map_err(|e| format!("trace meta 写失败：{e}"))?;
    }
    // P2 `--failure-phases`：保留集的失败相位信号（抽签序，与 rows 对齐）。
    // 不给开关时两者恒为空/None——默认路径不建信号槽、不开干跑 env。
    let fold = args.failure_phases;
    let mut signals: Vec<PhaseSignals> = Vec::new();
    let mut dry_env: Option<TableTopEnv> = None;
    let result = eval::evaluate(protocol, |seed, draw| {
        // 续跑重放：抽签日志里已有的 draw 按记录处理——保留集从盘上
        // 读回（不重采），退化集重放 65536 位移种子带。seed 对不上 =
        // 日志与协议不符，人话拒绝。
        if let Some(io) = io.as_deref_mut() {
            if let Some(rec) = io.draws.iter().find(|r| r.draw == draw) {
                if rec.seed != seed {
                    return Err(format!(
                        "progress.json draw {draw} 记录的 seed 是 {}，本协议算出 {seed}——日志与本跑不符，用 --force 全量重跑",
                        rec.seed
                    ));
                }
                if rec.degenerate {
                    println!("  ↷ 抽签 {draw}（seed {seed}）：progress 记录为退化集，按日志重放");
                    return Ok(EpisodeOutcome::Degenerate);
                }
                let row = rec.row.as_ref().ok_or_else(|| {
                    format!("progress.json draw {draw} 标记为保留集但缺 row 数据")
                })?;
                let ep_index = ds.episodes.len();
                load_episode_into_ds(io.root, &mut ds, ep_index, row, &task_phrase)?;
                println!(
                    "  ↷ 抽签 {draw}（seed {seed}）：checkpoint 已有（{} 步），读回不重采",
                    row.steps
                );
                if args.probe {
                    // 读回的集没有本跑的读数：记一条 scored=0 占位，保持
                    // 与 rows 对齐（下游按 seed 匹配，不按序号猜）。
                    probe_rows.push(ProbeEp {
                        seed,
                        ..ProbeEp::default()
                    });
                }
                if fold {
                    // 读回的集没有本跑折出的信号：在无相机干跑 env 上按同 seed
                    // 重演补折（reset(seed) 全量重置 ⇒ 与原采同一轨迹，同
                    // sample 复核口径）。重演与 checkpoint 记录对不上 = 信号不
                    // 属于该集，人话拒绝而不是静默错配。
                    let dry = dry_env.get_or_insert_with(|| make_env(spec, false));
                    let mut s = PhaseSignals::start([0.0; 3]);
                    match run_episode_once(dry, seed, &strat, &idx, None, Some(&mut s), None, None)? {
                        EpisodeOutcome::Done(re)
                            if (re.steps, re.success, re.fingerprint_v1)
                                == (row.steps, row.success, row.fingerprint_v1) =>
                        {
                            signals.push(s)
                        }
                        _ => {
                            return Err(format!(
                                "--failure-phases：续跑重演 seed {seed} 与 checkpoint 记录不一致——失败相位信号无法对齐该集，用 --force 全量重跑"
                            ))
                        }
                    }
                }
                return Ok(EpisodeOutcome::Done(row.clone()));
            }
        }
        let mut sig = fold.then(|| PhaseSignals::start([0.0; 3]));
        let ep_index = ds.episodes.len();
        let graph_ctx = graph_sink.as_ref().map(|sink| GraphCtx { sink, ep_index });
        if let Some(t) = trace.as_mut() {
            t.next_episode();
        }
        let out = run_episode_once(
            &mut env,
            seed,
            &strat,
            &idx,
            Some(&mut ds),
            sig.as_mut(),
            graph_ctx,
            trace.as_mut(),
        )?;
        if let EpisodeOutcome::Done(row) = &out {
            total_steps += row.steps;
            if args.probe {
                probe_rows.push(ProbeEp::snapshot(seed, &env.probe_stats));
            }
            if args.pd_identify {
                if let Some(st) = env.pd_identify.as_ref() {
                    if let Some(pool) = pd_pool.as_mut() {
                        pool.merge(st);
                    } else {
                        pd_pool = Some(st.clone());
                    }
                    pd_rows.push(serde_json::json!({
                        "seed": seed,
                        "report": st.report(),
                    }));
                }
            }
            if let Some(s) = sig.take() {
                signals.push(s);
            }
            if std::env::var("ORIERA_SIM_DEBUG").is_ok() {
                println!("  · 抽签 {draw}（seed {seed}）保留");
            }
        } else {
            println!("  · 抽签 {draw}（seed {seed}）生成即入区，已剔除重抽");
        }
        // 逐集 checkpoint：数据文件先落，progress.json 最后原子提交。
        if let Some(io) = io.as_deref_mut() {
            if matches!(out, EpisodeOutcome::Done(_)) {
                checkpoint_episode(io.root, &ds)?;
            }
            io.draws.push(DrawRecord {
                draw,
                seed,
                degenerate: matches!(out, EpisodeOutcome::Degenerate),
                row: match &out {
                    EpisodeOutcome::Done(row) => Some(row.clone()),
                    EpisodeOutcome::Degenerate => None,
                },
            });
            write_progress(io, protocol, &task_phrase)?;
        }
        Ok(out)
    })?;
    // pd_report.json（TRAINING-PLAN §7.4 第五道检查）：PD 参数辨识读数。
    // 派生诊断产物——与 eval_report 并列，不回写数据集/回执/success。
    if args.pd_identify {
        let summary = pd_pool.as_ref().map(|p| p.report());
        let body = serde_json::json!({
            "schema": "oriera.pd_identify_report/1",
            "task": spec.task.id.clone(),
            "protocol": protocol.id,
            "engine": concat!("oriera-engine/", env!("CARGO_PKG_VERSION")),
            "spec_hash": spec.spec_hash_hex(),
            "method": "每关节 OLS：qdd = a·(cmd−q) + b·qd + c；qdd=(qd_{t+1}−qd_t)/dt；a=kp/I, b=−kd/I（c 吸收重力常值）",
            "report_only": true,
            "excitation": {
                "excite": args.excite,
                "period_ticks": args.excite_period,
                "amp_rad": args.excite_amp,
            },
            "perturbation": {
                "mass_scale": args.mass_scale,
                "density_scale": args.density_scale,
                "friction_delta": args.friction_delta,
                "dt_scale": args.dt_scale,
                "identity": args.mass_scale == 1.0
                    && args.density_scale == 1.0
                    && args.friction_delta == 0.0
                    && args.dt_scale == 1.0,
            },
            "summary": summary,
            "episodes": pd_rows,
        });
        let out_dir = std::path::Path::new(&args.out);
        let _ = std::fs::create_dir_all(out_dir);
        let path = out_dir.join("pd_report.json");
        std::fs::write(
            &path,
            format!("{}\n", serde_json::to_string_pretty(&body).unwrap()),
        )
        .unwrap_or_else(|e| {
            fail(&format!(
                "pd_report.json 写入失败（{}）：{e}",
                path.display()
            ))
        });
        println!(
            "  ✓ PD 辨识（report-only）：{} 集池化 → {}",
            pd_rows.len(),
            path.display()
        );
        if let Some(j0) = body["summary"]["joints"].get(0) {
            println!(
                "    j0 a={:.2} b={:.2} R²={:.4}（samples {}）",
                j0["a"].as_f64().unwrap_or(0.0),
                j0["b"].as_f64().unwrap_or(0.0),
                j0["r2"].as_f64().unwrap_or(0.0),
                j0["samples"].as_u64().unwrap_or(0)
            );
        }
    }
    Ok(RunResult {
        rows: result
            .rows
            .iter()
            .map(|r| EpisodeMini {
                seed: r.seed,
                success: r.success,
                success_once: r.success_once,
                success_at_end: r.success_at_end,
                steps: r.steps,
                reward_sum: r.reward_sum,
            })
            .collect(),
        hashes: result.rows.iter().map(|r| r.fingerprint_v1).collect(),
        rand_receipts: result.rows.iter().map(|r| r.rand.clone()).collect(),
        ds,
        total_steps,
        draws: result.draws,
        redraws: result.redraws,
        signals,
        probe: probe_rows,
    })
}

/// U1: URDF → SceneSpec 落盘（不采集）——一次导入 = 一份实验。
fn import_urdf(args: &Args) {
    let urdf_path = args.urdf.clone().unwrap_or_default();
    let xml = std::fs::read_to_string(&urdf_path)
        .unwrap_or_else(|e| fail(&format!("读 URDF {urdf_path} 失败：{e}")));
    let rep = oriera_agent::urdf::UrdfReport::parse(&xml)
        .unwrap_or_else(|e| fail(&format!("URDF 解析失败（{urdf_path}）：{e}")));
    let (desc, skipped) = rep
        .first_revolute_chain(4)
        .unwrap_or_else(|e| fail(&format!("URDF 链提取失败（{urdf_path}）：{e}")));
    let mut spec = SceneSpec::preset(TaskKind::PickPlace);
    spec.robot = RobotSpec::from(&desc);
    spec.meta.name = "urdf-import".into();
    spec.meta.notes = Some(format!("URDF 导入：{}（skipped: {skipped:?}）", urdf_path));
    spec.validate()
        .unwrap_or_else(|e| fail(&format!("导入的 spec 校验失败：{e}")));
    let out_dir = std::path::Path::new(&args.out);
    std::fs::create_dir_all(out_dir)
        .unwrap_or_else(|e| fail(&format!("输出目录创建失败（{}）：{e}", out_dir.display())));
    let path = out_dir.join("scene_spec.json");
    let json = serde_json::to_string_pretty(&spec)
        .map_err(|e| format!("spec 序列化失败：{e}"))
        .unwrap_or_else(|e| fail(&e));
    std::fs::write(&path, json)
        .unwrap_or_else(|e| fail(&format!("写入 {} 失败：{e}", path.display())));
    println!(
        "  ✓ URDF → {}（skipped: {skipped:?}，spec_hash {}）",
        path.display(),
        spec.spec_hash_hex()
    );
}

/// P1-B1：`--urdf-robot` 全链导入并**替换** spec 的 robot（scene/task/DR
/// 沿用所选 preset）——组合成 v2 spec 后走同一 evaluate 管线。坑位治理
/// （用户角色集群 PUGC-2/3/4 实测三坑）：gap_closed≈0 / home=URDF 零位
/// 人话警告（非致命）、base 朝向固定提示（导入只平移不旋转）。
/// `--dump-robot-spec` 在此导出解析后的 RobotSpec JSON（含 skipped 与
/// 警告——`examples/pugc_import.rs` 原型的 skipped 打印格式并入这里，
/// 该原型已删）。
fn apply_urdf_robot(spec: &mut SceneSpec, args: &Args) {
    let path = args.urdf_robot.clone().unwrap_or_default();
    let xml = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        fail(&format!(
            "读 URDF {path} 失败：{e}
常见原因：路径拼错 / 文件不在运行目录——cargo 从工作区根运行，用相对工作区根的路径或绝对路径重试"
        ))
    });
    let rep = oriera_agent::urdf::UrdfReport::parse(&xml)
        .unwrap_or_else(|e| fail(&format!("URDF 解析失败（{path}）：{e}")));
    let mut opts = oriera_agent::urdf::RobotSpecOpts {
        // 落地安装位：默认 = 被替换 preset 的 base（桌沿）——URDF 臂落在
        // 原臂的位置，场景几何（桌/方块/目标）原样适用。
        mount: args.urdf_mount.unwrap_or(spec.robot.base),
        // P2 base 安装朝向（缺省零 = 只平移，旧行为逐位不动）。
        mount_rpy: args.urdf_mount_rpy.unwrap_or([0.0; 3]),
        // 增益/armature 缺省随所选 preset（preset 调过就跟着调）；URDF
        // 1.0 没有这个语义——这是包装层旋钮，`--set robot.joints.0.kp=…`
        // 可逐关节覆盖。
        default_kp: spec.robot.joints.first().map(|j| j.kp).unwrap_or(60.0),
        default_kd: spec.robot.joints.first().map(|j| j.kd).unwrap_or(4.0),
        default_armature: spec
            .robot
            .joints
            .first()
            .map(|j| j.armature)
            .unwrap_or(0.02),
        // 引擎 tick 频率：手指 <limit velocity>（m/s）→ gap_rate 的换算基准。
        tick_hz: (1.0 / spec.dt).round().max(1.0),
        mesh_base_dir: args.mesh_base.as_ref().map(std::path::PathBuf::from),
        ..oriera_agent::urdf::RobotSpecOpts::default()
    };
    for kv in &args.mesh_packages {
        let (name, dir) = kv.split_once('=').expect("parse_args 已校验 name=dir 形式");
        opts.mesh_packages.insert(
            name.trim().to_string(),
            std::path::PathBuf::from(dir.trim()),
        );
    }
    let robot = match &args.urdf_gripper {
        Some(gp) => {
            let gxml = std::fs::read_to_string(gp).unwrap_or_else(|e| {
                fail(&format!(
                    "读夹爪 URDF {gp} 失败：{e}
常见原因：路径拼错 / 文件不在运行目录"
                ))
            });
            let grep = oriera_agent::urdf::UrdfReport::parse(&gxml)
                .unwrap_or_else(|e| fail(&format!("夹爪 URDF 解析失败（{gp}）：{e}")));
            rep.to_robot_spec_with_gripper(&grep, &mut opts)
        }
        None => rep.to_robot_spec(&mut opts),
    }
    .unwrap_or_else(|e| {
        fail(&format!(
            "URDF → RobotSpec 全链导入失败（{path}）：{e}
（floating/planar 关节、环、断链都不在范围——人话就在上面那行；单链臂 + 两指夹爪才进得了采集）"
        ))
    });
    robot
        .validate()
        .unwrap_or_else(|e| fail(&format!("导入的 RobotSpec 校验失败：{e}")));
    println!(
        "  · base 朝向：安装朝向 rpy = {:?}（--urdf-mount-rpy，URDF 世界系弧度；缺省零 = 只平移）——\
         零位链水平伸展须朝 OriEra +X（桌面/方块侧），偏离 > 45° 会在下方警告并给出修正 yaw\
         （详见 docs/URDF-IMPORT.md「base 朝向」节）",
        opts.mount_rpy
    );
    // skipped 降级/缺省报告（pugc_import 原型的打印格式并入此处）。
    println!(
        "  · 导入降级/缺省报告（{} 条）——全文见 --dump-robot-spec 落盘",
        opts.skipped.len()
    );
    for s in &opts.skipped {
        println!("    · {s}");
    }
    spec.robot = robot;
    // 出处进 notes（meta 不进 spec_hash——身份仍由 robot/scene/task 决定）。
    let provenance = if opts.mount_rpy == [0.0; 3] {
        format!("--urdf-robot 全链导入：{path}")
    } else {
        format!(
            "--urdf-robot 全链导入：{path}（base 安装朝向 rpy {:?}）",
            opts.mount_rpy
        )
    };
    spec.meta.notes = Some(match spec.meta.notes.take() {
        Some(n) => format!("{n}；{provenance}"),
        None => provenance,
    });
    // `--set` 在 robot 替换之后施加——`robot.home=[…]` /
    // `robot.gripper.gap_closed=…` 这些坑位覆盖只对 URDF robot 有意义；
    // 下面的坑位警告与 dump 因此都反映**最终状态**（覆盖后 home 不再
    // 全零 → 不再触警）。
    spec.apply_sets(&args.sets)
        .unwrap_or_else(|e| fail(&format!("--set 失败：{e}")));
    spec.validate().unwrap_or_else(|e| {
        fail(&format!(
            "组合后的 spec 校验失败（preset + URDF robot + --set）：{e}"
        ))
    });
    // 坑位警告（非致命——打印后照跑；对最终状态判定）。
    let warnings = oriera_agent::urdf::pitfall_warnings(&spec.robot);
    for w in &warnings {
        println!("  ⚠ {w}");
    }
    if let Some(dump) = &args.dump_robot_spec {
        let v = serde_json::json!({
            "robot": serde_json::to_value(&spec.robot)
                .map_err(|e| format!("RobotSpec 序列化失败：{e}"))
                .unwrap_or_else(|e| fail(&e)),
            "skipped": opts.skipped,
            "warnings": warnings,
        });
        let json = serde_json::to_string_pretty(&v)
            .map_err(|e| format!("dump 序列化失败：{e}"))
            .unwrap_or_else(|e| fail(&e));
        if let Some(parent) = std::path::Path::new(dump).parent() {
            std::fs::create_dir_all(parent).unwrap_or_else(|e| {
                fail(&format!(
                    "--dump-robot-spec 目录创建失败（{parent:?}）：{e}"
                ))
            });
        }
        std::fs::write(dump, format!("{json}\n")).unwrap_or_else(|e| {
            fail(&format!(
                "--dump-robot-spec 写入失败（{dump}）：{e}
常见原因：目录不存在 / 权限不足——先建目录再重跑"
            ))
        });
        println!(
            "  ✓ RobotSpec → {dump}（{} / {} DoF，skipped {} 条，警告 {} 条）",
            spec.robot.name,
            spec.robot.dof(),
            opts.skipped.len(),
            warnings.len()
        );
    }
    if args.spec.is_some() {
        println!(
            "  · 提示：--spec 的 robot 字段已被 --urdf-robot 的导入结果替换（设计语义：robot = URDF 全链，scene/task/DR 仍沿用该 spec）"
        );
    }
}

/// `--migrate FILE`: load (v1 or v2), write the v2 JSON next to `--out`.
fn migrate_spec(args: &Args) {
    let path = args.migrate.clone().unwrap_or_default();
    let loaded = SceneSpec::load_file(std::path::Path::new(&path))
        .unwrap_or_else(|e| fail(&format!("spec 加载失败：{e}")));
    let out_dir = std::path::Path::new(&args.out);
    std::fs::create_dir_all(out_dir)
        .unwrap_or_else(|e| fail(&format!("输出目录创建失败（{}）：{e}", out_dir.display())));
    let dst = out_dir.join("spec_v2.json");
    let json = serde_json::to_string_pretty(&loaded.spec)
        .map_err(|e| format!("spec 序列化失败：{e}"))
        .unwrap_or_else(|e| fail(&e));
    std::fs::write(&dst, json)
        .unwrap_or_else(|e| fail(&format!("写入 {} 失败：{e}", dst.display())));
    println!(
        "  ✓ {} → {}（{}，spec_hash {}）",
        path,
        dst.display(),
        if loaded.migrated {
            "v1 → oriera.scene/2"
        } else {
            "已是 oriera.scene/2，原样规范化"
        },
        loaded.spec.spec_hash_hex()
    );
}

/// `--validate FILE`: parse + validate + print the hash; non-zero exit on error.
fn validate_spec(args: &Args) {
    let path = args.validate.clone().unwrap_or_default();
    let loaded = SceneSpec::load_file(std::path::Path::new(&path))
        .unwrap_or_else(|e| fail(&format!("spec 校验失败：{e}")));
    println!(
        "  ✓ {} 合法（schema {}，task {}，robot {}/{} DoF，{} 个 prop；spec_hash {}）{}",
        path,
        loaded.spec.schema,
        loaded.spec.task.id,
        loaded.spec.robot.name,
        loaded.spec.robot.dof(),
        loaded.spec.scene.props.len(),
        loaded.spec.spec_hash_hex(),
        if loaded.migrated {
            "［v1 草案，已按迁移规则解释］"
        } else {
            ""
        }
    );
}

fn main() {
    let args = parse_args();
    // P1-B1 互斥治理（PUGC 实测 confusion 面）：两个「定义 robot」的
    // 入口同给 = 人话报错，不静默择一。（必须在 --urdf 派发之前——
    // 否则旧入口先 return，互斥检查永远走不到。）
    if args.urdf_robot.is_some() && args.urdf.is_some() {
        fail(
            "--urdf-robot 与 --urdf 都定义了 robot，二者互斥：
  --urdf-robot FILE   RobotSpec 全链导入（N 轴串联链 + mimic 夹爪 + mesh）——自家臂用这个；
                      采集照常进行，scene/task/DR 沿用 preset
  --urdf FILE         旧 4 轴投影入口（first_revolute_chain(4)，只落盘不采集）——仅为兼容保留",
        );
    }
    if args.urdf.is_some() {
        import_urdf(&args);
        return;
    }
    if args.migrate.is_some() {
        migrate_spec(&args);
        return;
    }
    if args.validate.is_some() {
        validate_spec(&args);
        return;
    }
    if args.dump_robot_spec.is_some() && args.urdf_robot.is_none() {
        fail(
            "--dump-robot-spec 需要与 --urdf-robot 同用（它导出的是 URDF 全链导入后的 RobotSpec；
单独要 preset robot 的 JSON 可从 --out 落盘的 meta/oriera_spec.json 里取 robot 字段）",
        );
    }
    // P1-B1：`--urdf-robot` 时 robot.* 的 `--set` 必须等 robot 替换后
    // 再施加（6 轴的 `robot.home=[...]` 配 4 关节 preset 必炸）——施加
    // 在 apply_urdf_robot 内部完成（警告/dump 反映最终状态）；默认路径
    // 照旧在 resolve_spec 里施加，逐位不动。
    let spec = if args.urdf_robot.is_some() {
        let mut s = resolve_spec_with(&args, &[]);
        apply_urdf_robot(&mut s, &args);
        s
    } else {
        resolve_spec(&args)
    };
    let spec_hash = spec.spec_hash_hex();
    // 场景准入门（FOUNDATION v2 法则一·第四支柱）：默认严格——未过三道门
    // （互穿/支撑/可达）的 spec 不产出任何评测结果。过门报告（无论通过
    // 与否）随 eval_report 落盘，跳过显式留痕。
    let validity_report = spec.physical_validity_report(&Default::default());
    if !args.no_validity && !validity_report.is_ok() {
        for issue in &validity_report.issues {
            println!(
                "  ✗ 有效性门 [{:?}] {}: {}",
                issue.kind.as_str(),
                issue.who,
                issue.detail
            );
        }
        fail(&format!(
            "场景准入门未通过（{} 条）：修正 spec（互穿/支撑/可达），或确需跳过时显式 --no-validity（会留痕）。",
            validity_report.issues.len()
        ));
    }
    if args.no_validity {
        println!("  ⚠ 显式跳过场景有效性门（--no-validity）——评测结果将带未过门留痕。");
    }
    // P1-B1：URDF 导入构型没有标定的解析 IK——smoke 策略 + 硬闸自动降
    // report（smoke 不解决问题；成功率如实报告，不该被 90% 闸拦住管线
    // 冒烟）。显式 --gate 仍尊重用户选择。
    let smoke = args.urdf_robot.is_some();
    let gate_override = args.gate.or({
        if smoke {
            println!(
                "  · 闸：URDF 导入构型走 settle+跟踪 smoke（解析 IK 脚本基线只认 4 轴预设臂）——\
                 course@v1 的 90% 硬闸自动降为 report（成功率如实报告，不拦管线冒烟；显式 --gate 可覆盖）"
            );
            Some(Gate::Report)
        } else {
            None
        }
    });

    // The named protocol (P-1): course@v1 is the default (= the legacy
    // classroom contract), paper@v1 records and never gates. `--seed`
    // overrides seed0; `--gate` overrides the protocol's own gate.
    let protocol = EvalProtocol::parse(
        args.protocol.as_deref().unwrap_or(eval::PROTOCOL_COURSE_V1),
        args.episodes,
        args.seed0,
    )
    .unwrap_or_else(|e| fail(&e))
    .with_gate(gate_override)
    .unwrap_or_else(|e| fail(&e));

    // Runs layout (P-5): --runs-root runs/ → runs/<hash8>/<method>/<seed>/
    // with skip-if-done resume; without it, --out direct writes (the
    // legacy behaviour, byte-identical). 同给两个 flag 不再静默（SRE
    // 遗留）：--out 被忽略，当面说清。
    if args.runs_root.is_some() && args.out_given {
        println!(
            "  ⚠ --runs-root 与 --out 同时给出：--out {:?} 被忽略，输出落 runs/ 布局（二者只能选一）",
            args.out
        );
    }
    let out: std::path::PathBuf = match &args.runs_root {
        Some(root) => {
            let proto8 = protocol.protocol_hash8();
            let method = format!("{}-p{proto8}", if smoke { "smoke" } else { "scripted" });
            let dir = std::path::Path::new(root)
                .join(spec.spec_hash8())
                .join(&method)
                .join(protocol.seed0.to_string());
            let done = dir.join("eval_report.json");
            if done.exists() && !args.force {
                println!(
                    "  ↷ 断点续跑：{} 已有 eval_report.json，跳过（--force 重跑）",
                    dir.display()
                );
                return;
            }
            dir
        }
        None => std::path::Path::new(&args.out).to_path_buf(),
    };
    std::fs::create_dir_all(&out).unwrap_or_else(|e| {
        fail(&format!(
            "输出目录创建失败（{}）：{e}
常见原因：权限不足 / 路径已存在同名文件 / 盘满——换 --out 或先清掉同名文件",
            out.display()
        ))
    });

    // Provenance first (P-3): even a crashed run leaves its manifest.
    write_run_manifest_opts(
        out.join("run_manifest.json"),
        &spec,
        &ManifestExtra {
            protocol_id: protocol.id.clone(),
            protocol_hash: protocol.protocol_hash_hex(),
            // P1-B1：URDF smoke 跑的方法标签如实写 smoke（数据面语义：
            // 非任务成功基线，管线冒烟）。
            method: if smoke { "smoke" } else { "scripted" }.into(),
            seed: Some(protocol.seed0),
        },
        args.sanitize,
    )
    .unwrap_or_else(|e| fail(&format!("run_manifest.json 写入失败：{e}")));

    // Registry id → phrase via task_entry: TaskKind::parse only covers
    // the frozen trio, new families (bin_pick/stack/drawer) would panic.
    let task_phrase = oriera_agent::embodied_env::task_entry(&spec.task.id)
        .map(|e| e.phrase)
        .unwrap_or("pick up the cube and place it at the target");
    if args.cameras_from_spec && args.cam && !cfg!(feature = "cam") {
        fail("--cameras-from-spec 需要 --features cam（无该特性引擎不渲染图像轨）");
    }
    let feat = if cfg!(feature = "cam") && args.cam {
        if args.cameras_from_spec {
            "rigid3d+cam+spec-cameras"
        } else {
            "rigid3d+cam"
        }
    } else {
        "rigid3d"
    };
    println!("╔════════════════════════════════════════════════════════════╗");
    println!("║  OriEra rigid3d × LeRobot v2.1 · 具身批量采集与评测          ║");
    println!("╚════════════════════════════════════════════════════════════╝");
    println!(
        "  任务 {} · 协议 {}（{} 集，闸 {:?}）× ≤{} 步 · dt={:.4} · 种子 {}.. · 后端 {}",
        task_phrase,
        protocol.id,
        protocol.episodes,
        protocol.gate,
        spec.max_steps,
        spec.dt,
        protocol.seed0,
        feat
    );
    println!(
        "  spec {} · robot {} ({} DoF) · prop[0] {} {:?} · spec_hash {} · protocol_hash {}",
        args.spec.as_deref().unwrap_or("<preset>"),
        spec.robot.name,
        spec.robot.dof(),
        spec.scene.props[0].name,
        spec.scene.props[0].shape,
        spec_hash,
        protocol.protocol_hash_hex()
    );

    // Episode 级断点续跑（P1-A1）：第一跑永远逐集落盘 checkpoint（kill
    // 随时可续）；有 progress.json 则按日志续采（身份校验不过 = 人话
    // 致命）。--force 清掉 checkpoint 树与派生导出全量重采；全新跑顺带
    // 清掉无日志的陈旧 checkpoint 文件（半集残留会被 converter 的
    // episode_*.jsonl glob 误吃——逐集落盘后必须清理，write_dir 不删旧）。
    let v21_root = out.join("lerobot-v21");
    let mut resumed_draws = Vec::new();
    if args.force {
        for dir in ["lerobot-v21", "lerobot-v30", "npz"] {
            let p = out.join(dir);
            if p.exists() {
                std::fs::remove_dir_all(&p)
                    .unwrap_or_else(|e| fail(&format!("--force 清理 {} 失败：{e}", p.display())));
            }
        }
    } else {
        let progress_path = v21_root.join("progress.json");
        if progress_path.exists() {
            let prog = load_progress(&progress_path, &spec, &protocol).unwrap_or_else(|e| fail(&e));
            let kept = prog.draws.iter().filter(|d| !d.degenerate).count();
            let engine_now = oriera_agent::manifest::git_provenance().0;
            if !prog.engine_commit.is_empty()
                && prog.engine_commit != engine_now
                && engine_now != "unknown"
            {
                println!(
                    "  ⚠ progress.json 的 engine_commit 是 {}，本树是 {engine_now}——引擎变了续跑请自查确定性（--verify-determinism=full 会兜底复核）",
                    prog.engine_commit
                );
            }
            println!(
                "  ↷ 断点续跑：{} 已有 progress.json（{} 抽签 / {}/{} 集已完成）——跳过已完成集，只补剩余 {} 集（--force 全量重跑）",
                progress_path.display(),
                prog.draws.len(),
                kept,
                protocol.episodes,
                (protocol.episodes as usize).saturating_sub(kept)
            );
            resumed_draws = prog.draws;
        } else if v21_root.exists() {
            // 无日志的残留树（上次跑被 kill 在首集之前等）：清掉，避免
            // 陈旧 episode 文件混进本次数据集。
            std::fs::remove_dir_all(&v21_root).unwrap_or_else(|e| {
                fail(&format!(
                    "清理陈旧 checkpoint {} 失败：{e}",
                    v21_root.display()
                ))
            });
        }
    }
    let mut collect_io = Some(CollectIo {
        root: &v21_root,
        draws: resumed_draws,
        spec_hash: String::new(),
        engine_commit: String::new(),
    });

    // The determinism receipt (P-5): full = collect twice, demand bit
    // equality; sample = re-run the first kept episode; off = trust the seed.
    let t0 = std::time::Instant::now();
    let r1 = collect(&args, &spec, &protocol, collect_io.as_mut())
        .unwrap_or_else(|e| fail(&format!("采集失败：{e}")));
    match args.verify {
        Verify::Full => {
            // 第二跑纯内存（io=None）：对盘上 checkpoint 重放出来的 r1
            // 逐位复核——resume 的「读回 = 重采」由此钉死。
            let r2 = collect(&args, &spec, &protocol, None)
                .unwrap_or_else(|e| fail(&format!("采集失败：{e}")));
            assert_eq!(
                r1.hashes, r2.hashes,
                "#66+#67: episode fingerprints must match"
            );
            assert_eq!(r1.rows, r2.rows, "episode outcomes must be bit-identical");
            for (i, (e1, e2)) in r1.ds.episodes.iter().zip(r2.ds.episodes.iter()).enumerate() {
                assert_eq!(e1.rows, e2.rows, "dataset rows must be bit-equal (ep {i})");
                assert_eq!(
                    e1.tracks, e2.tracks,
                    "camera frames must be bit-equal (ep {i})"
                );
            }
            if args.failure_phases {
                // 开关下信号随双跑一并逐位复核（第二跑纯内存全量重采）。
                assert_eq!(
                    r1.signals, r2.signals,
                    "failure-phase signals must be bit-identical"
                );
            }
            println!("  ✓ 确定性复核（full）：双跑逐位一致");
        }
        Verify::Sample => {
            let seed0 = r1.rows.first().expect("at least one episode").seed;
            let mut env = make_env(&spec, false);
            let strat = Policy::for_env(&env, smoke, 240.0, 0.12).unwrap_or_else(|e| fail(&e));
            let idx = ObsIdx::from_layout(env.obs_layout());
            let re = match run_episode_once(&mut env, seed0, &strat, &idx, None, None, None, None)
                .unwrap_or_else(|e| fail(&format!("sample 复核失败：{e}")))
            {
                EpisodeOutcome::Done(row) => row,
                EpisodeOutcome::Degenerate => panic!("sample 复核：首集不应是退化集"),
            };
            let orig = r1.rows.first().unwrap();
            assert_eq!(
                (
                    re.seed,
                    re.steps,
                    re.success,
                    re.reward_sum,
                    re.fingerprint_v1
                ),
                (
                    orig.seed,
                    orig.steps,
                    orig.success,
                    orig.reward_sum,
                    r1.hashes[0]
                ),
                "sample 复核：首集逐位不一致"
            );
            println!("  ✓ 确定性复核（sample）：首集 seed {seed0} 重跑逐位一致");
        }
        Verify::Off => {
            println!("  · 确定性复核关闭（--verify-determinism=off，批量扫参用）");
        }
    }
    let secs = t0.elapsed().as_secs_f64();

    let successes = r1.rows.iter().filter(|r| r.success).count();
    let episodes = protocol.episodes as usize;
    println!(
        "  ✓ 采集 {} 集 · {} transitions · 成功 {} 集（{}%） · 吞吐 {:.0} steps/s（单跑 {:.1}s）",
        episodes,
        r1.ds.total_frames(),
        successes,
        successes * 100 / episodes.max(1),
        r1.total_steps as f64 / secs.max(1e-9),
        secs
    );

    // The unified eval result (one entry point, one number).
    let result = EvalResult {
        protocol: protocol.clone(),
        rows: r1
            .rows
            .iter()
            .zip(r1.hashes.iter().zip(r1.rand_receipts.iter()))
            .map(|(row, (fp, rand))| EpisodeRow {
                seed: row.seed,
                success: row.success,
                success_once: row.success_once,
                success_at_end: row.success_at_end,
                steps: row.steps,
                reward_sum: row.reward_sum,
                fingerprint_v1: *fp,
                rand: rand.clone(),
            })
            .collect(),
        draws: r1.draws,
        redraws: r1.redraws,
    };

    // P2 失败相位遥测（opt-in，与 embodied_sim_baseline 同款 failure_phase@v1）：
    // 每集按规则归因（成功集 null），控制台一行 + eval_report 增 failure_phases
    // 块与每集 failure_phase/phase_signals。不给开关 = None：不归因、不打印、
    // 不出新键，默认路径逐字节不变。排在闸之前：90% 闸未过（exit 2、不出
    // 数据）时也先把「失败死在哪个相位」打出来。
    let phase_report = args.failure_phases.then(|| {
        let rules = FailurePhaseRules::for_task(&spec.task.id, &spec.task.params);
        let rows: Vec<(u64, Option<eval::FailurePhase>)> = result
            .rows
            .iter()
            .zip(&r1.signals)
            .map(|(row, sig)| (row.seed, classify_failure(row.success, sig, &rules)))
            .collect();
        let summary = summarize_failure_phases(&rows, rules);
        let b = &summary.by_phase;
        let s = &summary.seeds;
        let seeds_txt: Vec<String> = [
            ("reach", &s.reach),
            ("grasp", &s.grasp),
            ("lift", &s.lift),
            ("place", &s.place),
        ]
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| format!("{k} {v:?}"))
        .collect();
        println!(
            "  · 失败相位（{}）：失败 {}/{} → reach {} · grasp {} · lift {} · place {}{}",
            summary.scheme,
            summary.failures,
            summary.episodes,
            b.reach,
            b.grasp,
            b.lift,
            b.place,
            if seeds_txt.is_empty() {
                String::new()
            } else {
                format!("（seeds：{}）", seeds_txt.join("；"))
            }
        );
        (rows, summary)
    });

    // Solvability gate: course@v1's Hard90 refuses to publish below
    // 90% (两级渐降相位机 + 肘限位 -2.5 后实测 pick 91.7% / reach
    // 100%）；push 的接触基线允许不稳，如实报告不拦流程；paper@v1 永远
    // 只记录。闸失败 = 人话 + 下一步（G-2），不是 backtrace。
    let verdict = result.gate_verdict(spec.task.id.as_str());
    if let eval::GateVerdict::Fail { threshold, rate } = verdict {
        eprintln!(
            "\n【90% 闸未过】脚本基线只成功 {successes}/{} 集（{:.1}%），低于 {:.0}%，引擎拒绝出数据——这是引擎自检在工作，不是你弄坏了电脑。\n\
             请按顺序排查：① 确认命令与 LAB-GUIDE §1 第 4 条逐字一致（集数改少会放大偶然失败）；\n\
             ② `git status` 看是否改过引擎文件，有就 `git checkout -- .`；③ 确认没改参数/没改 spec（spec_hash {spec_hash}）后重跑；\n\
             三步后仍失败，带着整段输出找助教。只要记录不拦流程请改用 --protocol paper@v1 或 --gate=report。",
            episodes,
            rate * 100.0,
            threshold * 100.0
        );
        std::process::exit(2);
    }
    if matches!(verdict, eval::GateVerdict::NotApplied) {
        // P0-3（20 角色审查）：report 协议下 gate_verdict 恒 not-applied，
        // 但 eval_report.baseline_gate 会照抄闸的「理论」判定——不读源码
        // 的实验室脚本会误判成 fail。这里把口径打在控制台正面。
        println!(
            "  · 闸：本协议/任务不设硬闸（{} × {:?}）——只记录不拦流程；             eval_report.baseline_gate 为理论参考值，**不是本跑的实际判定**             （实际判定以 exit code 与 gate 字段为准：两处均为非拦截）",
            protocol.id, protocol.gate
        );
    }

    let root = out.join("lerobot-v21");
    std::fs::create_dir_all(&root)
        .unwrap_or_else(|e| fail(&format!("数据集目录创建失败（{}）：{e}", root.display())));
    let n = r1.ds.write_dir(&root).unwrap_or_else(|e| {
        fail(&format!(
            "数据集写出失败（{}）：{e}
常见原因：磁盘满 / 权限不足——清空间或换 --out 后重跑（本跑数据在内存未丢，重跑即得）",
            root.display()
        ))
    });
    let engine = concat!("oriera-engine/", env!("CARGO_PKG_VERSION"));
    // 三口径指纹集（state/v1/v2）在 receipt 之前算好——数据集自带完整身份。
    let mut fps = eval::fingerprint_set(&spec.robot, spec.spec_hash(), &r1.hashes);
    // 场景指纹（RFC 0006）：本路径无渲染（lighting 缺席）、无外部资产 ⇒
    // spec 单节；GPU 渲染路径经 SceneEnv::lighting_fp 带 lighting。
    let scene_fp =
        oriera_asset::scene_fp::embodied_scene_fp(&spec_hash, None, Vec::new()).expect("scene_fp");
    // Episode 身份（RFC 0010 第 2 步，跨垂直第五视图）：契约从 spec 派生
    // （起点=机器人基准位、目标=抽签区/成功容差区、扰动=spec 随机化档），
    // subject = robot_identity_hash，seed = v1 锚（fingerprint_v1 即种子），
    // metrics = EvalProtocol 引用。逐集各一份（种子不同 ⇒ 身份不同）。
    let um = |x: f32| (x as f64 * 1e6).round() as i64;
    let tp = &spec.task.params;
    let goal = match tp.goal {
        oriera_agent::embodied_env::Placement::Range { x, y: _, z } => {
            oriera_asset::episode::Goal::Region {
                min_um: [um(x[0]), um(tp.goal_y_min), um(z[0])],
                max_um: [um(x[1]), um(tp.goal_y_max), um(z[1])],
            }
        }
        oriera_agent::embodied_env::Placement::Fixed(p) => oriera_asset::episode::Goal::Region {
            min_um: [
                um(p[0] - tp.goal_xz_tol),
                um(tp.goal_y_min),
                um(p[2] - tp.goal_xz_tol),
            ],
            max_um: [
                um(p[0] + tp.goal_xz_tol),
                um(tp.goal_y_max),
                um(p[2] + tp.goal_xz_tol),
            ],
        },
    };
    let contract = oriera_asset::episode::EpisodeContract {
        start: oriera_asset::episode::StartPose {
            position_um: [
                um(spec.robot.base[0]),
                um(spec.robot.base[1]),
                um(spec.robot.base[2]),
            ],
            // 台面基准机器人无朝向声明：恒等四元数 (w,x,y,z)。
            orientation_qwxyz_bits: [0x3f80_0000, 0, 0, 0],
        },
        goal,
        success: oriera_asset::episode::SuccessSpec {
            task: format!("{}@{}", spec.task.id, protocol.success_criteria),
            params: serde_json::to_value(tp).expect("TaskParams serializes"),
        },
        max_steps: spec.max_steps,
        perturbation: oriera_asset::episode::PerturbationSpec {
            level: "spec".into(),
            params: serde_json::to_value(&spec.randomization).expect("Randomization serializes"),
        },
    };
    let metrics = oriera_asset::episode::MetricsRef {
        protocol: protocol.id.clone(),
        success_criteria: protocol.success_criteria.clone(),
        protocol_hash: Some(protocol.protocol_hash_hex()),
    };
    let subject = format!("{:016x}", robot_identity_hash(&spec.robot));
    let episode_fps: Vec<oriera_asset::episode::EpisodeFpRecord> = r1
        .hashes
        .iter()
        .map(|seed| {
            oriera_asset::episode::episode_fp(&scene_fp.sfp, &contract, *seed, &subject, &metrics)
                .expect("episode_fp")
        })
        .collect();
    fps.episode_ids = Some(episode_fps.iter().map(|r| r.episode_id.clone()).collect());
    LeRobotV21::write_receipt(
        &root,
        engine,
        feat,
        spec.dt,
        &spec_hash,
        Some(scene_fp.sfp.as_str()),
        &r1.hashes,
        successes as u32,
        &fps.fingerprint_scheme,
        &fps.episode_fingerprints_v2,
    )
    .unwrap_or_else(|e| {
        fail(&format!(
            "oriera_receipt.json 写入失败（{}）：{e}",
            root.display()
        ))
    });
    LeRobotV21::write_card(&root, task_phrase).unwrap_or_else(|e| {
        fail(&format!(
            "数据集卡片（README.md）写入失败（{}）：{e}",
            root.display()
        ))
    });
    // The resolved spec rides with the dataset — the file IS the experiment.
    // 脱敏导出（--sanitize）不落盘：身份只经 manifest/receipt 的 spec_hash
    // 对账，不声称逐位可复现（P-B3）。
    if !args.sanitize {
        let spec_json = serde_json::to_string_pretty(&spec)
            .map_err(|e| format!("spec 序列化失败：{e}"))
            .unwrap_or_else(|e| fail(&e));
        std::fs::write(root.join("meta/oriera_spec.json"), spec_json).unwrap_or_else(|e| {
            fail(&format!(
                "meta/oriera_spec.json 写入失败（{}）：{e}",
                root.display()
            ))
        });
    }

    // LeRobot v3.0 tree (P-7): lerobot ≥ 0.4 reads only this layout.
    let root_v3 = out.join("lerobot-v30");
    if args.lerobot_v3 {
        std::fs::create_dir_all(&root_v3)
            .unwrap_or_else(|e| fail(&format!("v3 目录创建失败（{}）：{e}", root_v3.display())));
        r1.ds.write_dir_v3(&root_v3).unwrap_or_else(|e| {
            fail(&format!(
                "v3 数据集写出失败（{}）：{e}
常见原因：磁盘满 / 权限不足——清空间后重跑",
                root_v3.display()
            ))
        });
        LeRobotV21::write_receipt(
            &root_v3,
            engine,
            feat,
            spec.dt,
            &spec_hash,
            Some(scene_fp.sfp.as_str()),
            &r1.hashes,
            successes as u32,
            &fps.fingerprint_scheme,
            &fps.episode_fingerprints_v2,
        )
        .unwrap_or_else(|e| fail(&format!("v3 receipt 写入失败：{e}")));
        LeRobotV21::write_card_v3(&root_v3, task_phrase)
            .unwrap_or_else(|e| fail(&format!("v3 数据集卡片写入失败：{e}")));
        if !args.sanitize {
            let spec_json = serde_json::to_string_pretty(&spec)
                .map_err(|e| format!("spec 序列化失败：{e}"))
                .unwrap_or_else(|e| fail(&e));
            std::fs::write(root_v3.join("meta/oriera_spec.json"), spec_json).unwrap_or_else(|e| {
                fail(&format!(
                    "meta/oriera_spec.json 写入失败（{}）：{e}",
                    root_v3.display()
                ))
            });
        }
    }

    // npz bare export (U-8): the SAME r1.ds rows as raw float32 arrays —
    // one numpy.load-able archive per episode, receipt + spec alongside
    // (the identity travels with every encoding). Opt-in only.
    let root_npz = out.join("npz");
    if args.export_npz {
        r1.ds
            .write_npz(&root_npz)
            .unwrap_or_else(|e| fail(&format!("npz 写出失败：{e}")));
        LeRobotV21::write_receipt(
            &root_npz,
            engine,
            feat,
            spec.dt,
            &spec_hash,
            Some(scene_fp.sfp.as_str()),
            &r1.hashes,
            successes as u32,
            &fps.fingerprint_scheme,
            &fps.episode_fingerprints_v2,
        )
        .unwrap_or_else(|e| fail(&format!("npz receipt 写入失败：{e}")));
        if !args.sanitize {
            let spec_json = serde_json::to_string_pretty(&spec)
                .map_err(|e| format!("spec 序列化失败：{e}"))
                .unwrap_or_else(|e| fail(&e));
            std::fs::write(root_npz.join("meta/oriera_spec.json"), spec_json).unwrap_or_else(|e| {
                fail(&format!(
                    "meta/oriera_spec.json 写入失败（{}）：{e}",
                    root_npz.display()
                ))
            });
        }
    }

    // eval_report.json — the lab reporting format, now with protocol
    // id + parameter hash and the three fingerprint views (P-1/P-10).

    let (lo, hi) = result.wilson95();
    let per_ep: Vec<serde_json::Value> = result
        .rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let mut v = serde_json::json!({
                "seed": row.seed,
                "success": row.success,
                "steps": row.steps,
                "reward_sum": ((row.reward_sum as f64) * 1000.0).round() / 1000.0,
                "rand": row.rand.replace('"', "'"),
            });
            if let Some((rows, _)) = &phase_report {
                v["failure_phase"] = serde_json::json!(rows[i].1.map(|p| p.as_str()));
                v["phase_signals"] = phase_signals_json(&r1.signals[i]);
            }
            v
        })
        .collect();
    // SSD-1 SS-1：判据类别与判据版本都从注册表现算（纯标注，不进指纹）。
    // `protocol.success_criteria` 是**协议**口径（course@v1），跑 v2 任务时
    // 它会把报告标成 v1——这里必须报任务自己的。
    let report_task = oriera_agent::embodied_env::make_task(&spec.task.id, spec.task.params)
        .unwrap_or_else(|e| fail(&format!("eval_report：{e}")));
    let task_class = report_task.class().as_str();
    let task_criteria = report_task.success_criteria();
    let successes_once = result.rows.iter().filter(|r| r.success_once).count();
    let successes_at_end = result.rows.iter().filter(|r| r.success_at_end).count();
    let report = serde_json::json!({
        "task": task_phrase,
        "task_id": spec.task.id,
        "protocol": {
            "id": protocol.id,
            "parameter_hash": protocol.protocol_hash_hex(),
            "episodes": protocol.episodes,
            "seed0": protocol.seed0,
            "degenerate": protocol.degenerate,
            "gate": protocol.gate,
            "success_criteria": protocol.success_criteria,
        },
        "gate": match verdict {
            eval::GateVerdict::Pass => "pass",
            eval::GateVerdict::Fail { .. } => "fail",
            eval::GateVerdict::NotApplied => "not-applied",
        },
        "spec_hash": spec_hash,
        "engine": engine,
        "backend": feat,
        "dt": spec.dt,
        "episodes": episodes,
        "successes": successes,
        "success_rate": successes as f64 / episodes.max(1) as f64,
        // SSD-1 SS-1 / SS-8：判据类别 + 双口径。`terminate_on_success = true`
        // 时两者按定义相等（成功即终止），分开只在跑满 max_steps 时有意义；
        // 真正的「同一份 trace 两种判据」对照走 scripts/recompute_success.py。
        "task_class": task_class,
        "success_criteria": task_criteria,
        "terminate_on_success": spec.task.params.terminate_on_success,
        // SSD-1 SS-8 / G-08：n=1 的单集成功率不是成功率估计，必须在报告里
        // 写明；n>1 不加这个键（历史报告逐字节不变）。
        "success_rate_note": (episodes == 1)
            .then_some("n=1：单集成功率不构成成功率估计，只报样本结果"),
        "successes_once": successes_once,
        "successes_at_end": successes_at_end,
        "success_once_rate": successes_once as f64 / episodes.max(1) as f64,
        "success_at_end_rate": successes_at_end as f64 / episodes.max(1) as f64,
        "wilson95": [lo, hi],
        "throughput_steps_per_s": r1.total_steps as f64 / secs.max(1e-9),
        "verify_determinism": match args.verify { Verify::Full => "full", Verify::Sample => "sample", Verify::Off => "off" },
        "randomization": r1.rand_receipts.first().map(|s| s.replace('"', "'")).unwrap_or_default(),
        "runs": per_ep,
    });
    let mut report = report;
    // fingerprint block rides as its own object (scheme + 3 views)
    let fp_val = serde_json::to_value(&fps).expect("FingerprintSet serializes");
    report
        .as_object_mut()
        .unwrap()
        .insert("fingerprints".into(), fp_val);
    // 场景指纹（RFC 0006）：全记录随报告落盘——指纹不可反推，复现靠它对齐。
    let sfp_val = serde_json::to_value(&scene_fp).expect("SceneFpRecord serializes");
    report
        .as_object_mut()
        .unwrap()
        .insert("scene_fp".into(), sfp_val);
    // 有效性门报告（FOUNDATION v2 场景准入门；跳过时显式留痕）
    let vp_val = serde_json::to_value(&validity_report).expect("ValidityReport serializes");
    report
        .as_object_mut()
        .unwrap()
        .insert("validity".into(), vp_val);
    report.as_object_mut().unwrap().insert(
        "validity_skipped".into(),
        serde_json::Value::Bool(args.no_validity),
    );
    if let Some((_, summary)) = &phase_report {
        // 经字符串回读：f32 阈值按 ryu 最短表示落盘（0.09 而非 f64 展开的
        // 0.09000000357627869）——与 embodied_sim_baseline 同字段同形。
        report["failure_phases"] = serde_json::from_str(
            &serde_json::to_string(summary).expect("failure-phase summary serializes"),
        )
        .expect("failure-phase summary re-parses");
    }
    let report_path = out.join("eval_report.json");
    std::fs::write(
        &report_path,
        format!("{}\n", serde_json::to_string(&report).unwrap()),
    )
    .unwrap_or_else(|e| {
        fail(&format!(
            "eval_report.json 写入失败（{}）：{e}",
            report_path.display()
        ))
    });
    // probe_report.json（TRAINING-PLAN M0·b / D3）：动力学一致性读数。
    // 派生诊断产物——与 eval_report 并列，绝不回写数据集/回执/success。
    if args.probe {
        let probe_meta = oriera_agent::embodied_env::ResidualProbe::bundled()
            .map(|p| (p.params(), p.in_dim(), p.out_dim()));
        // 阈值来自 blob（训练侧冻结值）——不从常量抄，避免两处漂。
        let thr = oriera_agent::embodied_env::ProbeThresholds::default().alert_rms;
        let scored: u64 = r1.probe.iter().map(|e| e.scored).sum();
        let alerts: u64 = r1.probe.iter().map(|e| e.alerts).sum();
        let max_rms = r1.probe.iter().map(|e| e.max_rms).fold(0.0f32, f32::max);
        let mean_of_means = if r1.probe.is_empty() {
            0.0
        } else {
            r1.probe.iter().map(|e| e.mean_rms as f64).sum::<f64>() / r1.probe.len() as f64
        };
        let body = serde_json::json!({
            "schema": "oriera.probe_report/1",
            "task": r1
                .rows
                .first()
                .map(|_| spec.task.id.clone())
                .unwrap_or_default(),
            "protocol": protocol.id,
            "engine": concat!("oriera-engine/", env!("CARGO_PKG_VERSION")),
            "spec_hash": spec.spec_hash_hex(),
            "probe": {
                "kind": "residual_delta_mlp@v1",
                "report_only": true,
                "params": probe_meta.map(|m| m.0),
                "in_dim": probe_meta.map(|m| m.1),
                "out_dim": probe_meta.map(|m| m.2),
                "alert_threshold_rms": thr,
                "alert_threshold_median": oriera_agent::embodied_env::ProbeThresholds::default()
                    .alert_median,
                "domain": "模式切换(holding 翻转) / 弹道(|Δobj_h|>0.02) 的转移不计分",
                "score_unit": "normalized rms over 21 Δobs dims (dimensionless)",
            },
            "perturbation": {
                "mass_scale": args.mass_scale,
                "density_scale": args.density_scale,
                "friction_delta": args.friction_delta,
                "dt_scale": args.dt_scale,
                "identity": args.mass_scale == 1.0
                    && args.density_scale == 1.0
                    && args.friction_delta == 0.0
                    && args.dt_scale == 1.0,
            },
            "summary": {
                "episodes": r1.probe.len(),
                "scored_transitions": scored,
                "alerts": alerts,
                "inconsistent_episodes": r1.probe.iter().filter(|e| e.inconsistent).count(),
                "mode_switch_transitions": r1.probe.iter().map(|e| e.mode_switch).sum::<u64>(),
                "ballistic_transitions": r1.probe.iter().map(|e| e.ballistic).sum::<u64>(),
                "alert_rate": if scored == 0 { 0.0 } else { alerts as f64 / scored as f64 },
                "mean_of_episode_mean_rms": mean_of_means,
                "max_rms": max_rms,
            },
            "episodes": r1
                .probe
                .iter()
                .map(|e| serde_json::json!({
                    "seed": e.seed,
                    "scored": e.scored,
                    "alerts": e.alerts,
                    "mean_rms": e.mean_rms,
                    "median_rms": e.median_rms,
                    "max_rms": e.max_rms,
                    "argmax_step": e.argmax_step,
                    "mode_switch": e.mode_switch,
                    "ballistic": e.ballistic,
                    "inconsistent": e.inconsistent,
                }))
                .collect::<Vec<_>>(),
        });
        let path = out.join("probe_report.json");
        std::fs::write(
            &path,
            format!("{}\n", serde_json::to_string_pretty(&body).unwrap()),
        )
        .unwrap_or_else(|e| {
            fail(&format!(
                "probe_report.json 写入失败（{}）：{e}",
                path.display()
            ))
        });
        println!(
            "  ✓ 探针：{} 集 / {} 条读数 / {} 条告警（阈值 {:.3}）→ {}",
            r1.probe.len(),
            scored,
            alerts,
            thr,
            path.display()
        );
    }

    // episode_fp.json（RFC 0010）：五节输入 + episode_id 的全记录——指纹
    // 不可反推，复现实验靠它对齐。逐集一份，数组随 eval_report 落盘。
    let efp_path = out.join("episode_fp.json");
    std::fs::write(
        &efp_path,
        format!("{}\n", serde_json::to_string_pretty(&episode_fps).unwrap()),
    )
    .unwrap_or_else(|e| {
        fail(&format!(
            "episode_fp.json 写入失败（{}）：{e}",
            efp_path.display()
        ))
    });

    println!(
        "  ✓ 评测：成功率 {:.1}%（Wilson 95% CI [{:.1}%, {:.1}%]）· 协议 {}（{}）· 指纹 {}",
        result.success_rate() * 100.0,
        lo * 100.0,
        hi * 100.0,
        protocol.id,
        protocol.protocol_hash_hex(),
        fps.fingerprint_scheme
    );
    println!(
        "  ✓ 已写出 {}/（{n} 集）与 {}（manifest {}）",
        root.display(),
        report_path.display(),
        out.join("run_manifest.json").display()
    );
    if args.lerobot_v3 {
        println!(
            "  ✓ 已写出 {}/（LeRobot v3.0 布局；结构自检：python scripts/lerobot_v3_selfcheck.py {}）",
            root_v3.display(),
            root_v3.display()
        );
    }
    if args.export_npz {
        println!(
            "  ✓ 已写出 {}/（{} 个 episode_*.npz：obs_<i>/act_<i> float32 + meta.json，numpy.load 直读）",
            root_npz.display(),
            r1.ds.episodes.len()
        );
    }

    // --fingerprints FILE: the absolute golden (P-10) — commit it under
    // contracts/golden/ and any platform can compare receipts.
    if let Some(path) = &args.fingerprints {
        let golden = eval::FingerprintGolden {
            scheme: "oriera-embodied-v2".into(),
            purpose: format!(
                "M0b 绝对指纹金标（scheme v2）：默认桌面实验 {} 集逐集「纯状态哈希 + v1 折叠 + v2 完整身份」三口径（同一 12 seed 重跑逐位一致；变动须 physics-behavior-change 标签；schema 语义变化时 scheme 递增）",
                protocol.episodes
            ),
            engine_commit: oriera_agent::manifest::git_provenance().0,
            features: feat.into(),
            backend: feat.into(),
            dt: spec.dt,
            // 复现命令必须是**这次真的**跑法：用 spec 文件时不写 `--spec` 会让
            // 别人照抄出一条跑别的任务族的命令；debug 与 release 的物理读数
            // 不保证逐位相同（同 seed 会分叉），所以 profile 也写进来。
            command: {
                // det 变体（embodied_sim_collect_det include 本文件，A2
                // libm 符号覆盖）采的锚，复现命令必须写 det 入口与
                // golden-det 标记，否则照抄跑出的是 glibc 路径、指纹对
                // 不齐。cfg 在编译期判定，旧采集器不变。
                let mut c = String::from(if cfg!(feature = "golden-det") {
                    "cargo run -q -p oriera-agent --example embodied_sim_collect_det \
                     --features rigid3d,cam,spec,urdf,golden-det"
                } else {
                    "cargo run -q -p oriera-agent --example embodied_sim_collect \
                     --features rigid3d,cam,spec,urdf"
                });
                if !cfg!(debug_assertions) {
                    c.push_str(" --release");
                }
                c.push_str(" -- ");
                match &args.spec {
                    Some(p) => c.push_str(&format!("--spec {p} ")),
                    None => c.push_str(&format!("--task {} ", task_base(&spec.task.id))),
                }
                c.push_str(&format!(
                    "--episodes {} --seed0 {} ",
                    protocol.episodes, protocol.seed0
                ));
                if args.cam {
                    c.push_str("--cam ");
                }
                c.push_str("--fingerprints <FILE>");
                c
            },
            spec_hash: spec_hash.clone(),
            protocol_id: protocol.id.clone(),
            protocol_parameter_hash: protocol.protocol_hash_hex(),
            identity_hash: robot_identity_hash(&spec.robot),
            seeds: result.rows.iter().map(|r| r.seed).collect(),
            successes,
            success_rate: result.success_rate(),
            transitions: r1.ds.total_frames() as u64,
            fingerprints: fps,
        };
        std::fs::write(
            path,
            format!("{}\n", serde_json::to_string_pretty(&golden).unwrap()),
        )
        .unwrap_or_else(|e| fail(&format!("--fingerprints 写入失败：{e}")));
        println!(
            "  ✓ 指纹金标（scheme {}）已写出 {}",
            golden.fingerprints.fingerprint_scheme, path
        );
    }

    println!(
        "  下一步：python scripts/jsonl_to_lerobot_v21.py {}/ → lerobot-train 直读",
        root.display()
    );
}

/// `pick_place@v1` → `pick_place` (the CLI task spelling).
fn task_base(id: &str) -> String {
    id.split('@').next().unwrap_or(id).to_string()
}

/// Round to 0.1 mm for the report (the classifier ran on full precision).
fn r4(v: f32) -> f64 {
    ((v as f64) * 1e4).round() / 1e4
}

/// One episode's `phase_signals` report object (`--failure-phases`) —
/// field-for-field the `embodied_sim_baseline` shape, so
/// `scripts/oriera_results.py` aggregates both entrances alike.
fn phase_signals_json(s: &PhaseSignals) -> serde_json::Value {
    serde_json::json!({
        "obj0": s.obj0.map(r4),
        "ticks": s.ticks,
        "min_ee_obj": r4(s.min_ee_obj),
        "ever_holding": s.ever_holding,
        "holding_ticks": s.holding_ticks,
        "max_lift_held": r4(s.max_lift_held),
        "min_goal_xz_held": s.min_goal_xz_held.map(r4),
        "final_goal_xz": r4(s.final_goal_xz),
        "holding_at_end": s.holding_at_end,
    })
}
