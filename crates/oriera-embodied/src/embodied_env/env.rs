//! The env body: [`TableTopEnv`] — the spec-driven table-top
//! manipulation environment — the Gymnasium contract
//! ([`EmbodiedEnv`]), the observation/action layout metadata
//! ([`ObsLayout`], review P-8), and the camera capture wiring on the
//! env (the legacy `--cam` top view plus the M3-A spec cameras).

use std::collections::VecDeque;

use oriera_core::{FrameCtx, System};
use oriera_ecs::{Entity, World};
#[cfg(feature = "cam")]
use oriera_subsys::rigid3d::PropShape;
use oriera_subsys::{
    ArmDescription, Gravity, JointTargets, JointTelemetry, MultibodySystem, PhysicsParams, Pose3,
    PropPhys, RobotSpec, Scene3D, SimObject, TimeScale,
};

use super::cameras::CameraFrame;
#[cfg(feature = "cam")]
use super::cameras::{link_radius, quat_rotate, stamp_fixtures_under, stamp_prop, CameraShot};
#[cfg(feature = "cam")]
use super::scene::CamAttach;
use super::scene::{CameraSpec, Lcg, SceneGraph};
use super::tasks::TaskClass;
use super::tasks::{
    make_task, task_entry, PickPlaceTask, StepState, Task, TaskEntry, TaskKind, TaskParams,
};
// 第四道检查（report-only）：残差探针的类型只在这层被接线，逻辑全在
// `validity.rs`（纯函数）。
use super::validity::{
    PdStats, ProbeStats, ProbeThresholds, ResidualProbe, PROBE_BALLISTIC_DH, PROBE_HEIGHT_IDX,
    PROBE_HOLDING_IDX, PROBE_TABLE_MIN_H,
};
#[cfg(feature = "cam")]
use oriera_subsys::camera::{
    capture_png, encode_depth_png, encode_png, render_pinhole, render_top_down, CameraView,
    Distortion, PinholeCam, Prim, SceneView,
};

/// Static description of an environment: identity, rates, dimensions.
#[derive(Debug, Clone)]
pub struct EnvSpec {
    pub name: &'static str,
    pub fps: f32,
    pub obs_dim: usize,
    pub action_dim: usize,
    pub max_steps: u64,
}

/// One step's outcome — the Gymnasium tuple, plus the `info["success"]`
/// semantics the evaluation ecosystem reads.
#[derive(Debug, Clone, PartialEq)]
pub struct StepOutcome {
    pub obs: Vec<f32>,
    pub reward: f32,
    pub terminated: bool,
    pub truncated: bool,
    pub success: bool,
}

/// The environment contract every OriEra embodied task implements.
pub trait EmbodiedEnv {
    fn spec(&self) -> EnvSpec;
    /// Column names for `observation.state` (LeRobot features meta) —
    /// the [`ObsLayout`]'s flat name list (joint names, M0a layout).
    fn obs_names(&self) -> Vec<String>;
    /// Column names for `action` (LeRobot features meta).
    fn action_names(&self) -> Vec<String>;
    /// Reset to a fresh episode; `seed` fully determines the episode.
    fn reset(&mut self, seed: u64) -> Vec<f32>;
    /// Advance one fixed step with a joint-space action.
    fn step(&mut self, action: &[f32]) -> StepOutcome;
    /// Deterministic receipt of the current episode state (#67 at sim
    /// granularity — the reproducibility claim of the dataset).
    fn fingerprint(&self) -> u64;
}

// ---------------------------------------------------------------------------
// ObsLayout (review P-8): the observation's name/group metadata,
// derived from RobotSpec + Task. M0a does NOT move a single float — the
// 21-dim vector keeps its order; this only documents it (LeRobot
// features names / modality.json / v3 metadata derive from here).
// ---------------------------------------------------------------------------

/// One named run of observation dims (a contiguous slice).
#[derive(Debug, Clone, PartialEq)]
pub struct ObsSlice {
    /// Group key (modality.json / v3 metadata: `arm`, `arm_vel`, …).
    pub name: String,
    /// Per-dimension names (`base_yaw.pos`, `ee.x`, …).
    pub names: Vec<String>,
}

/// One observation group: `state` (proprioceptive) or
/// `environment_state` (privileged).
#[derive(Debug, Clone, PartialEq)]
pub struct ObsGroup {
    pub name: String,
    pub slices: Vec<ObsSlice>,
}

/// The observation layout: groups → slices → dims, plus the total dim.
/// Derived from the robot's joints and the task's privileged block.
#[derive(Debug, Clone, PartialEq)]
pub struct ObsLayout {
    pub groups: Vec<ObsGroup>,
    pub total: usize,
}

impl ObsLayout {
    /// Derive from the robot + task: joints ×(pos, vel) + gripper + EE
    /// pose are `state`; the task's `obs_extra` block is
    /// `environment_state`.
    pub fn derive(robot: &RobotSpec, task: &dyn Task) -> Self {
        let joint = |suffix: &str| -> Vec<String> {
            robot
                .joints
                .iter()
                .map(|j| format!("{}.{}", j.name, suffix))
                .collect()
        };
        let s = |names: &[&str]| -> Vec<String> { names.iter().map(|s| s.to_string()).collect() };
        let groups = vec![
            ObsGroup {
                name: "state".into(),
                slices: vec![
                    ObsSlice {
                        name: "arm".into(),
                        names: joint("pos"),
                    },
                    ObsSlice {
                        name: "arm_vel".into(),
                        names: joint("vel"),
                    },
                    ObsSlice {
                        name: "gripper".into(),
                        names: s(&["gripper.pos"]),
                    },
                    ObsSlice {
                        name: "ee_pose".into(),
                        names: s(&["ee.x", "ee.y", "ee.z"]),
                    },
                ],
            },
            ObsGroup {
                name: "environment_state".into(),
                slices: task.obs_extra_layout(),
            },
        ];
        let total = groups
            .iter()
            .flat_map(|g| g.slices.iter().map(|sl| sl.names.len()))
            .sum();
        Self { groups, total }
    }

    /// Every dim name, in vector order.
    pub fn flat_names(&self) -> Vec<String> {
        self.groups
            .iter()
            .flat_map(|g| g.slices.iter())
            .flat_map(|sl| sl.names.iter().cloned())
            .collect()
    }

    /// Index of a dim by name (the obs-noise exemption uses `holding`).
    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.flat_names().iter().position(|n| n == name)
    }

    /// `(slice name, start, end)` in vector order across all groups —
    /// the modality.json / v3 metadata source.
    pub fn slices_with_offsets(&self) -> Vec<(String, usize, usize)> {
        let mut out = Vec::new();
        let mut off = 0;
        for g in &self.groups {
            for sl in &g.slices {
                out.push((sl.name.clone(), off, off + sl.names.len()));
                off += sl.names.len();
            }
        }
        out
    }
}

/// The action layout: `dof` target angles + gripper demand.
pub fn action_layout(robot: &RobotSpec) -> ObsLayout {
    let joint: Vec<String> = robot
        .joints
        .iter()
        .map(|j| format!("{}.tgt", j.name))
        .collect();
    let total = robot.dof() + 1;
    ObsLayout {
        groups: vec![ObsGroup {
            name: "action".into(),
            slices: vec![
                ObsSlice {
                    name: "arm".into(),
                    names: joint,
                },
                ObsSlice {
                    name: "gripper".into(),
                    names: vec!["gripper".into()],
                },
            ],
        }],
        total,
    }
}

/// Quantize a one-way command latency (seconds) to whole ticks:
/// `round(latency_s / dt)`. `None` (or a non-positive value) ⇒ 0,
/// the no-delay legacy path. Earth–Moon one way ≈ 1.3 s at
/// dt = 1/60 ⇒ 78 ticks (round trip ≈ 2.6 s of loop delay once the
/// operator/policy reacts to the delayed execution).
pub fn latency_ticks(latency_s: Option<f32>, dt: f32) -> usize {
    match latency_s {
        Some(l) if l.is_finite() && l > 0.0 && dt.is_finite() && dt > 0.0 => {
            (l / dt).round() as usize
        }
        _ => 0,
    }
}

/// Ticks run in `reset` before the first observation, so the dropped
/// cube has settled and episodes start from a clean, deterministic
/// resting state.
pub const SETTLE_TICKS: u64 = 45;

/// 确定性物理扰动（D3 扰动注入的载体）。
///
/// 与 [`TableTopEnv::randomize`] 的 DR 不同：DR 是**随机抽签**且记 receipt，
/// 这里给的是**固定的、可复现的偏移**，用于回答一个诊断问题——"探针能不能
/// 把这条被扰动的 rollout 和标称 rollout 分开"。默认全是恒等值，因此对既有
/// 路径逐位无影响（1.0 乘法 / 0.0 加法在 f32 上是精确恒等）。
///
/// 三个轴对应 [`ResidualProbe`] 最不该忽略的三件事：质量、摩擦、积分步长。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysicsPerturbation {
    /// 臂 link 质量统一缩放（`robot.mass_scale *= mass_scale`）。
    pub mass_scale: f32,
    /// 任务物体摩擦系数加性偏移（结果截断到 ≥0）。
    pub friction_delta: f32,
    /// 控制步长缩放（`dt *= dt_scale`）：积分步长逼近抖动。
    pub dt_scale: f32,
    /// 模型物体密度缩放（`density *= density_scale`）。
    pub density_scale: f32,
}

impl Default for PhysicsPerturbation {
    fn default() -> Self {
        Self {
            mass_scale: 1.0,
            friction_delta: 0.0,
            dt_scale: 1.0,
            density_scale: 1.0,
        }
    }
}

/// 沿 IEEE-754 位模式挪 `k` 个 ulp（`k` 可正可负；0 = 原值）。
///
/// 只给**测量**用（`flip_rate` 的「reset 处 ±1 ulp」扰动）：float 的
/// 相邻可表示值就是位模式 ±1，符号位为 1 时位模式增大反而数值变小，
/// 这里按 IEEE-754 的实际含义处理，不做「数学上 nextafter」的完备实现
/// （NaN/±0 不做特殊照顾——初始摆放不会是这些值）。
pub(crate) fn nudge_ulp(p: [f32; 3], k: [i32; 3]) -> [f32; 3] {
    let step = |x: f32, k: i32| -> f32 {
        if k == 0 {
            return x;
        }
        let bits = x.to_bits();
        let negative = bits >> 31 == 1;
        let magnitude_step = if negative { -k } else { k };
        f32::from_bits((bits as i64 + magnitude_step as i64) as u32)
    };
    [step(p[0], k[0]), step(p[1], k[1]), step(p[2], k[2])]
}

impl PhysicsPerturbation {
    /// 是否仍为恒等（恒等时 reset 不写 receipt、不改任何参数）。
    pub fn is_identity(&self) -> bool {
        self.mass_scale == 1.0
            && self.friction_delta == 0.0
            && self.dt_scale == 1.0
            && self.density_scale == 1.0
    }

    /// receipt 里的一行附注（`""` = 恒等）。
    pub fn note(&self) -> String {
        if self.is_identity() {
            return String::new();
        }
        let mut s = String::from(" perturb=");
        if self.mass_scale != 1.0 {
            s.push_str(&format!("mass_x{:.3} ", self.mass_scale));
        }
        if self.density_scale != 1.0 {
            s.push_str(&format!("density_x{:.3} ", self.density_scale));
        }
        if self.friction_delta != 0.0 {
            s.push_str(&format!("dfric={:+.3} ", self.friction_delta));
        }
        if self.dt_scale != 1.0 {
            s.push_str(&format!("dt_x{:.4} ", self.dt_scale));
        }
        s.trim_end().to_string()
    }
}

/// Table-top manipulation environment for the OriEra arm.
///
/// Observation (21 dims at the 4-DoF preset; see [`ObsLayout`]): joint
/// angles ×4, joint velocities ×4, gripper demand, end-effector pose
/// ×3, object relative to tip ×3, goal relative to tip ×3, holding
/// flag, object height, |tip-object|. Action (5 dims): 4 target joint
/// angles (rad) + gripper (0..1).
pub struct TableTopEnv {
    /// The robot this env runs (M0a: spec-driven; `ArmDescription` is
    /// its 4-DoF preset projection).
    pub robot: RobotSpec,
    /// Scene as data (fixtures + props with shapes/placements).
    pub scene: SceneGraph,
    /// Task family alias (the registry build happens per-reset from
    /// `task_params`; setting this field keeps the pre-M0a API).
    pub task: TaskKind,
    /// Registry override (M2): when set (spec-driven path), the reset
    /// builds THIS id instead of the [`TaskKind`] alias's `@v1` — how
    /// `@v2` revisions and the new families (`stack@v1`, …) run without
    /// touching the frozen three-variant enum.
    pub task_entry: Option<&'static TaskEntry>,
    /// Thresholds/placement ranges (spec → hash; P-2).
    pub task_params: TaskParams,
    pub dt: f32,
    pub max_steps: u64,
    /// Enable reset-mode physics randomization (cube density/friction
    /// jitter in addition to placement draws). Recorded in the
    /// randomization receipt either way.
    pub randomize: bool,
    /// Arm-side DR half-ranges (reset draws): motor gain ±, link mass
    /// ±. 0.0 disables that axis (defaults keep the M0 behaviour).
    pub kp_jitter: f32,
    pub mass_jitter: f32,
    /// Additive observation noise (isaac `enable_corruption`); 0.0 off.
    pub obs_noise: f32,
    /// Prop density DR range (absolute kg/m³), drawn for props[0].
    pub prop_density_range: [f32; 2],
    /// Prop friction DR range (absolute), drawn for props[0].
    pub prop_friction_range: [f32; 2],
    /// 确定性扰动（诊断用；默认恒等）。见 [`PhysicsPerturbation`]。
    pub perturbation: PhysicsPerturbation,
    /// **初始状态的 ±1 ulp 扰动**（measurement 用，SSD-1 DT-2 / `flip_rate`）：
    /// 每个分量是「往哪个方向挪几个 ulp」，`[0, 0, 0]` = 恒等（默认）。
    /// 施加在 reset 把物体摆进世界的那一步，之后一切照常——用于回答
    /// 「结局对初始状态的 1 ulp 有多敏感」，不改任何判据。
    pub reset_ulp: [i32; 3],
    /// 动力学一致性残差探针（report-only）。`None` = 不接线（默认）。
    /// 接线后只累计 [`ProbeStats`]，**不改变**任何控制流/success/指纹。
    pub residual_probe: Option<ResidualProbe>,
    /// 探针阈值（默认取训练侧冻结值）。
    pub probe_thresholds: ProbeThresholds,
    /// 本集探针累计（reset 清零）。
    pub probe_stats: ProbeStats,
    /// 第五道检查（report-only）：PD 参数辨识累计器（`None` = 不接线，默认）。
    /// 接线后只读 `(prev_obs, action, next_obs, dt)`，不碰任何控制流/指纹；
    /// reset 时按机器人的 DoF 重建。
    pub pd_identify: Option<PdStats>,
    /// 名义步长（`dt` 是每集生效值，被 `perturbation.dt_scale` 缩放）。
    pub dt_nominal: f32,
    /// Solver knobs handed to L6 (part of the fingerprint).
    pub physics: PhysicsParams,
    /// Command-channel latency in whole ticks (deep-space scene
    /// pack; spec `control.latency_s` quantized via
    /// [`latency_ticks`]). 0 = no delay, the legacy path verbatim.
    /// While the queue fills, the arm holds home + gripper 0.
    pub latency_ticks: usize,
    /// FIFO of issued-but-not-yet-executed actions (latency queue;
    /// cleared on reset, never wall-clock driven).
    action_queue: VecDeque<Vec<f32>>,
    /// Where the task goal is (world frame; from the task's draws).
    pub goal: [f32; 3],
    world: World,
    sys: MultibodySystem,
    arm: Entity,
    /// Task-object entity (`scene.props[0]`).
    obj: Entity,
    /// Second prop entity (`scene.props[1]` — the stack base).
    obj1: Option<Entity>,
    /// All prop entities in `scene.props` order（M2 渲染全量 poses 用）。
    prop_ents: Vec<Entity>,
    rng: Lcg,
    steps: u64,
    was_holding: bool,
    /// `holding` seen on any step of this episode (push@v2).
    ever_holding: bool,
    /// Task-object centre last tick — the still-counter's speed source.
    prev_obj_pos: [f32; 3],
    /// Consecutive steps below `rest_speed` (@v2 rest criterion).
    obj_still_steps: u32,
    /// Where the task object spawned this episode (drawer origin).
    obj_start: [f32; 3],
    tick: u64,
    rand_note: String,
    /// 上一步的观测（探针打分要 `obs_t`；不接线时恒为空）。
    prev_obs: Vec<f32>,
    /// The (possibly randomized) robot this episode runs with —
    /// nominal `robot` is never mutated.
    robot_working: RobotSpec,
    /// The task implementation (rebuilt each reset from the registry).
    task_impl: Box<dyn Task>,
    /// Observation layout metadata (names/groups; the vector itself is
    /// unchanged in M0a).
    layout: ObsLayout,
    /// Action layout metadata.
    actions: ObsLayout,
    /// Top-down camera (feature `cam`): Some ⇒ frames captured at the
    /// the control rate (30 Hz under the 60 Hz loop).
    #[cfg(feature = "cam")]
    cam: Option<CameraView>,
    /// Spec cameras (M3-A): rendered through the pinhole pipeline at
    /// the control rate when the `cam` feature is on. Empty (the
    /// default) keeps the legacy `--cam` path byte-for-byte.
    pub spec_cameras: Vec<CameraSpec>,
    /// (tick, camera frame) of the open episode; drained by
    /// [`TableTopEnv::take_frames`] on export.
    frames: Vec<(u64, CameraFrame)>,
}

impl TableTopEnv {
    pub fn new() -> Self {
        Self::with(
            ArmDescription::default(),
            Scene3D::default(),
            1.0 / 60.0,
            700,
        )
    }

    pub fn with(desc: ArmDescription, scene: Scene3D, dt: f32, max_steps: u64) -> Self {
        Self::from_parts(
            RobotSpec::from(&desc),
            SceneGraph::from_scene3d(&scene),
            dt,
            max_steps,
        )
    }

    /// Spec-driven constructor (M0a): any [`RobotSpec`] + [`SceneGraph`].
    pub fn from_parts(robot: RobotSpec, scene: SceneGraph, dt: f32, max_steps: u64) -> Self {
        robot
            .validate()
            .unwrap_or_else(|e| panic!("TableTopEnv::from_parts：robot 非法：{e}"));
        scene
            .validate()
            .unwrap_or_else(|e| panic!("TableTopEnv::from_parts：scene 非法：{e}"));
        let layout = {
            let probe = make_task(TaskKind::PickPlace.id(), TaskParams::default())
                .expect("pick_place@v1 must build");
            ObsLayout::derive(&robot, probe.as_ref())
        };
        let actions = action_layout(&robot);
        Self {
            robot,
            scene,
            task: TaskKind::PickPlace,
            task_entry: None,
            task_params: TaskParams::default(),
            dt,
            max_steps,
            randomize: true,
            kp_jitter: 0.0,
            mass_jitter: 0.0,
            obs_noise: 0.0,
            prop_density_range: [240.0, 640.0],
            prop_friction_range: [0.5, 1.1],
            perturbation: PhysicsPerturbation::default(),
            reset_ulp: [0, 0, 0],
            residual_probe: None,
            probe_thresholds: ProbeThresholds::default(),
            probe_stats: ProbeStats::default(),
            pd_identify: None,
            dt_nominal: dt,
            physics: PhysicsParams::default(),
            latency_ticks: 0,
            action_queue: VecDeque::new(),
            goal: [0.0; 3],
            world: World::new(),
            sys: MultibodySystem::new(ArmDescription::default(), Scene3D::default()),
            arm: Entity {
                index: 0,
                generation: 0,
            },
            obj: Entity {
                index: 0,
                generation: 0,
            },
            obj1: None,
            prop_ents: Vec::new(),
            rng: Lcg::new(1),
            steps: 0,
            was_holding: false,
            ever_holding: false,
            prev_obj_pos: [0.0; 3],
            obj_still_steps: 0,
            obj_start: [0.0; 3],
            tick: 0,
            rand_note: String::new(),
            prev_obs: Vec::new(),
            robot_working: RobotSpec::from(&ArmDescription::default()),
            task_impl: Box::new(PickPlaceTask::new(TaskParams::default())),
            layout,
            actions,
            #[cfg(feature = "cam")]
            cam: None,
            spec_cameras: Vec::new(),
            frames: Vec::new(),
        }
    }

    /// Observation layout metadata (names/groups; M0a: vector unchanged).
    pub fn obs_layout(&self) -> &ObsLayout {
        &self.layout
    }

    /// Action layout metadata.
    pub fn action_layout(&self) -> &ObsLayout {
        &self.actions
    }

    /// The id the reset actually builds: the registry override when set
    /// (spec path), else the [`TaskKind`] alias's `@v1` (frozen path).
    fn active_task_id(&self) -> &'static str {
        match self.task_entry {
            Some(e) => e.id,
            None => self.task.id(),
        }
    }

    /// Override the task by registry id (M2 spec path): sets the entry
    /// (and the closest [`TaskKind`] alias for the frozen callers) and
    /// re-derives the obs/action layout metadata from a probe of the
    /// task. Errors name the legal ids (G-7 style).
    pub fn set_task_id(&mut self, id: &str) -> Result<(), String> {
        let entry = task_entry(id)?;
        let probe = (entry.make)(self.task_params);
        self.task_entry = Some(entry);
        self.task = entry.kind;
        self.layout = ObsLayout::derive(&self.robot, probe.as_ref());
        Ok(())
    }

    /// The active task's registry id (`pick_place@v1`).
    pub fn task_id(&self) -> &'static str {
        self.active_task_id()
    }

    /// 判据语义类别（SSD-1 SS-1）——`place` / `reach` / `pass-through`。
    /// 只读标注：报告与 trace 用它决定「这个 success 该怎么算数」，
    /// 不参与任何控制流。
    pub fn task_class(&self) -> TaskClass {
        self.task_impl.class()
    }

    /// 判据语义版本（`v1` 区域 / `v2` 松爪+静止）。
    pub fn success_criteria(&self) -> &'static str {
        self.task_impl.success_criteria()
    }

    /// The active task's natural-language instruction.
    pub fn task_phrase(&self) -> &'static str {
        match self.task_entry {
            Some(e) => e.phrase,
            None => self.task.phrase(),
        }
    }

    /// Per-joint action scale (rad per unit action) — the wrapper
    /// layers' passthrough (review U-10; was the hardcoded ×2.0).
    pub fn action_scale(&self) -> &[f32] {
        &self.robot.action_scale
    }

    /// Mount the top-down camera (feature `cam`).
    #[cfg(feature = "cam")]
    pub fn set_camera(&mut self, view: Option<CameraView>) {
        self.cam = view;
    }

    /// Mount the spec's calibrated cameras (M3-A). They render through
    /// the pinhole pipeline at the control rate — alongside, never
    /// instead of, the legacy `--cam` top view (that one is mounted
    /// separately via [`Self::set_camera`]).
    pub fn set_cameras(&mut self, cams: Vec<CameraSpec>) {
        self.spec_cameras = cams;
    }

    /// Drain the open episode's captured frames: `(tick, CameraFrame)`.
    /// The legacy top view arrives as `cam = "top"` (RGB only); spec
    /// cameras carry RGB and/or depth PNG bytes by name.
    pub fn take_frames(&mut self) -> Vec<(u64, CameraFrame)> {
        std::mem::take(&mut self.frames)
    }

    /// The resolved world-frame pose of one spec camera
    /// (`(pos, look_at, up)`): verbatim for `attach: "world"`, or the
    /// EE-frame offsets rotated by the telemetry quaternion for
    /// `attach: "ee"` — the per-tick extrinsics of a wrist camera.
    #[cfg(feature = "cam")]
    pub fn cam_axes(&self, cam: &CameraSpec) -> ([f32; 3], [f32; 3], [f32; 3]) {
        let p = cam.pinhole();
        match p.attach {
            CamAttach::World => (p.pos, p.look_at, p.up),
            CamAttach::Ee => {
                let tel = self
                    .world
                    .get::<JointTelemetry>(self.arm)
                    .cloned()
                    .unwrap_or_default();
                let rot = |v: [f32; 3]| quat_rotate(tel.ee_rot, v);
                let rel = |v: [f32; 3]| {
                    let r = rot(v);
                    [
                        tel.ee_pos[0] + r[0],
                        tel.ee_pos[1] + r[1],
                        tel.ee_pos[2] + r[2],
                    ]
                };
                (rel(p.pos), rel(p.look_at), rot(p.up))
            }
        }
    }

    /// The calibrated [`PinholeCam`] for one spec camera at the current
    /// tick (extrinsics resolved; validation already made failures
    /// impossible, the panic names the spec field otherwise).
    #[cfg(feature = "cam")]
    pub fn pinhole_for(&self, cam: &CameraSpec) -> PinholeCam {
        let p = cam.pinhole();
        let (pos, look, up) = self.cam_axes(cam);
        PinholeCam::from_look(
            pos,
            look,
            up,
            p.width,
            p.height,
            p.fx,
            p.fy,
            p.cx,
            p.cy,
            Distortion {
                k1: p.dist.k1,
                k2: p.dist.k2,
                p1: p.dist.p1,
                p2: p.dist.p2,
            },
            p.channels.rgb,
            p.channels.depth,
        )
        .unwrap_or_else(|e| panic!("scene.cameras（{}）：{e}（应已被 validate 拦下）", cam.name))
    }

    /// The world as the pinhole renderer sees it (M3-A): fixtures as
    /// boxes, props as oriented primitives, the arm skeleton as capsule
    /// segments between joint origins (ball links additionally as a
    /// sphere at pose · collider_offset), the gripper plates as two small
    /// balls, the goal as a ground disc. Flat colours double as the
    /// calibration targets (prop / arm / goal each have one exact RGB).
    #[cfg(feature = "cam")]
    pub fn scene_view(&self) -> SceneView {
        let mut prims = Vec::with_capacity(16 + self.prop_ents.len());
        let robot = &self.robot_working;
        for (i, f) in self.scene.fixtures.iter().enumerate() {
            let color = if i == 0 { [38, 42, 52] } else { [56, 68, 88] };
            prims.push(Prim::Cuboid {
                center: f.center,
                half: f.half,
                color,
            });
        }
        // the fixed base link (its box never moves)
        if let Some(l) = robot.links.first() {
            match l.shape {
                oriera_subsys::LinkShape::Box { half } => prims.push(Prim::Cuboid {
                    center: [
                        l.origin[0] + l.collider_offset[0],
                        l.origin[1] + l.collider_offset[1],
                        l.origin[2] + l.collider_offset[2],
                    ],
                    half,
                    color: [70, 76, 96],
                }),
                oriera_subsys::LinkShape::Ball { radius } => prims.push(Prim::Sphere {
                    center: [
                        l.origin[0] + l.collider_offset[0],
                        l.origin[1] + l.collider_offset[1],
                        l.origin[2] + l.collider_offset[2],
                    ],
                    r: radius,
                    color: [70, 76, 96],
                }),
                _ => prims.push(Prim::Cuboid {
                    center: [
                        l.origin[0] + l.collider_offset[0],
                        l.origin[1] + l.collider_offset[1],
                        l.origin[2] + l.collider_offset[2],
                    ],
                    half: [0.03; 3],
                    color: [70, 76, 96],
                }),
            }
        }
        // arm skeleton: capsules between consecutive chain points,
        // radius read off the link geometry the segment belongs to
        let pts = self.sys.chain_points();
        for (k, w) in pts.windows(2).enumerate() {
            let radius = robot
                .joints
                .get(k + 1)
                .and_then(|j| robot.links.get(j.child_link))
                .map(|l| link_radius(&l.shape))
                .unwrap_or(0.012);
            prims.push(Prim::Capsule {
                a: w[0],
                b: w[1],
                radius,
                color: [91, 141, 239],
            });
        }
        // ball links rendered as spheres at pose · collider_offset (the
        // capsule skeleton still runs through them for continuity)
        for (i, l) in robot.links.iter().enumerate().skip(1) {
            if let oriera_subsys::LinkShape::Ball { radius } = l.shape {
                if let Some((pos, rot)) = self.sys.link_pose(i) {
                    let off = quat_rotate(rot, l.collider_offset);
                    prims.push(Prim::Sphere {
                        center: [pos[0] + off[0], pos[1] + off[1], pos[2] + off[2]],
                        r: radius,
                        color: [91, 141, 239],
                    });
                }
            }
        }
        // gripper plates as two small balls (plate centres from the sys)
        if let Some([a, b]) = self.sys.plate_positions() {
            for p in [a, b] {
                prims.push(Prim::Sphere {
                    center: p,
                    r: 0.006,
                    color: [210, 214, 224],
                });
            }
        }
        // props (pos + quaternion from the world; shapes from the spec)
        for (i, prop) in self.scene.props.iter().enumerate() {
            let Some(pose) = self.prop_pose(i) else {
                continue;
            };
            match prop.shape {
                PropShape::Cuboid { half } => prims.push(Prim::BoxQ {
                    center: pose.pos,
                    rot: pose.rot,
                    half,
                    color: [255, 206, 110],
                }),
                PropShape::Cylinder { half_h, radius } => prims.push(Prim::Cylinder {
                    center: pose.pos,
                    rot: pose.rot,
                    half_h,
                    radius,
                    color: [255, 206, 110],
                }),
                PropShape::Sphere { r } => prims.push(Prim::Sphere {
                    center: pose.pos,
                    r,
                    color: [255, 206, 110],
                }),
            }
        }
        // the goal marker: a disc on the static surface beneath the goal
        // (`goal_marker`, P2-R — a mid-air goal such as stack's "A on
        // top of B" no longer floats a disc over the base and hides it),
        // a hair above that surface so the z-buffer keeps it over the
        // slab; surface goals (pick/place) keep their exact old bytes
        let gm = self.goal_marker();
        prims.push(Prim::Disc {
            center: [gm[0], gm[1] + 0.002, gm[2]],
            radius: 0.045,
            color: [64, 200, 132],
        });
        // the calibration beacon (U-5): an unlit LED-like marker on the
        // gripper tip — the reprojection gate's exact-colour target
        // (everything else in the frame is flat-shaded, angle-dependent)
        if let Some(tip) = pts.last() {
            prims.push(Prim::Beacon {
                center: *tip,
                r: 0.008,
                color: [91, 141, 239],
            });
        }
        SceneView { prims }
    }

    /// Render every spec camera at the current tick (raw buffers — the
    /// PNG encoding happens in the capture path; the calibration probe
    /// consumes the raw pixels directly).
    #[cfg(feature = "cam")]
    pub fn render_cameras(&self) -> Vec<CameraShot> {
        let view = self.scene_view();
        self.spec_cameras
            .iter()
            .map(|c| {
                let pin = self.pinhole_for(c);
                let frame = render_pinhole(&pin, &view);
                CameraShot {
                    cam: c.name.clone(),
                    w: pin.width,
                    h: pin.height,
                    rgb: frame.rgb,
                    depth: frame.depth,
                    pinhole: pin,
                }
            })
            .collect()
    }

    /// Encode one spec-camera shot into the export frame (`cam`, RGB
    /// PNG, depth PNG) — the per-tick capture path.
    #[cfg(feature = "cam")]
    fn spec_camera_frame(&self, shot: &CameraShot) -> Result<CameraFrame, String> {
        let rgb_png = match &shot.rgb {
            Some(buf) => Some(encode_png(buf, shot.w, shot.h)?),
            None => None,
        };
        let depth_png = match &shot.depth {
            Some(buf) => Some(encode_depth_png(buf, shot.w, shot.h)?),
            None => None,
        };
        Ok(CameraFrame {
            cam: shot.cam.clone(),
            rgb_png,
            depth_png,
        })
    }

    /// The randomization receipt of the current/last reset.
    pub fn randomization_receipt(&self) -> &str {
        &self.rand_note
    }

    fn observe(&mut self) -> Vec<f32> {
        let tel = self
            .world
            .get::<JointTelemetry>(self.arm)
            .cloned()
            .unwrap_or_default();
        let obj = self
            .world
            .get::<Pose3>(self.obj)
            .copied()
            .unwrap_or_default();
        let ee = tel.ee_pos;
        let gripper = self
            .world
            .get::<JointTargets>(self.arm)
            .map(|t| t.gripper)
            .unwrap_or(0.0);
        let mut obs = Vec::with_capacity(self.layout.total);
        obs.extend_from_slice(&tel.angles);
        obs.extend_from_slice(&tel.velocities);
        obs.push(gripper);
        obs.extend_from_slice(&ee);
        let s = StepState {
            ee,
            obj_pos: obj.pos,
            goal: self.goal,
            holding: tel.holding,
            was_holding: self.was_holding,
            d_ee_obj: 0.0,
            d_obj_goal: 0.0,
            ..StepState::default()
        };
        obs.extend(self.task_impl.obs_extra(&s));
        // Observation corruption (IsaacLab `enable_corruption`): uniform
        // additive noise on the float channels, drawn from the episode
        // rng — same seed ⇒ same noise sequence. The holding flag stays
        // clean by name, not by count (take(20) used to corrupt it —
        // caught in the 20-role review); the index is a layout lookup.
        let holding_idx = self.layout.index_of("holding").unwrap_or(usize::MAX);
        if self.obs_noise > 0.0 {
            for (i, v) in obs.iter_mut().enumerate() {
                if i == holding_idx {
                    continue;
                }
                *v += self.rng.next_f32(-self.obs_noise, self.obs_noise);
            }
        }
        obs
    }

    fn ctx(&self) -> FrameCtx<'static> {
        FrameCtx {
            frame: oriera_common::FrameIndex(self.tick),
            dt: self.dt,
            now: oriera_common::Timestamp(0),
            grants: oriera_common::Grants::EMPTY,
            rng: None,
        }
    }

    /// The legacy top-down `--cam` frame of the current state as raw RGB
    /// (`view.w × view.h`, row-major) — exactly the pixels the capture
    /// path encodes into the `top` track, exposed like
    /// [`Self::render_cameras`] so probes and tests can read the camera
    /// track without a PNG decoder.
    #[cfg(feature = "cam")]
    pub fn render_top(&self, view: &CameraView) -> Vec<u8> {
        self.top_rgb(view, self.cube_pos())
    }

    /// The legacy bench — two slabs (ground + table) and one default
    /// cube — is the only scene the M0a top view fully describes; it
    /// keeps the byte-frozen `capture_png` path.
    #[cfg(feature = "cam")]
    fn top_is_legacy(&self) -> bool {
        self.scene.fixtures.len() <= 2
            && self.scene.props.len() <= 1
            && self
                .scene
                .props
                .first()
                .map(|p| p.shape)
                .unwrap_or_default()
                == PropShape::default()
    }

    /// One top-down frame as raw RGB. The legacy bench renders through
    /// the untouched `render_top_down`; any other scene pushes the
    /// legacy cube marker off-screen and completes the picture (P2-R:
    /// the M0a view drew only the table and `props[0]` — stack's base B,
    /// the bin's walls and the drawer cabinet were missing from the
    /// camera track): furniture `fixtures[2..]` *under* the goal/arm
    /// ([`stamp_fixtures_under`]), the clutter `props[1..]` at their live
    /// poses, and `props[0]` last with its true footprint — circle for
    /// cylinder/sphere (G-3: 改一字段看得出). Integer math, deterministic.
    #[cfg(feature = "cam")]
    fn top_rgb(&self, view: &CameraView, obj: [f32; 3]) -> Vec<u8> {
        let chain = self.sys.chain_points();
        let scene = self.scene.to_scene3d();
        if self.top_is_legacy() {
            return render_top_down(view, &scene, &chain, obj, self.goal);
        }
        let off = [
            view.center[0] - view.extent[0] * 8.0,
            0.0,
            view.center[1] - view.extent[1] * 8.0,
        ];
        let mut rgb = render_top_down(view, &scene, &chain, off, self.goal);
        // the table top `render_top_down` painted (its own fallback slab
        // when the scene has none)
        let table_top = scene.table.map_or(0.5, |(c, h)| c[1] + h[1]);
        let furniture: Vec<([f32; 3], [f32; 3])> = self
            .scene
            .fixtures
            .iter()
            .skip(2)
            .map(|f| (f.center, f.half))
            .collect();
        stamp_fixtures_under(view, &mut rgb, table_top, &furniture);
        for (i, prop) in self.scene.props.iter().enumerate().skip(1) {
            if let Some(pose) = self.prop_pose(i) {
                stamp_prop(view, &mut rgb, pose.pos, prop.shape);
            }
        }
        let shape = self
            .scene
            .props
            .first()
            .map(|p| p.shape)
            .unwrap_or_default();
        stamp_prop(view, &mut rgb, obj, shape);
        rgb
    }

    /// One top-down frame as PNG bytes (the `top` track). The legacy
    /// bench rides the untouched `capture_png` path (byte-stable frames);
    /// everything else encodes [`Self::top_rgb`].
    #[cfg(feature = "cam")]
    fn frame_png(&self, view: &CameraView, obj: [f32; 3]) -> Result<Vec<u8>, String> {
        if self.top_is_legacy() {
            let chain = self.sys.chain_points();
            return capture_png(view, &self.scene.to_scene3d(), &chain, obj, self.goal);
        }
        encode_png(&self.top_rgb(view, obj), view.w, view.h)
    }
}

impl Default for TableTopEnv {
    fn default() -> Self {
        Self::new()
    }
}

impl EmbodiedEnv for TableTopEnv {
    fn spec(&self) -> EnvSpec {
        EnvSpec {
            name: match self.task_entry {
                Some(e) => e.env_name,
                None => self.task.env_name(),
            },
            fps: (1.0 / self.dt).round(),
            obs_dim: self.layout.total,
            action_dim: self.actions.total,
            max_steps: self.max_steps,
        }
    }

    fn obs_names(&self) -> Vec<String> {
        self.layout.flat_names()
    }

    fn action_names(&self) -> Vec<String> {
        self.actions.flat_names()
    }

    fn reset(&mut self, seed: u64) -> Vec<f32> {
        self.rng = Lcg::new(seed ^ 0x5eed_00c0_ffee_0001);
        let _ = &mut self.rng; // draw order: obj first, then goal
        self.steps = 0;
        self.tick = 0;
        self.was_holding = false;
        self.ever_holding = false;
        self.obj_still_steps = 0;
        self.frames.clear();
        self.task_impl = make_task(self.active_task_id(), self.task_params)
            .unwrap_or_else(|e| panic!("reset：{e}"));

        // Placements live INSIDE the tip-down workspace of the small
        // bench arm (horizontal reach ≈ 0.30 m from the base axis with
        // the wrist aimed straight down) — goals outside it are not
        // just hard, they are unreachable, and the task must stay
        // solvable for every seed. The ranges themselves now come from
        // the SceneGraph spec (default = the legacy OBJ_RANGE).
        let mut placements = self.task_impl.reset(&mut self.rng, &self.scene);

        // Reset-mode physics randomization (IsaacLab EventTerm): cube
        // density/friction jitter — the two knobs sim2real reviewers
        // look for first. Draws recorded in the receipt.
        let (density, friction) = if self.randomize {
            (
                self.rng
                    .next_f32(self.prop_density_range[0], self.prop_density_range[1]),
                self.rng
                    .next_f32(self.prop_friction_range[0], self.prop_friction_range[1]),
            )
        } else {
            (
                self.scene.props[0].phys.density,
                self.scene.props[0].phys.friction,
            )
        };
        // Arm-side DR: motor gains ±kp_jitter, link mass ±mass_jitter
        // (IsaacLab EventTerm spirit — the policy must not overfit the
        // nominal servo tuning). Draws recorded in the receipt.
        let mut robot = self.robot.clone();
        let mut dr_note = String::new();
        if self.randomize && self.kp_jitter > 0.0 {
            let g = 1.0 - self.kp_jitter + 2.0 * self.kp_jitter * self.rng.next_f32(0.0, 1.0);
            for j in &mut robot.joints {
                j.kp *= g;
                j.kd *= g;
            }
            dr_note.push_str(&format!(" gain_x{g:.3}"));
        }
        if self.randomize && self.mass_jitter > 0.0 {
            let g = 1.0 - self.mass_jitter + 2.0 * self.mass_jitter * self.rng.next_f32(0.0, 1.0);
            robot.mass_scale *= g;
            dr_note.push_str(&format!(" mass_x{g:.3}"));
        }
        // ── 确定性扰动（诊断用；恒等时整段是 no-op）──────────────
        // 施加顺序：DR 之后。两个轴都乘/加在同一个量上，因此
        // "DR + 扰动" 可叠加，而"只有扰动"就是 DR 关掉的情形。
        let p = self.perturbation;
        if !p.is_identity() {
            robot.mass_scale *= p.mass_scale;
            dr_note.push_str(&p.note());
        }
        let friction = (friction + p.friction_delta).max(0.0);
        let density = density * p.density_scale;
        self.dt = self.dt_nominal * p.dt_scale;
        self.probe_stats = ProbeStats::default();
        if self.pd_identify.is_some() {
            self.pd_identify = Some(PdStats::new(robot.dof()));
        }
        self.robot_working = robot;
        // Receipt v2: obs-noise profile appended so downstream consumers
        // can distinguish channel semantics (v2 = noise on all float
        // channels EXCEPT the holding flag; v1 datasets noised it by
        // accident).
        let noise_tag = if self.obs_noise > 0.0 {
            format!(" obsnoise=v2/±{}", self.obs_noise)
        } else {
            String::new()
        };
        let obj_name = &self.scene.props[0].name;
        self.rand_note = format!(
            "{obj_name}_density={density:.0}kg/m3 {obj_name}_friction={friction:.2}{dr_note}{noise_tag} {}",
            if self.randomize {
                "profile=default"
            } else {
                "profile=off"
            }
        );
        // Phase 2: the task enforces its placement constraints (the DR
        // draws above sit between the phases — draw order is receipt).
        self.task_impl
            .finalize(&mut self.rng, &self.scene, &mut placements);
        self.goal = placements.goal;

        self.action_queue.clear();
        self.world = World::new();
        // Deep-space scene pack: spec `physics.gravity` (Moon 1.62 /
        // Mars 3.71); absent ⇒ the legacy Earth default, verbatim.
        self.world
            .insert_resource(Gravity(self.physics.gravity.unwrap_or(9.8)));
        self.world.insert_resource(TimeScale(1.0));
        self.arm = self.world.spawn();
        self.world.insert(
            self.arm,
            JointTargets {
                angles: self.robot.home.clone(),
                gripper: 0.0,
            },
        );
        self.world.insert(self.arm, JointTelemetry::default());
        self.prop_ents.clear();
        for (i, prop) in self.scene.props.iter().enumerate() {
            let e = self.world.spawn();
            let mut pos = placements.props[i];
            if i == 0 && self.reset_ulp != [0, 0, 0] {
                pos = nudge_ulp(pos, self.reset_ulp);
            }
            self.world.insert(
                e,
                Pose3 {
                    pos,
                    ..Default::default()
                },
            );
            self.world.insert(e, SimObject);
            // props[0] (the task object) carries the DR draw; scene
            // clutter keeps its nominal physics.
            let pp = if i == 0 {
                PropPhys { density, friction }
            } else {
                prop.phys
            };
            self.world.insert(e, pp);
            self.world.insert(e, prop.shape);
            // P2-W6B: a slide prop spawns on its prismatic rail — the
            // backend reads this component during body reconciliation
            // and joints the panel to a static anchor at the spawn pose.
            if let Some(slide) = prop.slide {
                self.world.insert(e, slide);
            }
            if i == 0 {
                self.obj = e;
                self.obj_start = placements.props[i];
            } else if i == 1 {
                self.obj1 = Some(e);
            }
            self.prop_ents.push(e);
        }
        self.world.insert_resource(self.physics);
        self.sys = MultibodySystem::from_robot_fixtures(
            self.robot_working.clone(),
            &self.scene.to_fixture_slabs(),
        )
        .unwrap_or_else(|e| panic!("reset：robot 构建失败：{e}"));

        // Settle: let the cube land and the chain stabilize, so every
        // episode starts from the same resting posture.
        for _ in 0..SETTLE_TICKS {
            self.sys.run(&self.ctx(), &mut self.world);
            self.tick += 1;
        }
        self.prev_obj_pos = self.cube_pos();
        let obs0 = self.observe();
        // 探针的 `obs_t` 基线（不接线时也留一份，成本只有 21 个 f32）。
        self.prev_obs = obs0.clone();
        obs0
    }

    fn step(&mut self, action: &[f32]) -> StepOutcome {
        // NaN/Inf 拒绝（np.clip(NaN)=NaN 只靠包装层是假的——Rust 侧是
        // 最后防线；NN 策略发散时输出非有限值是真实场景）。
        if action.iter().any(|a| !a.is_finite()) {
            return StepOutcome {
                obs: self.observe(),
                reward: 0.0,
                terminated: false,
                truncated: false,
                success: false,
            };
        }
        // Command-channel latency (deep-space scene pack): the issued
        // action enters a FIFO and executes `latency_ticks` later;
        // until the queue fills the arm holds home + gripper 0.
        // latency_ticks == 0 ⇒ execute verbatim (legacy path).
        let executed: Vec<f32> = if self.latency_ticks == 0 {
            action.to_vec()
        } else {
            self.action_queue.push_back(action.to_vec());
            if self.action_queue.len() > self.latency_ticks {
                self.action_queue.pop_front().unwrap_or_default()
            } else {
                Vec::new()
            }
        };
        let mut angles: Vec<f32> = self.robot.home.clone();
        for (i, a) in angles.iter_mut().enumerate() {
            *a = executed.get(i).copied().unwrap_or(*a);
        }
        let gripper = executed
            .get(self.robot.dof())
            .copied()
            .unwrap_or(0.0)
            .clamp(0.0, 1.0);
        if let Some(t) = self.world.get_mut::<JointTargets>(self.arm) {
            t.angles = angles;
            t.gripper = gripper;
        }
        // Top-down camera at the control rate — frame t shows state_t,
        // the same state obs row t describes; one capture per step ⇒
        // frame count == row count by construction (the off-by-one of
        // the previous placement is gone). Spec cameras (M3-A) capture
        // the same state through the pinhole pipeline, after the
        // legacy view so its bytes never move.
        #[cfg(feature = "cam")]
        {
            if let Some(view) = &self.cam {
                let obj_now = self
                    .world
                    .get::<Pose3>(self.obj)
                    .copied()
                    .unwrap_or_default();
                if let Ok(png) = self.frame_png(view, obj_now.pos) {
                    self.frames.push((
                        self.tick,
                        CameraFrame {
                            cam: "top".into(),
                            rgb_png: Some(png),
                            depth_png: None,
                        },
                    ));
                }
            }
            if !self.spec_cameras.is_empty() {
                for shot in self.render_cameras() {
                    if let Ok(frame) = self.spec_camera_frame(&shot) {
                        self.frames.push((self.tick, frame));
                    }
                }
            }
        }

        self.sys.run(&self.ctx(), &mut self.world);
        self.tick += 1;
        self.steps += 1;

        let tel = self
            .world
            .get::<JointTelemetry>(self.arm)
            .cloned()
            .unwrap_or_default();
        let obj = self
            .world
            .get::<Pose3>(self.obj)
            .copied()
            .unwrap_or_default();
        let ee = tel.ee_pos;
        let d_ee_obj = ((obj.pos[0] - ee[0]).powi(2)
            + (obj.pos[1] - ee[1]).powi(2)
            + (obj.pos[2] - ee[2]).powi(2))
        .sqrt();
        let d_obj_goal = ((obj.pos[0] - self.goal[0]).powi(2)
            + (obj.pos[1] - self.goal[1]).powi(2)
            + (obj.pos[2] - self.goal[2]).powi(2))
        .sqrt();

        // @v2 still-counter: consecutive ticks the task object stayed
        // quasi-static (centre speed < rest_speed). One moved tick
        // resets it — "dropped it and it kept rolling" never counts.
        let speed = ((obj.pos[0] - self.prev_obj_pos[0]).powi(2)
            + (obj.pos[1] - self.prev_obj_pos[1]).powi(2)
            + (obj.pos[2] - self.prev_obj_pos[2]).powi(2))
        .sqrt()
            / self.dt.max(1e-6);
        if speed < self.task_params.rest_speed {
            self.obj_still_steps += 1;
        } else {
            self.obj_still_steps = 0;
        }
        self.prev_obj_pos = obj.pos;
        if tel.holding {
            self.ever_holding = true;
        }
        let prop1 = self
            .obj1
            .and_then(|e| self.world.get::<Pose3>(e))
            .map(|p| p.pos)
            .unwrap_or([0.0; 3]);
        let gripper_cmd = self
            .world
            .get::<JointTargets>(self.arm)
            .map(|t| t.gripper)
            .unwrap_or(0.0);

        let s = StepState {
            ee,
            obj_pos: obj.pos,
            goal: self.goal,
            holding: tel.holding,
            was_holding: self.was_holding,
            d_ee_obj,
            d_obj_goal,
            gripper: gripper_cmd,
            still_steps: self.obj_still_steps,
            ever_holding: self.ever_holding,
            prop1_pos: prop1,
            obj_start: self.obj_start,
        };
        // Dense shaping (IsaacLab/ManiSkill tradition), per task; the
        // success bonus rides inside the reward (task trait).
        let reward = self.task_impl.reward(&s);
        let success = self.task_impl.success(&s);
        self.was_holding = tel.holding;
        // `terminate_on_success` (TaskParams, @v2 protocol slot): true =
        // the legacy terminate-on-first-success; false = run to the
        // time limit, the caller reports success_once / success_at_end.
        let terminated = success && self.task_params.terminate_on_success;
        let truncated = !terminated && self.steps >= self.max_steps;

        let obs_now = self.observe();
        // ── 第四道检查（report-only）────────────────────────────
        // 只读：拿这条真实转移 `(prev_obs, action, obs_now)` 打分并累计。
        // 不碰 reward / success / terminated / 指纹，也不 reject 动作。
        if self.prev_obs.len() == obs_now.len() && self.residual_probe.is_some() {
            // 先过声明域：模式切换 / 弹道不计分（观测不含接触力与物体
            // 速度/姿态，那两类转移在原理上不可由 obs 决定）。
            let flip = match (
                self.prev_obs.get(PROBE_HOLDING_IDX),
                obs_now.get(PROBE_HOLDING_IDX),
            ) {
                (Some(a), Some(b)) => (a - b).abs() > 0.5,
                _ => false,
            };
            let (h_prev, h_now) = (
                self.prev_obs.get(PROBE_HEIGHT_IDX).copied().unwrap_or(1.0),
                obs_now.get(PROBE_HEIGHT_IDX).copied().unwrap_or(1.0),
            );
            let ballistic = (h_prev - h_now).abs() > PROBE_BALLISTIC_DH
                || h_prev.min(h_now) < PROBE_TABLE_MIN_H;
            if flip {
                self.probe_stats.mode_switch += 1;
            } else if ballistic {
                self.probe_stats.ballistic += 1;
            } else {
                let score = self
                    .residual_probe
                    .as_ref()
                    .and_then(|p| p.score(&self.prev_obs, action, &obs_now));
                if let Some(sc) = score {
                    let step_no = self.steps.saturating_sub(1);
                    self.probe_stats.push(step_no, sc, &self.probe_thresholds);
                }
            }
        }
        // ── 第五道检查（report-only）────────────────────────────
        // 只读累计 `(prev_obs, action, obs_now, dt)` 的正规方程；
        // 不碰 reward / success / terminated / 指纹。
        if self.prev_obs.len() == obs_now.len() {
            if let Some(st) = self.pd_identify.as_mut() {
                st.push_transition(&self.prev_obs, action, &obs_now, self.dt);
            }
        }
        self.prev_obs = obs_now.clone();

        StepOutcome {
            obs: obs_now,
            reward,
            terminated,
            truncated,
            success,
        }
    }

    fn fingerprint(&self) -> u64 {
        // 完整实验身份：sim 状态 + 臂参数（sim-engine review 补全）
        self.sys.fingerprint(&self.world)
    }
}

impl TableTopEnv {
    /// Current cube pose (introspection for baselines and tests).
    pub fn cube_pos(&self) -> [f32; 3] {
        self.world
            .get::<Pose3>(self.obj)
            .map(|p| p.pos)
            .unwrap_or([0.0; 3])
    }

    /// The task goal (introspection).
    pub fn goal(&self) -> [f32; 3] {
        self.goal
    }

    /// 这一集在「还没执行任何动作」的那一帧就已经算解完了吗——**退化滤器的物理
    /// 判据**（课程集口径）。
    ///
    /// 按任务类别分派，两族都只读 reset 后那一帧、都不看步数：
    ///
    /// - `place` 族：问「方块出生即在目标区内」，公式与 `tasks::obj_in_zone` 相同
    ///   （3D 中心距 `< goal_xz_tol` 且高度在 `goal_y_min..goal_y_max` 带内）。
    ///   **不能**直接问 `success()`：`@v2` 的成功还要求松爪 + 静止窗，而 reset
    ///   帧夹爪是闭合的，问 `success()` 会永远为假，等于把滤器关掉。
    /// - 其余类别（`reach` / `pass-through`）：它们的判据本来就是瞬时量
    ///   （`d_ee_obj < reach_radius`），reset 帧就能判，直接问 `success()`。
    ///   这里曾一律套用 place 的公式，`reach` 的立方体出生带与「目标区」重叠，
    ///   一集都留不下、退化重抽 300 次打满——类别混用会把滤器变成一个死循环。
    ///
    /// 为什么不用步数：`step < 5` 与判据版本耦合——`@v2` 最早也要等静止窗
    /// 满（spawn-in-goal 的种子它到 step 19 才成立），同一个种子在 `@v1`
    /// 下被剔除、在 `@v2` 下被当成功收下，课程集会静默换集。
    pub fn spawn_in_goal_zone(&self) -> bool {
        match self.task_impl.class() {
            TaskClass::Place => {
                let p = &self.task_params;
                let o = self.cube_pos();
                let d = ((o[0] - self.goal[0]).powi(2)
                    + (o[1] - self.goal[1]).powi(2)
                    + (o[2] - self.goal[2]).powi(2))
                .sqrt();
                d < p.goal_xz_tol && o[1] > p.goal_y_min && o[1] < p.goal_y_max
            }
            // 瞬时判据（reach / pass-through）：reset 帧就是它要判的那一帧。
            // 这里只读世界状态，不推进物理、不改计数器。
            _ => {
                let ee = self.ee_pos();
                let obj = self.cube_pos();
                let dist = |a: [f32; 3], b: [f32; 3]| {
                    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
                };
                let prop1 = self
                    .obj1
                    .and_then(|e| self.world.get::<Pose3>(e))
                    .map(|p| p.pos)
                    .unwrap_or([0.0; 3]);
                let s = StepState {
                    ee,
                    obj_pos: obj,
                    goal: self.goal,
                    holding: self.holding(),
                    was_holding: self.was_holding,
                    d_ee_obj: dist(ee, obj),
                    d_obj_goal: dist(obj, self.goal),
                    gripper: self.gripper_target(),
                    still_steps: self.obj_still_steps,
                    ever_holding: self.ever_holding,
                    prop1_pos: prop1,
                    obj_start: self.obj_start,
                };
                self.task_impl.success(&s)
            }
        }
    }

    /// Whether the gripper currently holds the cube.
    pub fn holding(&self) -> bool {
        self.was_holding
    }

    /// Gripper *command* (the joint target, not the measured opening) — the
    /// exact scalar `StepState::gripper` that `@v2`'s `released_and_resting`
    /// compares against `release_below`. Read-only telemetry for the offline
    /// success re-computation (`scripts/recompute_success.py`).
    pub fn gripper_target(&self) -> f32 {
        self.world
            .get::<JointTargets>(self.arm)
            .map(|t| t.gripper)
            .unwrap_or(0.0)
    }

    /// The `@v2` still counter as the env sees it (consecutive ticks with
    /// centre speed < `rest_speed`, one moving tick resets to 0). Exposed so
    /// the offline re-computation can be checked against the live counter.
    pub fn obj_still_steps(&self) -> u32 {
        self.obj_still_steps
    }

    /// Position of `scene.props[1]` (the stack base) — introspection for
    /// baselines and tests; zero without a second prop.
    pub fn prop1_pos(&self) -> [f32; 3] {
        self.obj1
            .and_then(|e| self.world.get::<Pose3>(e))
            .map(|p| p.pos)
            .unwrap_or([0.0; 3])
    }

    /// Per-plate normal force (N) on the task object (props[0]) —
    /// introspection probe (P2-Wave-3B, read-only telemetry; the
    /// dynamics never read it). `[0, 0]` without a gripper or contact.
    pub fn plate_forces_on_cube(&self) -> [f32; 2] {
        self.sys.plate_force_on(self.obj)
    }

    /// Plate world centres `(left, right)` and the live gap (m) —
    /// introspection probe (P2-Wave-3B, read-only telemetry).
    pub fn debug_plate_state(&self) -> ([f32; 3], [f32; 3], f32) {
        self.sys.debug_plate_state()
    }

    /// `(plate↔cube contact pairs on left/right, cube body is_sleeping,
    /// plate collider world translations)` — introspection probe
    /// (P2-Wave-3B, read-only).
    pub fn debug_plate_cube_contact(&self) -> (usize, usize, bool, [[f32; 3]; 2]) {
        self.sys.debug_plate_prop_contact(self.obj)
    }

    /// `(plate↔cube manifold points, max |impulse|, min point dist,
    /// active points)` — introspection probe (P2-Wave-3B, read-only).
    pub fn debug_plate_cube_manifolds(&self) -> (usize, f32, f32, usize) {
        self.sys.debug_plate_prop_manifolds(self.obj)
    }

    /// 姿态快照（M2 渲染全量 props 用；rot 自 WPA 起公开）。
    pub fn prop_pose(&self, i: usize) -> Option<Pose3> {
        self.prop_ents
            .get(i)
            .and_then(|e| self.world.get::<Pose3>(*e))
            .copied()
    }

    /// 场景 prop 总数（含任务对象）。
    pub fn prop_count(&self) -> usize {
        self.prop_ents.len()
    }

    /// Where renderers put the goal marker (P2-R): the goal's XZ on the
    /// static surface beneath it. A goal that already sits on a surface
    /// (pick/place: `goal.y` = the table/ground top) comes back verbatim;
    /// a mid-air goal — stack's "A's centre on top of B", the drawer's
    /// handle centre — drops onto the highest fixture top under it, so
    /// the marker is a floor decal that never hides a prop (the pinhole
    /// disc used to float 2.7 cm above stack's base B and cover it). One
    /// function for every entry: the pinhole disc (`scene_view`) and the
    /// wasm `poses().goal_marker` the browser ring reads. Pure read — no
    /// physics, no fingerprint input.
    pub fn goal_marker(&self) -> [f32; 3] {
        const EPS: f32 = 1e-3;
        let g = self.goal;
        let support = self
            .scene
            .fixtures
            .iter()
            .filter(|f| {
                (g[0] - f.center[0]).abs() <= f.half[0] && (g[2] - f.center[2]).abs() <= f.half[2]
            })
            .map(|f| f.center[1] + f.half[1])
            .filter(|top| *top <= g[1] + EPS)
            .fold(None, |best: Option<f32>, top| {
                Some(best.map_or(top, |b| b.max(top)))
            });
        match support {
            Some(top) if g[1] - top > EPS => [g[0], top, g[2]],
            _ => g,
        }
    }

    /// End-effector position (introspection for the reach baselines).
    pub fn ee_pos(&self) -> [f32; 3] {
        self.world
            .get::<JointTelemetry>(self.arm)
            .map(|t| t.ee_pos)
            .unwrap_or([0.0; 3])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embodied_env::OBS_NAMES;

    fn wiggle_policy(step: u64) -> Vec<f32> {
        // A deterministic placeholder policy: slow sinusoidal joint
        // wiggle, gripper pulsing every 40 ticks.
        let a = (step as f32 * 0.05).sin() * 0.3;
        let b = (step as f32 * 0.03).sin() * 0.4;
        vec![
            a,
            0.5 + b,
            -0.8 - a,
            0.2,
            if step.is_multiple_of(40) { 0.0 } else { 1.0 },
        ]
    }

    // ── 第四道检查（report-only）的接线纪律 ──────────────────────

    /// 探针接线后**不得**改变任何控制流：同一 seed 同样动作，
    /// 关/开探针两次 rollout 的每步 obs、reward、success、terminated
    /// 与最终指纹必须逐位相同；探针只多出 `probe_stats`。
    #[test]
    fn residual_probe_is_report_only() {
        let mut plain = env_with_task(TaskKind::PickPlace);
        let mut probed = env_with_task(TaskKind::PickPlace);
        probed.residual_probe = Some(
            ResidualProbe::parse(crate::embodied_env::RESIDUAL_PROBE_BLOB).expect("内嵌探针可解析"),
        );
        let o1 = plain.reset(7);
        let o2 = probed.reset(7);
        assert_eq!(o1, o2, "reset 的观测不该被探针影响");
        for step in 0..60u64 {
            let a = wiggle_policy(step);
            let r1 = plain.step(&a);
            let r2 = probed.step(&a);
            assert_eq!(r1.obs, r2.obs, "step {step}: obs 变了");
            assert_eq!(r1.reward, r2.reward, "step {step}: reward 变了");
            assert_eq!(r1.success, r2.success, "step {step}: success 变了");
            assert_eq!(r1.terminated, r2.terminated, "step {step}: terminated 变了");
            assert_eq!(r1.truncated, r2.truncated, "step {step}: truncated 变了");
        }
        assert_eq!(plain.fingerprint(), probed.fingerprint(), "指纹必须一致");
        assert_eq!(probed.probe_stats.scored, 60, "每步一条读数");
        assert_eq!(plain.probe_stats.scored, 0, "不接线 ⇒ 不评分");
        assert!(probed.probe_stats.mean_rms() > 0.0);
    }

    /// 第五道检查（PD 辨识）同样 report-only：开/关两次 rollout 的每步
    /// obs/reward/success/指纹逐位相同；开时每步累计一条转移。
    #[test]
    fn pd_identify_is_report_only() {
        let mut plain = env_with_task(TaskKind::PickPlace);
        let mut tracked = env_with_task(TaskKind::PickPlace);
        tracked.pd_identify = Some(PdStats::new(tracked.robot.dof()));
        let o1 = plain.reset(7);
        let o2 = tracked.reset(7);
        assert_eq!(o1, o2, "reset 的观测不该被 PD 辨识影响");
        for step in 0..60u64 {
            let a = wiggle_policy(step);
            let r1 = plain.step(&a);
            let r2 = tracked.step(&a);
            assert_eq!(r1.obs, r2.obs, "step {step}: obs 变了");
            assert_eq!(r1.reward, r2.reward, "step {step}: reward 变了");
            assert_eq!(r1.success, r2.success, "step {step}: success 变了");
            assert_eq!(r1.terminated, r2.terminated, "step {step}: terminated 变了");
            assert_eq!(r1.truncated, r2.truncated, "step {step}: truncated 变了");
        }
        assert_eq!(plain.fingerprint(), tracked.fingerprint(), "指纹必须一致");
        assert!(plain.pd_identify.is_none());
        let rep = tracked.pd_identify.as_ref().unwrap().report();
        assert_eq!(rep.dof, 4);
        assert_eq!(rep.transitions, 60, "每步一条转移");
        assert!(rep.joints.iter().all(|j| j.samples == 60 && j.solved));
    }

    /// 恒等扰动是精确 no-op：默认 `PhysicsPerturbation` 下 12 步的观测
    /// 与不显式设置扰动时逐位相同（1.0 乘 / 0.0 加在 f32 上是恒等）。
    #[test]
    fn identity_perturbation_changes_nothing() {
        let mut a = env_with_task(TaskKind::PickPlace);
        let mut b = env_with_task(TaskKind::PickPlace);
        b.perturbation = PhysicsPerturbation::default();
        let oa = a.reset(3);
        let ob = b.reset(3);
        assert_eq!(oa, ob);
        for step in 0..12u64 {
            let act = wiggle_policy(step);
            assert_eq!(a.step(&act).obs, b.step(&act).obs);
        }
        assert_eq!(a.fingerprint(), b.fingerprint());
        assert_eq!(a.dt, b.dt);
    }

    /// 扰动真的会改轨迹（否则 D3 的分离度无从谈起）：质量 ×1.05 与
    /// 步长 ×1.02 都必须改变 rollout 的观测序列。
    #[test]
    fn perturbations_move_the_rollout() {
        let mut base = env_with_task(TaskKind::PickPlace);
        let _ = base.reset(11);
        let mut m = env_with_task(TaskKind::PickPlace);
        m.perturbation.mass_scale = 1.05;
        let _ = m.reset(11);
        let mut d = env_with_task(TaskKind::PickPlace);
        d.perturbation.dt_scale = 1.02;
        let _ = d.reset(11);
        assert!((d.dt - base.dt * 1.02).abs() < 1e-9, "dt 应被缩放");

        let mut diff_mass = false;
        let mut diff_dt = false;
        for step in 0..40u64 {
            let act = wiggle_policy(step);
            let ob = base.step(&act).obs;
            if m.step(&act).obs != ob {
                diff_mass = true;
            }
            if d.step(&act).obs != ob {
                diff_dt = true;
            }
        }
        assert!(diff_mass, "质量扰动没有改变轨迹");
        assert!(diff_dt, "步长扰动没有改变轨迹");
    }

    fn env_with_task(task: TaskKind) -> TableTopEnv {
        let mut e = TableTopEnv::new();
        e.task = task;
        e
    }

    /// 退化滤器换成物理判据（迁移前置项 1）的钉子：`spawn_in_goal_zone()`
    /// 只看「reset 那一帧物体是否已在区内」，因此它必须
    /// (a) 在已知的 spawn-in-goal 种子上为真——这正是 `step < 5` 规则意外
    ///     放行的那一个（`@v2` 下它到 step 19 才成功）；
    /// (b) 在课程集上的正常种子上为假——否则 v1 的 12 集会整批被重抽。
    #[test]
    fn spawn_in_goal_zone_is_physical_not_step_budget() {
        let mut env = env_with_task(TaskKind::PickPlace);
        for seed in [1000u64, 66538, 66541, 66546, 66548] {
            env.reset(seed);
            assert!(
                !env.spawn_in_goal_zone(),
                "seed {seed} 出生在区外，必须留在课程集里"
            );
        }
        env.reset(1001);
        assert!(
            env.spawn_in_goal_zone(),
            "seed 1001 出生即在区内：退化判据必须认出来，与判据版本无关"
        );
        // 判据版本换掉不该影响这个事实（同一份出生帧）。
        let _ = env.set_task_id("pick_place@v2");
        env.reset(1001);
        assert!(env.spawn_in_goal_zone(), "@v2 下同一个种子同样出生在区内");
        env.reset(1000);
        assert!(!env.spawn_in_goal_zone(), "@v2 下 seed 1000 同样在区外");
    }

    /// 退化判据必须按任务类别分派：`reach` 的判据是「末端已在半径内」这种瞬时量，
    /// 套用 place 的「方块在目标区」会把它整批剔掉（实测：退化重抽 300 次打满，
    /// 一集都收不下）。这里钉住「reach 的常见种子不会被误判为退化」。
    #[test]
    fn spawn_in_goal_zone_dispatches_by_task_class() {
        let mut env = env_with_task(TaskKind::Reach);
        for seed in [1000u64, 1001, 1002] {
            env.reset(seed);
            assert!(
                !env.spawn_in_goal_zone(),
                "reach seed {seed}: 起始末端不在半径内，不能被判成退化"
            );
        }
        assert_eq!(env.task_class(), TaskClass::Reach);
    }

    #[test]
    fn same_seed_same_episode_bit_for_bit() {
        let mut e1 = TableTopEnv::new();
        let mut e2 = TableTopEnv::new();
        let o1 = e1.reset(7);
        let o2 = e2.reset(7);
        assert_eq!(o1.len(), 21);
        assert_eq!(o1, o2, "same seed ⇒ identical first observation");
        assert_eq!(e1.fingerprint(), e2.fingerprint(), "…and identical state");
        for i in 0..60 {
            let r1 = e1.step(&wiggle_policy(i));
            let r2 = e2.step(&wiggle_policy(i));
            assert_eq!(r1, r2, "step {i} must match bit-for-bit");
        }
        assert_eq!(e1.fingerprint(), e2.fingerprint());
    }

    #[test]
    fn different_sees_diverge() {
        let mut e1 = TableTopEnv::new();
        let mut e2 = TableTopEnv::new();
        let o1 = e1.reset(7);
        let o2 = e2.reset(8);
        assert_ne!(o1, o2, "different seeds ⇒ different placements");
    }

    #[test]
    fn dims_and_spec_are_consistent() {
        for task in [TaskKind::Reach, TaskKind::PickPlace, TaskKind::Push] {
            let env = env_with_task(task);
            let spec = env.spec();
            assert_eq!(spec.obs_dim, 21);
            assert_eq!(spec.action_dim, 5);
            assert_eq!(env.obs_names().len(), spec.obs_dim);
            assert_eq!(env.action_names().len(), spec.action_dim);
            assert!(spec.max_steps > 0 && spec.fps > 0.0);
        }
    }

    #[test]
    fn reward_is_finite_and_time_limit_truncates() {
        let mut env =
            TableTopEnv::with(ArmDescription::default(), Scene3D::default(), 1.0 / 60.0, 5);
        env.reset(3);
        let mut last = None;
        for i in 0..10 {
            last = Some(env.step(&wiggle_policy(i)));
        }
        let out = last.expect("stepped");
        assert!(out.truncated, "10 steps past max 5 must truncate");
        assert!(!out.terminated);
        assert_eq!(out.obs.len(), 21);
    }

    #[test]
    fn success_fires_when_the_cube_reaches_the_goal() {
        let mut env = TableTopEnv::new();
        env.reset(11);
        // Teleport the cube into the goal zone (external Pose3 write —
        // the adopted-write path of the L6 backend) and let it settle.
        if let Some(p) = env.world.get_mut::<Pose3>(env.obj) {
            p.pos = env.goal;
        }
        let out = env.step(&[0.0; 5]);
        assert!(out.success, "cube in zone ⇒ success: {:?}", out);
        assert!(out.terminated && !out.truncated);
        assert!(out.reward > 5.0, "success bonus must dominate");
    }

    #[test]
    fn reach_task_terminates_on_contact() {
        let mut env = env_with_task(TaskKind::Reach);
        env.reset(4);
        // Park the tip next to the cube via teleport-adopt: put the
        // cube where the tip already is.
        let ee = env.ee_pos();
        if let Some(p) = env.world.get_mut::<Pose3>(env.obj) {
            p.pos = [ee[0], ee[1] - 0.02, ee[2]];
        }
        let out = env.step(&[0.0; 5]);
        assert!(
            out.success,
            "tip within 5cm of cube ⇒ reach success: {:?}",
            out
        );
    }

    #[test]
    fn randomization_receipt_records_the_draws() {
        let mut env = TableTopEnv::new();
        env.reset(9);
        assert!(env.randomization_receipt().contains("cube_density="));
        assert!(env.randomization_receipt().contains("profile=default"));
        env.randomize = false;
        env.reset(9);
        assert!(env.randomization_receipt().contains("profile=off"));
    }

    #[test]
    fn arm_side_dr_changes_the_episode_and_is_recorded() {
        let mut a = TableTopEnv::new();
        let mut b = TableTopEnv::new();
        a.kp_jitter = 0.2;
        a.mass_jitter = 0.15;
        let o1 = a.reset(21);
        let o2 = b.reset(21);
        assert_ne!(o1, o2, "gain/mass jitter ⇒ different rollout");
        let note = a.randomization_receipt();
        assert!(note.contains("gain_x") && note.contains("mass_x"), "{note}");
        // Determinism: same seed + same knobs ⇒ identical episode.
        let mut c = TableTopEnv::new();
        c.kp_jitter = 0.2;
        c.mass_jitter = 0.15;
        c.reset(21);
        for i in 0..30 {
            assert_eq!(a.step(&wiggle_policy(i)), c.step(&wiggle_policy(i)));
        }
    }

    #[test]
    fn obs_layout_matches_the_legacy_vector_by_position() {
        let robot = RobotSpec::from(&ArmDescription::default());
        let task = make_task("pick_place@v1", TaskParams::default()).unwrap();
        let layout = ObsLayout::derive(&robot, task.as_ref());
        assert_eq!(layout.total, 21);
        let flat = layout.flat_names();
        // positional semantic equivalence: legacy name ↔ derived name
        let pairs: [(&str, &str); 21] = [
            ("j0_yaw", "base_yaw.pos"),
            ("j1_shoulder", "shoulder.pos"),
            ("j2_elbow", "elbow.pos"),
            ("j3_wrist", "wrist_pitch.pos"),
            ("qd0", "base_yaw.vel"),
            ("qd1", "shoulder.vel"),
            ("qd2", "elbow.vel"),
            ("qd3", "wrist_pitch.vel"),
            ("gripper", "gripper.pos"),
            ("ee_x", "ee.x"),
            ("ee_y", "ee.y"),
            ("ee_z", "ee.z"),
            ("obj_rel_x", "obj_rel.x"),
            ("obj_rel_y", "obj_rel.y"),
            ("obj_rel_z", "obj_rel.z"),
            ("goal_rel_x", "goal_rel.x"),
            ("goal_rel_y", "goal_rel.y"),
            ("goal_rel_z", "goal_rel.z"),
            ("holding", "holding"),
            ("obj_height", "obj_height"),
            ("dist_ee_obj", "dist_ee_obj"),
        ];
        for (i, (legacy, derived)) in pairs.iter().enumerate() {
            assert_eq!(&flat[i], derived, "derived dim {i}");
            assert_eq!(OBS_NAMES[i], *legacy, "legacy dim {i}");
        }
        // groups: proprioceptive vs privileged (P-8)
        assert_eq!(layout.groups[0].name, "state");
        assert_eq!(layout.groups[1].name, "environment_state");
        // holding exemption index must stay 18 (obs-noise v2 contract)
        assert_eq!(layout.index_of("holding"), Some(18));
        // modality slices reproduce the legacy grouping exactly
        assert_eq!(
            layout.slices_with_offsets(),
            vec![
                ("arm".to_string(), 0, 4),
                ("arm_vel".to_string(), 4, 8),
                ("gripper".to_string(), 8, 9),
                ("ee_pose".to_string(), 9, 12),
                ("object_rel".to_string(), 12, 15),
                ("goal_rel".to_string(), 15, 18),
                ("flags".to_string(), 18, 21),
            ]
        );
        // action layout
        let act = action_layout(&robot);
        assert_eq!(act.total, 5);
        assert_eq!(
            act.slices_with_offsets(),
            vec![("arm".to_string(), 0, 4), ("gripper".to_string(), 4, 5),]
        );
    }

    #[test]
    fn layout_matches_the_env_construction() {
        let env = TableTopEnv::new();
        let robot = RobotSpec::from(&ArmDescription::default());
        let probe = make_task("pick_place@v1", TaskParams::default()).unwrap();
        assert_eq!(env.obs_layout(), &ObsLayout::derive(&robot, probe.as_ref()));
        assert_eq!(env.obs_layout().total, env.spec().obs_dim);
        assert_eq!(env.action_layout().total, env.spec().action_dim);
    }

    #[test]
    fn cylinder_prop_runs_and_fingerprints_differently() {
        // G-3 core: one field in the spec swaps the cube for a cylinder;
        // the env must run end-to-end (same 21-dim contract).
        let mut g = SceneGraph::default();
        use oriera_subsys::rigid3d::PropShape;
        g.props[0].shape = PropShape::Cylinder {
            half_h: 0.025,
            radius: 0.025,
        };
        let mut env = TableTopEnv::from_parts(
            RobotSpec::from(&ArmDescription::default()),
            g,
            1.0 / 60.0,
            700,
        );
        env.task = TaskKind::PickPlace;
        let obs = env.reset(1000);
        assert_eq!(obs.len(), 21);
        let mut cube = TableTopEnv::new();
        let obs_cube = cube.reset(1000);
        assert_ne!(obs, obs_cube, "cylinder vs cube ⇒ different physics");
        for i in 0..40 {
            let o = env.step(&wiggle_policy(i));
            assert_eq!(o.obs.len(), 21);
            assert!(o.reward.is_finite());
        }
    }

    /// Env-level: the v2 predicate + `terminate_on_success` slot end to
    /// end — teleport the cube into the zone with the gripper open, the
    /// episode terminates only after the rest window has elapsed.
    #[test]
    fn pick_place_v2_env_terminates_after_the_rest_window() {
        let mut env = TableTopEnv::new();
        env.task_params.terminate_on_success = true;
        env.set_task_id("pick_place@v2").expect("v2 builds");
        env.randomize = false;
        env.reset(11);
        if let Some(p) = env.world.get_mut::<Pose3>(env.obj) {
            p.pos = env.goal;
            p.pos[1] = 0.525; // resting height at the goal XZ
        }
        // Open-gripper zero-torque policy; the cube stays put.
        let mut fired = None;
        for i in 0..30u64 {
            let out = env.step(&[0.0; 5]);
            if out.terminated {
                fired = Some((i, out.success));
                break;
            }
        }
        let (i, success) = fired.expect("v2 success must fire after ~rest_steps");
        assert!(success);
        assert!(
            i >= u64::from(env.task_params.rest_steps.saturating_sub(2)),
            "step {i}"
        );
        // The step it fired on IS a success frame (terminated ⇔ success).
    }

    /// `terminate_on_success = false`: the same teleported episode runs
    /// to the time limit instead of terminating (the caller then reports
    /// success_once / success_at_end).
    #[test]
    fn terminate_on_success_false_runs_to_the_time_limit() {
        let mut env = TableTopEnv::new();
        env.task_params.terminate_on_success = false;
        env.task_params.rest_steps = 2;
        env.set_task_id("pick_place@v2").expect("v2 builds");
        env.randomize = false;
        env.max_steps = 80;
        env.reset(11);
        if let Some(p) = env.world.get_mut::<Pose3>(env.obj) {
            p.pos = env.goal;
            p.pos[1] = 0.525;
        }
        let mut steps = 0;
        loop {
            let out = env.step(&[0.0; 5]);
            steps += 1;
            if out.truncated {
                assert!(out.success, "still in zone at the time limit");
                break;
            }
            assert!(!out.terminated, "must not terminate with the slot off");
            assert!(steps < 2000, "no truncation — broken");
        }
    }

    #[cfg(feature = "cam")]
    #[test]
    fn camera_frames_are_deterministic_and_drained() {
        let mut e1 = TableTopEnv::new();
        let mut e2 = TableTopEnv::new();
        e1.set_camera(Some(CameraView::default()));
        e2.set_camera(Some(CameraView::default()));
        e1.reset(7);
        e2.reset(7);
        for i in 0..12 {
            e1.step(&wiggle_policy(i));
            e2.step(&wiggle_policy(i));
        }
        let f1 = e1.take_frames();
        assert_eq!(
            f1.len(),
            e2.take_frames().len(),
            "same seed ⇒ same frame count"
        );
        assert!(f1.len() >= 2, "12 ticks @ 30 Hz must capture ≥2 frames");
        assert!(f1.windows(2).all(|w| w[0].0 < w[1].0), "ticks must ascend");
        // PNG signature: deterministic bytes start with the magic.
        let png = f1[0].1.rgb_png.as_ref().expect("top view is RGB");
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(f1[0].1.cam, "top", "the legacy track keeps its name");
        let drained = e1.take_frames();
        assert!(drained.is_empty(), "take_frames must drain");
    }

    #[cfg(feature = "cam")]
    #[test]
    fn cylinder_frames_draw_a_circle_not_a_square() {
        // G-3, render half: the cylinder footprint must be a filled
        // disc — the square's corners stay table-dark; the legacy cube
        // path keeps its bytes.
        let view = CameraView::default();
        let mut g = SceneGraph::default();
        use oriera_subsys::rigid3d::PropShape;
        g.props[0].shape = PropShape::Cylinder {
            half_h: 0.025,
            radius: 0.025,
        };
        let mut env = TableTopEnv::from_parts(
            RobotSpec::from(&ArmDescription::default()),
            g,
            1.0 / 60.0,
            700,
        );
        env.reset(1000);
        let pos = env.cube_pos();
        let png = env.frame_png(&view, pos).expect("render");
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");

        // Decode-independent check: rebuild the RGB and probe pixels.
        let off = [
            view.center[0] - view.extent[0] * 8.0,
            0.0,
            view.center[1] - view.extent[1] * 8.0,
        ];
        let scene = env.scene.to_scene3d();
        let mut rgb = render_top_down(&view, &scene, &env.sys.chain_points(), off, env.goal());
        stamp_prop(
            &view,
            &mut rgb,
            pos,
            PropShape::Cylinder {
                half_h: 0.025,
                radius: 0.025,
            },
        );
        let scale = |m: f32| (m / view.extent[0] * view.w as f32).round() as i32;
        let px = ((pos[0] - (view.center[0] - view.extent[0] / 2.0)) / view.extent[0]
            * view.w as f32)
            .round() as i32;
        let py = ((pos[2] - (view.center[1] - view.extent[1] / 2.0)) / view.extent[1]
            * view.h as f32)
            .round() as i32;
        let prop_colour = [255u8, 206, 110];
        let at = |x: i32, y: i32| {
            let i = (y as u32 * view.w + x as u32) as usize * 3;
            [rgb[i], rgb[i + 1], rgb[i + 2]]
        };
        let r = scale(0.025);
        assert_eq!(at(px, py), prop_colour, "centre is prop-coloured");
        assert_eq!(at(px + r - 1, py), prop_colour, "rim of the disc");
        assert_ne!(
            at(px + r + 1, py),
            prop_colour,
            "one px past the rim is NOT prop-coloured (disc, not square)"
        );
        assert_ne!(
            at(px + r, py + r),
            prop_colour,
            "the square's corner stays dark ⇒ circle outline"
        );
    }
}
