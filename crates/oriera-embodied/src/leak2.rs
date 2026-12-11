//! 场景 2：二次泄漏 + 通风联动（`examples/18-hazard-valve` 的第二个切片）。
//!
//! 房间里三样东西：**主阀**（手轮）、**支路阀**（二次泄漏源，手轮）、**通风机开关**
//! （按钮）。泄漏分两路：主阀关了，支路还在漏。所以处置顺序天然是四步——
//! **关主阀 → 启风机 → 关支路阀 → 撤到安全位**。
//!
//! 判据**分三段报**，不揉成一条（这是场景 1 欠的账：那里「关阀」和「房间干净」
//! 是同一个 2 s 保持窗，看不出卡在哪）：
//!
//! 1. **断源**：两阀都 ≤ 5°、总流量 ≤ 额定 5%，保持 2 s；
//! 2. **通风**：风机在转、三点浓度 ≤ 阈值，保持 2 s；
//! 3. **撤离**：末端在安全位、且离两个手轮都够远，保持 2 s。
//!
//! 三段**顺序**满足，每段各自保持 2 s；三段全过才算处置完成。失败时理由串直接
//! 说「卡在第几段、哪一条、差多少」。
//!
//! 物理口径与场景 1 完全一致（也是边界）：集中参数一阶扩散，`dC_i/dt =
//! (q_主·c0 + q_支·c0)·w_i/V − (λ + k_fan·[风机在转])·C_i`，三个采样点、无网格、
//! 无对流项。**不是 CFD**。判定只读状态量（开度、流量、浓度、末端位置、风机），
//! 不读模型内部参数（摩擦、时间常数不参与判定）。

use crate::hazard::{Arm, HazardConfig, DT, HOLD_TICKS, MAX_TICKS, RESIDUAL_JOINT_RAD};
use crate::scene_env::{FieldSpec, SceneEnv, SceneSpec, StageSpec, StepOut, VecSpec};

/// 场景 2 的观测/动作维度。
pub const OBS2_DIM: usize = 46;
pub const ACT2_DIM: usize = 4;

// ---------------------------------------------------------------------------
// 物质：氯气（Cl₂）
// ---------------------------------------------------------------------------
// 分子量 70.9、蒸气密度约 2.5（比空气重）→ 泄漏在低区积聚，这是三层分区的物理理由。
/// 分子量。
pub const CL2_MW: f64 = 70.9;
/// 25 °C、1 atm 的摩尔体积（L/mol）：`ppm = mg/m³ × 24.45 / 70.9`。
pub const MOLAR_VOL: f64 = 24.45;
/// 立即危及生命或健康（IDLH）。
pub const IDLH_PPM: f64 = 10.0;
/// 短时间接触容许浓度（STEL）。
pub const STEL_PPM: f64 = 1.0;
/// 内控限值（判据就用这条，≈1.0 mg/m³）。
pub const CTRL_PPM: f64 = 0.35;
/// 内控限值的 mg/m³ 口径（判据在 mg/m³ 上算，页面显示 ppm）。
pub const CONC_TOL_MG: f64 = 1.0;

/// mg/m³ → ppm（氯气，25 °C、1 atm）。
pub fn mg_to_ppm(mg: f64) -> f64 {
    mg * MOLAR_VOL / CL2_MW
}

/// 三层分区的名字：低 / 中 / 高。
pub const LAYER_NAME: [&str; 3] = ["低区", "中区", "高区"];
/// 页面时间压缩倍数：物理不动，24 s 的显示对应现实 4 分钟（仅标注）。
pub const TIME_SCALE: f64 = 10.0;

/// 场景 2 的全部世界常数。
#[derive(Debug, Clone, Copy)]
pub struct Leak2Config {
    /// 主路与支路的额定流量（m³/s，全开）。
    pub q_main: f64,
    pub q_branch: f64,
    pub c_source: f64,
    pub room_volume: f64,
    /// 三层分区高度（m）：低 0–0.8 / 中 0.8–1.8 / 高 1.8 m 以上。
    pub layer_h: [f64; 3],
    /// 自然层间交换系数（1/s）：低↔中、中↔高。
    pub k_lm: f64,
    pub k_mh: f64,
    /// 风机在转时层间交换的放大倍数（搅混）。
    pub fan_mix: f64,
    /// 支路阀扭矩预算（度）；`INFINITY` = 不设上限（只有 `branch_seized` 有限）。
    pub torque_budget_branch: f64,
    /// 自然沉降一阶系数（1/s）。
    pub decay_lambda: f64,
    /// 风机在转时额外的换气一阶系数（1/s）。
    pub fan_k: f64,
    pub open_tol_deg: f64,
    pub flow_frac_tol: f64,
    pub conc_tol: f64,
    pub safe_pos: [f64; 3],
    pub safe_radius: f64,
    pub clearance_main: f64,
    pub clearance_branch: f64,
    pub main_center: [f64; 3],
    pub main_radius: f64,
    pub branch_center: [f64; 3],
    pub branch_radius: f64,
    /// 风机按钮位置（按钮面朝 +z，按下只需末端压住）。
    pub switch_pos: [f64; 3],
    pub l1: f64,
    pub l2: f64,
    pub wrist: f64,
    /// 单次抓握最多能拧多少度（`INFINITY` = 不卡）。
    pub stiction_main: f64,
    pub stiction_branch: f64,
    /// 风机要按几次才启动（`fan_late` = 2）。
    pub fan_presses: u32,
    /// 按下之后风机多久才真正转起来（tick）。
    pub fan_delay_ticks: u64,
    /// 理由串里保持窗打 2 位小数 + 差多少 tick。
    pub precise_hold: bool,
}

impl Default for Leak2Config {
    fn default() -> Self {
        Self {
            q_main: 0.02,
            q_branch: 0.010,
            c_source: 5_000.0,
            room_volume: 60.0,
            layer_h: [0.8, 1.0, 0.8],
            k_lm: 0.020,
            k_mh: 0.015,
            fan_mix: 20.0,
            torque_budget_branch: f64::INFINITY,
            decay_lambda: 0.12,
            fan_k: 0.55,
            open_tol_deg: 5.0,
            flow_frac_tol: 0.05,
            conc_tol: CONC_TOL_MG,
            safe_pos: [0.02, 0.0, 0.66],
            safe_radius: 0.08,
            clearance_main: 0.30,
            clearance_branch: 0.26,
            main_center: [0.44, 0.0, 0.40],
            main_radius: 0.09,
            branch_center: [0.30, 0.26, 0.40],
            branch_radius: 0.07,
            switch_pos: [0.20, -0.26, 0.34],
            l1: 0.32,
            l2: 0.28,
            wrist: 0.06,
            stiction_main: f64::INFINITY,
            stiction_branch: f64::INFINITY,
            fan_presses: 1,
            fan_delay_ticks: 0,
            precise_hold: true,
        }
    }
}

impl Leak2Config {
    pub fn q_total(&self) -> f64 {
        self.q_main + self.q_branch
    }
    /// 三层各自体积（m³）：按高度切总容积。
    pub fn layer_volumes(&self) -> [f64; 3] {
        let h: f64 = self.layer_h.iter().sum();
        [
            self.room_volume * self.layer_h[0] / h,
            self.room_volume * self.layer_h[1] / h,
            self.room_volume * self.layer_h[2] / h,
        ]
    }
    /// 借给 `Arm::fk / solve` 的几何参数（只有连杆长度参与运动学）。
    fn kin(&self) -> HazardConfig {
        HazardConfig {
            l1: self.l1,
            l2: self.l2,
            wrist: self.wrist,
            ..HazardConfig::default()
        }
    }
}

/// 每集随 seed 抖的初值（同 scene 1 的 LCG，只是取的量不同）。
#[derive(Debug, Clone, Copy)]
pub struct Leak2Scenario {
    pub seed: u64,
    pub open_main0: f64,
    pub open_branch0: f64,
    pub friction: f64,
    pub slew: f64,
    /// 层间交换系数的每集抖动（分层强弱的个体差异）。
    pub k_lm_scale: f64,
    pub k_mh_scale: f64,
    pub scale_main: f64,
    pub scale_branch: f64,
}

fn lcg(state: &mut u64) -> f64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    ((*state >> 40) as f64) / ((1u64 << 24) as f64)
}

impl Leak2Scenario {
    pub fn from_seed(seed: u64) -> Self {
        let mut s = seed ^ 0xC2B2_AE3D_27D4_EB4F;
        let jitter = |s: &mut u64, lo: f64, hi: f64| lo + (hi - lo) * lcg(s);
        let k1 = jitter(&mut s, 0.85, 1.15);
        let k2 = jitter(&mut s, 0.85, 1.15);
        Self {
            seed,
            open_main0: 90.0 + (lcg(&mut s) - 0.5) * 4.0,
            open_branch0: 62.0 + (lcg(&mut s) - 0.5) * 10.0,
            friction: jitter(&mut s, 0.85, 1.0),
            slew: jitter(&mut s, 12.0, 14.0),
            k_lm_scale: k1,
            k_mh_scale: k2,
            scale_main: 1.0,
            scale_branch: 1.0,
        }
    }
}

/// 四档：三档改世界、一档是**真的关不上**。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset2 {
    /// 两路都能关、风机一次按下就转。
    Normal,
    /// 支路阀卡涩：一次抓握最多拧 7.5°，得松手重抓。
    StuckBranch,
    /// 风机上电没反应：要按两次，且第二次之后还有 1 s 延迟。
    FanLate,
    /// 支路阀扭矩预算耗尽：拧到一半就再也关不动，终局失败（不是超时）。
    BranchSeized,
}

impl Preset2 {
    pub const NAMES: [&'static str; 4] = ["normal", "stuck_branch", "fan_late", "branch_seized"];

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "normal" => Some(Preset2::Normal),
            "stuck_branch" => Some(Preset2::StuckBranch),
            "fan_late" => Some(Preset2::FanLate),
            "branch_seized" => Some(Preset2::BranchSeized),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Preset2::Normal => "normal",
            Preset2::StuckBranch => "stuck_branch",
            Preset2::FanLate => "fan_late",
            Preset2::BranchSeized => "branch_seized",
        }
    }

    pub fn apply(self, cfg: &mut Leak2Config, sc: &mut Leak2Scenario) {
        match self {
            Preset2::Normal => {}
            Preset2::StuckBranch => {
                cfg.stiction_branch = 7.5;
                // 关支阀的时间窗按 5 倍留余量（卡住—松手—重抓）
                sc.scale_branch = 5.0;
            }
            Preset2::FanLate => {
                cfg.fan_presses = 2;
                cfg.fan_delay_ticks = 60;
            }
            Preset2::BranchSeized => {
                // 扭矩预算 20°：支路阀从 ~62° 只拧得动 20°，卡在 ~42° 不可再关。
                cfg.torque_budget_branch = 20.0;
                sc.scale_branch = 2.0;
            }
        }
    }
}

/// 阶段（顺序即时间顺序）。页面显示的是 `name()`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase2 {
    ApproachMain,
    GripMain,
    TurnMain,
    RecoverMain,
    MoveFan,
    PressFan,
    MoveBranch,
    GripBranch,
    TurnBranch,
    RecoverBranch,
    Retract,
    Hold,
}

impl Phase2 {
    pub fn name(self) -> &'static str {
        match self {
            Phase2::ApproachMain => "接近主阀",
            Phase2::GripMain => "抓主阀",
            Phase2::TurnMain => "关主阀",
            Phase2::RecoverMain => "松手重抓",
            Phase2::MoveFan => "走向风机",
            Phase2::PressFan => "按风机",
            Phase2::MoveBranch => "走向支阀",
            Phase2::GripBranch => "抓支阀",
            Phase2::TurnBranch => "关支阀",
            Phase2::RecoverBranch => "松手重抓",
            Phase2::Retract => "撤离",
            Phase2::Hold => "保持",
        }
    }
    fn index(self) -> usize {
        match self {
            Phase2::ApproachMain => 0,
            Phase2::GripMain => 1,
            Phase2::TurnMain => 2,
            Phase2::RecoverMain => 3,
            Phase2::MoveFan => 4,
            Phase2::PressFan => 5,
            Phase2::MoveBranch => 6,
            Phase2::GripBranch => 7,
            Phase2::TurnBranch => 8,
            Phase2::RecoverBranch => 9,
            Phase2::Retract => 10,
            Phase2::Hold => 11,
        }
    }
}

/// 抓的是哪一个阀门。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grip {
    None,
    Main,
    Branch,
}

/// 一个手轮的「卡涩—松手—重抓」状态机（主/支各一份）。
#[derive(Debug, Clone, Copy, Default)]
struct Drive {
    bind: f64,
    stall: u64,
    recover_until: u64,
}

#[derive(Clone, Copy)]
struct Wheels {
    main: f64,
    branch: f64,
}

pub struct Leak2Scene {
    cfg: Leak2Config,
    sc: Leak2Scenario,
    preset: Preset2,
    max_ticks: u64,

    tick: u64,
    arm: Arm,
    prev_joints: [f64; 3],
    home: [f64; 3],
    ee: [f64; 3],
    wheels: Wheels,
    prev_open: Wheels,
    flow_main: f64,
    flow_branch: f64,
    /// 三层浓度 [低, 中, 高]，mg/m³。
    conc: [f64; 3],
    /// 各层历史峰值 ppm。
    peak_layer: [f64; 3],
    peak: f64,
    prev_max_conc: f64,
    exposure: f64,

    fan_on: bool,
    fan_on_at: Option<u64>,
    presses: u32,

    /// 支路阀已经拧掉多少度（扭矩预算）。
    torque_used_branch: f64,
    /// 支路阀卡死（不可再关）。
    seized: bool,
    /// 终局失败时刻（不可挽回，比如扭矩超限）。
    failed_tick: Option<u64>,

    d_safe: f64,
    d_wheel_main: f64,
    d_wheel_branch: f64,

    /// 三段各自的保持进度（tick）与是否已过。
    hold: [u64; 3],
    stage: usize,
    stage_done_at: [Option<u64>; 3],
    done_tick: Option<u64>,

    drive_main: Drive,
    drive_branch: Drive,
    turn_elapsed_main: u64,
    turn_elapsed_branch: u64,

    // 阶段时间窗（tick 边界，累加得到）
    b: [u64; 9],

    last_action: [f32; ACT2_DIM],
    row: String,
    phase: Phase2,
    grip: Grip,
    reason: String,
}

impl Leak2Scene {
    pub fn new(preset: Preset2) -> Self {
        let mut cfg = Leak2Config::default();
        let mut sc = Leak2Scenario::from_seed(0);
        preset.apply(&mut cfg, &mut sc);
        let kin = cfg.kin();
        let arm = Arm {
            yaw: 0.0,
            shoulder: 1.1,
            elbow: -0.9,
            roll: 0.0,
        };
        let home = arm.fk(&kin);
        let mut s = Self {
            cfg,
            sc,
            preset,
            max_ticks: MAX_TICKS,
            tick: 0,
            arm,
            prev_joints: [arm.yaw, arm.shoulder, arm.elbow],
            home,
            ee: home,
            wheels: Wheels {
                main: sc.open_main0,
                branch: sc.open_branch0,
            },
            prev_open: Wheels {
                main: sc.open_main0,
                branch: sc.open_branch0,
            },
            flow_main: 0.0,
            flow_branch: 0.0,
            conc: [0.0; 3],
            peak_layer: [0.0; 3],
            peak: 0.0,
            prev_max_conc: 0.0,
            exposure: 0.0,
            fan_on: false,
            fan_on_at: None,
            presses: 0,
            torque_used_branch: 0.0,
            seized: false,
            failed_tick: None,
            d_safe: 0.0,
            d_wheel_main: 0.0,
            d_wheel_branch: 0.0,
            hold: [0; 3],
            stage: 0,
            stage_done_at: [None; 3],
            done_tick: None,
            drive_main: Drive::default(),
            drive_branch: Drive::default(),
            turn_elapsed_main: 0,
            turn_elapsed_branch: 0,
            b: [0; 9],
            last_action: [0.0; ACT2_DIM],
            row: String::new(),
            phase: Phase2::ApproachMain,
            grip: Grip::None,
            reason: String::new(),
        };
        s.reset(0);
        s
    }

    fn rim_main(&self, phi: f64) -> [f64; 3] {
        let p = phi.to_radians();
        [
            self.cfg.main_center[0] + self.cfg.main_radius * p.cos(),
            self.cfg.main_center[1],
            self.cfg.main_center[2] + self.cfg.main_radius * p.sin(),
        ]
    }

    fn rim_branch(&self, phi: f64) -> [f64; 3] {
        let p = phi.to_radians();
        [
            self.cfg.branch_center[0] + self.cfg.branch_radius * p.cos(),
            self.cfg.branch_center[1],
            self.cfg.branch_center[2] + self.cfg.branch_radius * p.sin(),
        ]
    }

    /// 阶段时间窗：approach | grip | turn主 | moveFan | press | moveBranch | grip | turn支 | retract
    fn build_windows(&mut self) {
        let ticks_for = |open0: f64, slew: f64, scale: f64| {
            (((open0 / slew) * 60.0).ceil() * scale).ceil() as u64 + 24
        };
        let a = 120u64;
        let g = 24u64;
        let turn_main = ticks_for(self.sc.open_main0, self.sc.slew, self.sc.scale_main);
        let move_fan = 90u64;
        let press = (self.cfg.fan_presses as u64) * 40 + 8;
        let move_branch = 90u64;
        let turn_branch = ticks_for(self.sc.open_branch0, self.sc.slew, self.sc.scale_branch);
        let retract = 120u64;
        let mut t = 0u64;
        for (i, w) in [
            a,
            g,
            turn_main,
            move_fan,
            press,
            move_branch,
            g,
            turn_branch,
            retract,
        ]
        .into_iter()
        .enumerate()
        {
            t += w;
            self.b[i] = t;
        }
    }

    fn phase_for(&self) -> Phase2 {
        let t = self.tick;
        if t < self.b[0] {
            Phase2::ApproachMain
        } else if t < self.b[1] {
            Phase2::GripMain
        } else if t < self.b[2] {
            if t < self.drive_main.recover_until {
                Phase2::RecoverMain
            } else {
                Phase2::TurnMain
            }
        } else if t < self.b[3] {
            Phase2::MoveFan
        } else if t < self.b[4] {
            Phase2::PressFan
        } else if t < self.b[5] {
            Phase2::MoveBranch
        } else if t < self.b[6] {
            Phase2::GripBranch
        } else if t < self.b[7] {
            if t < self.drive_branch.recover_until {
                Phase2::RecoverBranch
            } else {
                Phase2::TurnBranch
            }
        } else if t < self.b[8] {
            Phase2::Retract
        } else {
            Phase2::Hold
        }
    }

    /// 脚本：给目标点、两个手轮的目标开度、抓哪只手。
    fn script(&self, phase: Phase2) -> ([f64; 3], f64, f64, Grip) {
        let om = self.wheels.main;
        let ob = self.wheels.branch;
        match phase {
            Phase2::ApproachMain | Phase2::GripMain => {
                let t = (self.tick as f64 / self.b[0] as f64).clamp(0.0, 1.0);
                let p = self.rim_main(om);
                (
                    lerp3(self.home, p, t),
                    om,
                    ob,
                    if phase == Phase2::GripMain {
                        Grip::Main
                    } else {
                        Grip::None
                    },
                )
            }
            Phase2::TurnMain => {
                let tg = (self.sc.open_main0 - self.sc.slew * self.turn_elapsed_main as f64 * DT)
                    .max(0.0);
                (self.rim_main(tg), tg, ob, Grip::Main)
            }
            Phase2::RecoverMain => (self.rim_main(om), om, ob, Grip::None),
            Phase2::MoveFan => {
                let from = self.rim_main(om);
                let t = ((self.tick - self.b[2]) as f64 / (self.b[3] - self.b[2]) as f64)
                    .clamp(0.0, 1.0);
                (lerp3(from, self.cfg.switch_pos, t), om, ob, Grip::None)
            }
            Phase2::PressFan => (
                [
                    self.cfg.switch_pos[0],
                    self.cfg.switch_pos[1],
                    self.cfg.switch_pos[2] - 0.02,
                ],
                om,
                ob,
                Grip::None,
            ),
            Phase2::MoveBranch => {
                let from = [
                    self.cfg.switch_pos[0],
                    self.cfg.switch_pos[1],
                    self.cfg.switch_pos[2] - 0.02,
                ];
                let t = ((self.tick - self.b[4]) as f64 / (self.b[5] - self.b[4]) as f64)
                    .clamp(0.0, 1.0);
                (lerp3(from, self.rim_branch(ob), t), om, ob, Grip::None)
            }
            Phase2::GripBranch => (self.rim_branch(ob), om, ob, Grip::Branch),
            Phase2::TurnBranch => {
                let tg = (self.sc.open_branch0
                    - self.sc.slew * self.turn_elapsed_branch as f64 * DT)
                    .max(0.0);
                (self.rim_branch(tg), om, tg, Grip::Branch)
            }
            Phase2::RecoverBranch => (self.rim_branch(ob), om, ob, Grip::None),
            Phase2::Retract => {
                let from = self.rim_branch(ob);
                let t = ((self.tick - self.b[7]) as f64 / (self.b[8] - self.b[7]) as f64)
                    .clamp(0.0, 1.0);
                (lerp3(from, self.cfg.safe_pos, t), om, ob, Grip::None)
            }
            Phase2::Hold => (self.cfg.safe_pos, om, ob, Grip::None),
        }
    }

    /// 三层分区浓度的一步推进：源只进低区，相邻层交换，逐层换气；
    /// 风机在转时同时抬高换气（λ）与层间交换（搅混）。
    fn layer_step(&self, c: [f64; 3], q_src: f64, fan: bool) -> [f64; 3] {
        let v = self.cfg.layer_volumes();
        let mix = if fan { self.cfg.fan_mix } else { 1.0 };
        let k_lm = self.cfg.k_lm * self.sc.k_lm_scale * mix;
        let k_mh = self.cfg.k_mh * self.sc.k_mh_scale * mix;
        let lam = self.cfg.decay_lambda + if fan { self.cfg.fan_k } else { 0.0 };
        let src = q_src * self.cfg.c_source; // mg/s，只进低区
                                             // 层间通量按体积加权，保证总量守恒（除换气外）
        let f_lm = k_lm * (v[0] * c[0] - v[1] * c[1]);
        let f_mh = k_mh * (v[1] * c[1] - v[2] * c[2]);
        let d0 = (src - lam * v[0] * c[0] - f_lm) / v[0];
        let d1 = (-lam * v[1] * c[1] + f_lm - f_mh) / v[1];
        let d2 = (-lam * v[2] * c[2] + f_mh) / v[2];
        [
            (c[0] + d0 * DT).max(0.0),
            (c[1] + d1 * DT).max(0.0),
            (c[2] + d2 * DT).max(0.0),
        ]
    }

    /// 一次「按下」：每个按压窗的第 8 tick 触发一次。
    fn update_press(&mut self) {
        // 按压只在风机阶段发生，但「延迟起转」要跨阶段结算，所以每 tick 都过一遍。
        if self.tick >= self.b[3] && self.tick < self.b[4] {
            let local = self.tick - self.b[3];
            let per = 40u64;
            let idx = local / per;
            let in_window = local % per;
            if idx < self.cfg.fan_presses as u64 && in_window == 8 {
                self.presses += 1;
                if self.presses >= self.cfg.fan_presses {
                    self.fan_on_at = Some(self.tick + self.cfg.fan_delay_ticks);
                }
            }
        }
        if let Some(at) = self.fan_on_at {
            if self.tick >= at {
                self.fan_on = true;
            }
        }
    }

    fn judge_stages(&mut self) {
        let cfg = &self.cfg;
        let s1 = self.wheels.main <= cfg.open_tol_deg
            && self.wheels.branch <= cfg.open_tol_deg
            && (self.flow_main + self.flow_branch) <= cfg.flow_frac_tol * cfg.q_total();
        // 判据按**最差层**判：任何一层超标都不算通风过。
        let s2 = self.fan_on && self.conc.iter().all(|c| *c <= cfg.conc_tol);
        let s3 = self.d_safe <= cfg.safe_radius
            && self.d_wheel_main >= cfg.clearance_main
            && self.d_wheel_branch >= cfg.clearance_branch;
        let oks = [s1, s2, s3];
        if self.done_tick.is_some() || self.failed_tick.is_some() {
            return;
        }
        if self.stage < 3 {
            if oks[self.stage] {
                self.hold[self.stage] += 1;
                if self.hold[self.stage] >= HOLD_TICKS {
                    self.stage_done_at[self.stage] = Some(self.tick);
                    self.stage += 1;
                    if self.stage >= 3 {
                        self.done_tick = Some(self.tick);
                    }
                }
            } else {
                self.hold[self.stage] = 0;
            }
        }
    }

    fn reason(&self) -> String {
        let cfg = &self.cfg;
        if self.failed_tick.is_some() {
            return format!(
                "处置失败：支路阀扭矩超限，无法关闭（开度 {:.1}°）；建议撤离并封控，等待维修介入",
                self.wheels.branch
            );
        }
        if self.done_tick.is_some() {
            return "处置完成：断源 → 通风 → 撤离，三段各保持 2.0 s".to_string();
        }
        let hold_txt = |k: usize| {
            if cfg.precise_hold {
                format!(
                    "保持 {:.2}/{:.1} s（差 {} tick）",
                    self.hold[k] as f64 * DT,
                    HOLD_TICKS as f64 * DT,
                    HOLD_TICKS - self.hold[k]
                )
            } else {
                format!(
                    "保持 {:.1}/{:.1} s",
                    self.hold[k] as f64 * DT,
                    HOLD_TICKS as f64 * DT
                )
            }
        };
        match self.stage {
            0 => {
                if self.wheels.main > cfg.open_tol_deg {
                    format!("第 1 段·断源：主阀还开着 {:.1}°", self.wheels.main)
                } else if self.wheels.branch > cfg.open_tol_deg {
                    format!(
                        "第 1 段·断源：支路阀还开着 {:.1}°（主阀已关）",
                        self.wheels.branch
                    )
                } else if (self.flow_main + self.flow_branch) > cfg.flow_frac_tol * cfg.q_total() {
                    format!(
                        "第 1 段·断源：总流量 {:.4} m³/s 仍高于额定 5%（{:.4}）",
                        self.flow_main + self.flow_branch,
                        cfg.flow_frac_tol * cfg.q_total()
                    )
                } else {
                    format!("第 1 段·断源：{}", hold_txt(0))
                }
            }
            1 => {
                if !self.fan_on {
                    let left = self.cfg.fan_presses.saturating_sub(self.presses);
                    if left > 0 {
                        format!("第 2 段·通风：风机没转，还要按 {left} 次")
                    } else {
                        format!(
                            "第 2 段·通风：风机已按下，{:.1} s 后起转",
                            self.cfg.fan_delay_ticks as f64 * DT
                        )
                    }
                } else if let Some(i) = worst_layer(&self.conc, cfg.conc_tol) {
                    let ppm = mg_to_ppm(self.conc[i]);
                    format!(
                        "第 2 段·通风：{}{:.2} ppm，还差 {:.2} ppm（内控 {:.2}）",
                        LAYER_NAME[i],
                        ppm,
                        ppm - mg_to_ppm(cfg.conc_tol),
                        CTRL_PPM
                    )
                } else {
                    format!("第 2 段·通风：{}", hold_txt(1))
                }
            }
            2 => {
                if self.d_safe > cfg.safe_radius {
                    format!(
                        "第 3 段·撤离：离安全位 {:.3} m（要 ≤ {:.2}）",
                        self.d_safe, cfg.safe_radius
                    )
                } else if self.d_wheel_main < cfg.clearance_main {
                    format!(
                        "第 3 段·撤离：离主阀只有 {:.2} m（要 ≥ {:.2}）",
                        self.d_wheel_main, cfg.clearance_main
                    )
                } else if self.d_wheel_branch < cfg.clearance_branch {
                    format!(
                        "第 3 段·撤离：离支阀只有 {:.2} m（要 ≥ {:.2}）",
                        self.d_wheel_branch, cfg.clearance_branch
                    )
                } else {
                    format!("第 3 段·撤离：{}", hold_txt(2))
                }
            }
            _ => "处置完成".to_string(),
        }
    }
}

/// 超过阈值的最差层（浓度最高的那一层）；全达标返回 `None`。
fn worst_layer(c: &[f64; 3], tol: f64) -> Option<usize> {
    let mut idx = None;
    let mut mx = tol;
    for (i, v) in c.iter().enumerate() {
        if *v > mx {
            mx = *v;
            idx = Some(i);
        }
    }
    idx
}

fn lerp3(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

impl SceneEnv for Leak2Scene {
    fn spec(&self) -> &'static SceneSpec {
        &LEAK2_SPEC
    }

    fn reset(&mut self, seed: u64) -> Vec<f32> {
        self.sc = Leak2Scenario::from_seed(seed);
        let mut cfg = Leak2Config::default();
        self.preset.apply(&mut cfg, &mut self.sc);
        self.cfg = cfg;
        self.build_windows();

        self.tick = 0;
        self.arm = Arm {
            yaw: 0.0,
            shoulder: 1.1,
            elbow: -0.9,
            roll: 0.0,
        };
        let kin = self.cfg.kin();
        self.reset_home(&kin);
        self.wheels = Wheels {
            main: self.sc.open_main0,
            branch: self.sc.open_branch0,
        };
        self.prev_open = self.wheels;
        self.flow_main = self.cfg.q_main * (self.wheels.main / 90.0).clamp(0.0, 1.0);
        self.flow_branch = self.cfg.q_branch * (self.wheels.branch / 90.0).clamp(0.0, 1.0);
        // 开局已到稳态（泄漏进行中）：三层分区、源只进低区。
        // 稳态用同一套定步长 ODE 收敛出来（120 s），不另写解析解，
        // 免得初始状态和运行期公式对不上。
        self.conc = [0.0; 3];
        for _ in 0..7_200u64 {
            self.conc = self.layer_step(self.conc, self.flow_main + self.flow_branch, false);
        }
        self.peak_layer = [
            mg_to_ppm(self.conc[0]),
            mg_to_ppm(self.conc[1]),
            mg_to_ppm(self.conc[2]),
        ];
        self.peak = self.conc.iter().cloned().fold(0.0, f64::max);
        self.prev_max_conc = self.peak;
        self.exposure = 0.0;
        self.fan_on = false;
        self.fan_on_at = None;
        self.presses = 0;
        self.torque_used_branch = 0.0;
        self.seized = false;
        self.failed_tick = None;
        self.hold = [0; 3];
        self.stage = 0;
        self.stage_done_at = [None; 3];
        self.done_tick = None;
        self.drive_main = Drive::default();
        self.drive_branch = Drive::default();
        self.turn_elapsed_main = 0;
        self.turn_elapsed_branch = 0;
        self.last_action = [0.0; ACT2_DIM];
        self.phase = Phase2::ApproachMain;
        self.grip = Grip::None;
        self.ee = self.home;
        self.update_distances();
        self.reason = self.reason();
        self.observe()
    }

    fn step(&mut self, action: &[f32]) -> StepOut {
        let tick = self.tick;
        let phase = self.phase_for();
        let (target, tgt_main, tgt_branch, grip) = self.script(phase);
        self.phase = phase;
        self.grip = grip;

        // 手轮：脚本目标 + 残留增量（残留先裁到 ±1°，再与脚本增量一起裁到摩擦上限）
        let slew = 60.0 * DT * self.sc.friction;
        let ro = (action[3] as f64).clamp(-1.0, 1.0);
        let om0 = self.wheels.main;
        let ob0 = self.wheels.branch;
        let mut d_main = (tgt_main - om0).clamp(-slew, slew);
        let mut d_branch = (tgt_branch - ob0).clamp(-slew, slew);
        match grip {
            Grip::Main => {
                d_main = (d_main + ro).clamp(-slew, slew);
                // 卡涩：一次抓握能拧的度数有上限
                if d_main < 0.0 && self.cfg.stiction_main.is_finite() {
                    let room = (self.cfg.stiction_main - self.drive_main.bind).max(0.0);
                    if -d_main > room {
                        d_main = -room;
                    }
                    self.drive_main.bind += -d_main;
                }
                self.wheels.main = (om0 + d_main).clamp(0.0, 90.0);
            }
            Grip::Branch => {
                d_branch = (d_branch + ro).clamp(-slew, slew);
                if d_branch < 0.0 && self.cfg.stiction_branch.is_finite() {
                    let room = (self.cfg.stiction_branch - self.drive_branch.bind).max(0.0);
                    if -d_branch > room {
                        d_branch = -room;
                    }
                    self.drive_branch.bind += -d_branch;
                }
                // 扭矩预算：拧掉的度数有上限，用完了这只阀就再也关不动
                if d_branch < 0.0 && self.cfg.torque_budget_branch.is_finite() {
                    let room = (self.cfg.torque_budget_branch - self.torque_used_branch).max(0.0);
                    if -d_branch > room {
                        d_branch = -room;
                    }
                    self.torque_used_branch += -d_branch;
                }
                self.wheels.branch = (ob0 + d_branch).clamp(0.0, 90.0);
            }
            Grip::None => {}
        }
        if grip != Grip::Main {
            self.drive_main.bind = 0.0;
        }
        if grip != Grip::Branch {
            self.drive_branch.bind = 0.0;
        }

        // 扭矩预算：支路阀拧到上限后不可再关 → 终局失败（不是超时）
        if self.failed_tick.is_none()
            && self.cfg.torque_budget_branch.is_finite()
            && self.torque_used_branch >= self.cfg.torque_budget_branch - 1e-9
            && self.wheels.branch > self.cfg.open_tol_deg
        {
            self.seized = true;
            self.failed_tick = Some(tick);
        }

        // 卡住检测：该转的时候没转动 → 松手 40 tick 再重抓
        if phase == Phase2::TurnMain
            && grip == Grip::Main
            && (self.wheels.main - self.prev_open.main).abs() < 1e-12
            && tgt_main < self.wheels.main - 0.5
        {
            self.drive_main.stall += 1;
            if self.drive_main.stall >= 3 {
                self.drive_main.recover_until = tick + 40;
                self.drive_main.stall = 0;
            }
        } else if phase == Phase2::TurnMain {
            self.drive_main.stall = 0;
        }
        if phase == Phase2::TurnBranch
            && grip == Grip::Branch
            && (self.wheels.branch - self.prev_open.branch).abs() < 1e-12
            && tgt_branch < self.wheels.branch - 0.5
        {
            self.drive_branch.stall += 1;
            if self.drive_branch.stall >= 3 {
                self.drive_branch.recover_until = tick + 40;
                self.drive_branch.stall = 0;
            }
        } else if phase == Phase2::TurnBranch {
            self.drive_branch.stall = 0;
        }
        if phase == Phase2::TurnMain {
            self.turn_elapsed_main += 1;
        }
        if phase == Phase2::TurnBranch {
            self.turn_elapsed_branch += 1;
        }
        self.prev_open = self.wheels;

        // 风机（按压 + 延迟起转）
        self.update_press();

        // 两路流量（一阶：开度线性）
        self.flow_main = self.cfg.q_main * (self.wheels.main / 90.0).clamp(0.0, 1.0);
        self.flow_branch = self.cfg.q_branch * (self.wheels.branch / 90.0).clamp(0.0, 1.0);

        // 浓度：低区进料 → 层间交换 → 逐层换气（风机同时抬 λ 与搅混）
        self.conc = self.layer_step(self.conc, self.flow_main + self.flow_branch, self.fan_on);
        for i in 0..3 {
            self.peak_layer[i] = self.peak_layer[i].max(mg_to_ppm(self.conc[i]));
        }

        // 臂：脚本 IK + 残留关节偏移
        let mut a = [0.0f32; ACT2_DIM];
        for (i, v) in action.iter().take(ACT2_DIM).enumerate() {
            a[i] = *v;
        }
        self.prev_joints = [self.arm.yaw, self.arm.shoulder, self.arm.elbow];
        let kin = self.cfg.kin();
        let base = self.arm.solve(&kin, target);
        let mut j = [base.yaw, base.shoulder, base.elbow];
        for i in 0..3 {
            j[i] +=
                (a[i] as f64 * RESIDUAL_JOINT_RAD).clamp(-RESIDUAL_JOINT_RAD, RESIDUAL_JOINT_RAD);
        }
        self.arm = Arm {
            yaw: j[0],
            shoulder: j[1],
            elbow: j[2],
            roll: self.wheels.main.to_radians(),
        };
        self.ee = self.arm.fk(&kin);
        self.update_distances();

        self.exposure += (self.conc[0] + self.conc[1] + self.conc[2]) * DT;
        let mc = self.conc.iter().cloned().fold(0.0, f64::max);
        self.peak = self.peak.max(mc);

        self.judge_stages();
        self.reason = self.reason();
        self.row = self.build_row();
        self.last_action = a;

        let d_open = (self.wheels.main - om0) + (self.wheels.branch - ob0);
        let reward = 0.2 * (d_open / 180.0)
            + 0.02 * ((mc - self.prev_max_conc) / self.cfg.conc_tol)
            + if self.done_tick == Some(tick) {
                1.0
            } else if self.failed_tick.is_some() || tick + 1 >= self.max_ticks {
                -1.0
            } else {
                0.0
            };
        self.prev_max_conc = mc;

        let done =
            self.done_tick.is_some() || self.failed_tick.is_some() || tick + 1 >= self.max_ticks;
        self.tick += 1;
        StepOut {
            obs: self.observe(),
            reward,
            done,
            stage: self.stage.min(3),
            reason: self.reason.clone(),
        }
    }

    fn tick(&self) -> u64 {
        self.tick
    }
    fn max_ticks(&self) -> u64 {
        self.max_ticks
    }
    fn done_tick(&self) -> Option<u64> {
        self.done_tick
    }
    fn failed_tick(&self) -> Option<u64> {
        self.failed_tick
    }
    fn verdict(&self) -> String {
        Leak2Scene::verdict(self)
    }
    fn row_json(&self) -> String {
        self.row.clone()
    }

    fn summary_json(&self) -> String {
        let stages: Vec<String> = (0..3)
            .map(|i| {
                format!(
                    "{{\"id\":\"{}\",\"name\":\"{}\",\"ok\":{},\"done_tick\":{}}}",
                    LEAK2_STAGES[i].id,
                    LEAK2_STAGES[i].name,
                    self.stage > i,
                    self.stage_done_at[i]
                        .map(|t| t.to_string())
                        .unwrap_or_else(|| "null".into())
                )
            })
            .collect();
        format!(
            "{{\"schema\":\"oriera.hazard-valve.summary/1\",\"scene\":\"leak2\",\
             \"preset\":\"{}\",\"seed\":{},\"ticks\":{},\"duration_s\":{:.3},\
             \"done_tick\":{},\"done_s\":{},\"peak_conc_mg_m3\":{:.4},\
             \"exposure_mg_s_m3\":{:.3},\"fan_on\":{},\"presses\":{},\
             \"stage_reached\":{},\"stages\":[{}],\"verdict\":\"{}\",\
             \"outcome\":\"{}\",\"failure_kind\":{},\"advice\":\"{}\",\
             \"peak_ppm\":[{:.3},{:.3},{:.3}],\"worst_peak_ppm\":{:.3}}}",
            self.preset.name(),
            self.sc.seed,
            self.tick,
            self.tick as f64 * DT,
            self.done_tick
                .map(|t| t.to_string())
                .unwrap_or_else(|| "null".into()),
            self.done_tick
                .map(|t| format!("{:.3}", t as f64 * DT))
                .unwrap_or_else(|| "null".into()),
            self.peak,
            self.exposure,
            self.fan_on,
            self.presses,
            self.stage,
            stages.join(","),
            self.verdict(),
            self.outcome_str(),
            if self.failed_tick.is_some() {
                "\"torque_exceeded\"".to_string()
            } else {
                "null".to_string()
            },
            self.advice(),
            self.peak_layer[0],
            self.peak_layer[1],
            self.peak_layer[2],
            self.peak_layer.iter().cloned().fold(0.0, f64::max)
        )
    }

    fn meta_json(&self, _preset: &str) -> String {
        // 页面要的几何/阈值/物质常数都在这里；`scene` 让回放页知道该画第二套东西。
        let v = self.cfg.layer_volumes();
        format!(
            concat!(
                "{{\"schema\":\"oriera.scene.trace/1\",\"scene\":\"leak2\",",
                "\"model_note\":\"三层分区模型（低 0–0.8 m / 中 0.8–1.8 m / 高 1.8 m 以上），非 CFD，层间交换系数为标定占位\",",
                "\"judge\":\"断源（两阀≤5° ∧ 总流量≤额定5%）→ 通风（风机在转 ∧ 三层最差层 ≤ 内控 0.35 ppm）→ 撤离（安全位），三段各连续保持 2.0 s\",",
                "\"spec\":{{",
                "\"scene\":\"leak2\",\"version\":\"leak2/2\",\"preset\":\"{}\",",
                "\"obs_version\":\"{}\",\"act_version\":\"{}\",",
                "\"substance\":\"Cl2\",\"mw\":{:.1},\"molar_vol\":{:.2},\"ppm_per_mg\":{:.6},",
                "\"thr_idlh_ppm\":{:.2},\"thr_stel_ppm\":{:.2},\"thr_ctrl_ppm\":{:.2},\"conc_tol_ppm\":{:.4},",
                "\"time_scale\":{:.1},",
                "\"layer_h\":[{:.2},{:.2},{:.2}],\"layer_volume\":[{:.3},{:.3},{:.3}],",
                "\"k_lm\":{:.4},\"k_mh\":{:.4},\"fan_mix\":{:.2},",
                "\"q_main\":{:.4},\"q_branch\":{:.4},\"q_rated\":{:.4},",
                "\"c_source\":{:.1},\"volume\":{:.1},\"lambda\":{:.4},\"fan_k\":{:.4},",
                "\"conc_tol\":{:.3},\"open_tol\":{:.1},\"dt\":{:.10},\"hold_ticks\":{},",
                "\"seed\":{},\"fan_presses\":{},\"fan_delay_ticks\":{},",
                "\"stiction_branch\":{},\"torque_budget_branch\":{},",
                "\"safe_pos\":[{:.3},{:.3},{:.3}],\"safe_clearance\":{:.3},\"safe_radius\":{:.3},",
                "\"wheel_center\":[{:.3},{:.3},{:.3}],\"wheel_radius\":{:.3},",
                "\"branch_center\":[{:.3},{:.3},{:.3}],\"branch_radius\":{:.3},",
                "\"switch_pos\":[{:.3},{:.3},{:.3}],",
                "\"l1\":{:.3},\"l2\":{:.3},\"wrist\":{:.3}}}}}"
            ),
            self.preset.name(),
            LEAK2_SPEC.obs.version,
            LEAK2_SPEC.act.version,
            CL2_MW,
            MOLAR_VOL,
            MOLAR_VOL / CL2_MW,
            IDLH_PPM,
            STEL_PPM,
            CTRL_PPM,
            mg_to_ppm(self.cfg.conc_tol),
            TIME_SCALE,
            self.cfg.layer_h[0],
            self.cfg.layer_h[1],
            self.cfg.layer_h[2],
            v[0],
            v[1],
            v[2],
            self.cfg.k_lm,
            self.cfg.k_mh,
            self.cfg.fan_mix,
            self.cfg.q_main,
            self.cfg.q_branch,
            self.cfg.q_total(),
            self.cfg.c_source,
            self.cfg.room_volume,
            self.cfg.decay_lambda,
            self.cfg.fan_k,
            self.cfg.conc_tol,
            self.cfg.open_tol_deg,
            DT,
            HOLD_TICKS,
            self.sc.seed,
            self.cfg.fan_presses,
            self.cfg.fan_delay_ticks,
            if self.cfg.stiction_branch.is_finite() {
                format!("{:.1}", self.cfg.stiction_branch)
            } else {
                "null".into()
            },
            if self.cfg.torque_budget_branch.is_finite() {
                format!("{:.1}", self.cfg.torque_budget_branch)
            } else {
                "null".into()
            },
            self.cfg.safe_pos[0],
            self.cfg.safe_pos[1],
            self.cfg.safe_pos[2],
            self.cfg.clearance_main,
            self.cfg.safe_radius,
            self.cfg.main_center[0],
            self.cfg.main_center[1],
            self.cfg.main_center[2],
            self.cfg.main_radius,
            self.cfg.branch_center[0],
            self.cfg.branch_center[1],
            self.cfg.branch_center[2],
            self.cfg.branch_radius,
            self.cfg.switch_pos[0],
            self.cfg.switch_pos[1],
            self.cfg.switch_pos[2],
            self.cfg.l1,
            self.cfg.l2,
            self.cfg.wrist
        )
    }
}

impl Leak2Scene {
    fn reset_home(&mut self, kin: &HazardConfig) {
        self.home = self.arm.fk(kin);
        self.prev_joints = [self.arm.yaw, self.arm.shoulder, self.arm.elbow];
    }

    fn update_distances(&mut self) {
        self.d_safe = dist(self.ee, self.cfg.safe_pos);
        self.d_wheel_main = dist(self.ee, self.cfg.main_center);
        self.d_wheel_branch = dist(self.ee, self.cfg.branch_center);
    }

    fn outcome_str(&self) -> &'static str {
        if self.failed_tick.is_some() {
            "failed"
        } else if self.done_tick.is_some() {
            "success"
        } else {
            "incomplete"
        }
    }

    fn advice(&self) -> String {
        if self.failed_tick.is_some() {
            "撤离并封控，等待维修介入：支路阀已扭矩超限，继续处置没有意义".to_string()
        } else {
            String::new()
        }
    }

    fn verdict(&self) -> String {
        if self.failed_tick.is_some() {
            return format!(
                "处置失败：支路阀扭矩超限，无法关闭（开度 {:.1}°）；建议撤离并封控，等待维修介入",
                self.wheels.branch
            );
        }
        match self.done_tick {
            Some(t) => format!("处置完成 @ {:.1} s（tick {t}）", t as f64 * DT),
            None => format!(
                "{:.0} s 预算内未完成：{}",
                self.tick as f64 * DT,
                self.reason
            ),
        }
    }

    fn build_row(&self) -> String {
        let stages: Vec<String> = (0..3)
            .map(|i| {
                format!(
                    "{{\"id\":\"{}\",\"name\":\"{}\",\"ok\":{},\"holdS\":{:.6}}}",
                    LEAK2_STAGES[i].id,
                    LEAK2_STAGES[i].name,
                    self.stage > i,
                    self.hold[i] as f64 * DT
                )
            })
            .collect();
        let max_open = self.wheels.main.max(self.wheels.branch);
        format!(
            concat!(
                "{{\"tick\":{},\"t\":{:.6},\"phase\":\"{}\",",
                "\"open\":{:.6},\"openB\":{:.6},\"openMax\":{:.6},",
                "\"flow\":{:.8},\"flowMain\":{:.8},\"flowBranch\":{:.8},",
                "\"conc\":[{:.6},{:.6},{:.6}],",
                "\"concPpm\":[{:.4},{:.4},{:.4}],\"worst\":{},\"worstPpm\":{:.4},",
                "\"ee\":[{:.6},{:.6},{:.6}],\"arm\":[{:.6},{:.6},{:.6}],",
                "\"grip\":{},\"fan\":{},\"presses\":{},",
                "\"torqueUsed\":{:.2},\"torqueLeft\":{},\"seized\":{},",
                "\"dSafe\":{:.6},\"dWheelM\":{:.6},\"dWheelB\":{:.6},",
                "\"holdS\":{:.6},\"stage\":{},\"stageName\":\"{}\",\"stages\":[{}],",
                "\"okOpen\":{},\"okFlow\":{},\"okConc\":{},\"okSafe\":{},",
                "\"done\":{},\"reason\":\"{}\"}}"
            ),
            self.tick,
            self.tick as f64 * DT,
            self.phase.name(),
            self.wheels.main,
            self.wheels.branch,
            max_open,
            self.flow_main + self.flow_branch,
            self.flow_main,
            self.flow_branch,
            self.conc[0],
            self.conc[1],
            self.conc[2],
            mg_to_ppm(self.conc[0]),
            mg_to_ppm(self.conc[1]),
            mg_to_ppm(self.conc[2]),
            worst_layer(&self.conc, self.cfg.conc_tol)
                .map(|i| i.to_string())
                .unwrap_or_else(|| "null".into()),
            mg_to_ppm(self.conc.iter().cloned().fold(0.0, f64::max)),
            self.ee[0],
            self.ee[1],
            self.ee[2],
            self.arm.yaw,
            self.arm.shoulder,
            self.arm.elbow,
            self.grip != Grip::None,
            self.fan_on,
            self.presses,
            self.torque_used_branch,
            if self.cfg.torque_budget_branch.is_finite() {
                format!(
                    "{:.2}",
                    (self.cfg.torque_budget_branch - self.torque_used_branch).max(0.0)
                )
            } else {
                "null".into()
            },
            self.seized,
            self.d_safe,
            self.d_wheel_main,
            self.d_wheel_branch,
            self.hold[self.stage.min(2)] as f64 * DT,
            self.stage.min(3),
            LEAK2_STAGES[self.stage.min(2)].name,
            stages.join(","),
            self.wheels.main <= self.cfg.open_tol_deg
                && self.wheels.branch <= self.cfg.open_tol_deg,
            (self.flow_main + self.flow_branch) <= self.cfg.flow_frac_tol * self.cfg.q_total(),
            self.conc.iter().all(|c| *c <= self.cfg.conc_tol),
            self.d_safe <= self.cfg.safe_radius,
            self.done_tick.is_some(),
            self.reason.replace('"', "\\\""),
        )
    }

    fn observe(&self) -> Vec<f32> {
        let mut o = [0.0f32; OBS2_DIM];
        o[0] = self.arm.yaw as f32;
        o[1] = self.arm.shoulder as f32;
        o[2] = self.arm.elbow as f32;
        o[3] = self.arm.roll as f32;
        for i in 0..3 {
            o[4 + i] = (o[i] - self.prev_joints[i] as f32) * 60.0;
        }
        o[7] = (self.wheels.main / 90.0) as f32;
        o[8] = (self.wheels.branch / 90.0) as f32;
        o[9] = match self.grip {
            Grip::None => 0.0,
            Grip::Main => 0.5,
            Grip::Branch => 1.0,
        };
        o[10] = ((self.flow_main + self.flow_branch) / self.cfg.q_total()) as f32;
        o[11] = self.fan_on as u8 as f32;
        o[12] = self.presses as f32 / 4.0;
        for i in 0..3 {
            o[13 + i] = (self.conc[i] / 10.0) as f32;
        }
        let mc = self.conc.iter().cloned().fold(0.0, f64::max);
        o[16] = (mc / 10.0) as f32;
        o[17] = (1.0 - self.tick as f64 / self.max_ticks as f64) as f32;
        o[18..22].copy_from_slice(&self.last_action[..ACT2_DIM]);
        o[22] = self.phase.index() as f32 / 12.0;
        o[23] = self.stage as f32;
        for i in 0..3 {
            o[24 + i] = (self.hold[i] as f64 / HOLD_TICKS as f64) as f32;
        }
        o[27] = (self.d_safe / self.cfg.safe_radius) as f32;
        o[28] = (self.d_wheel_main / self.cfg.clearance_main) as f32;
        o[29] = (self.d_wheel_branch / self.cfg.clearance_branch) as f32;
        o[30] = ((self.sc.open_main0 - self.sc.slew * self.turn_elapsed_main as f64 * DT).max(0.0)
            - self.wheels.main) as f32
            / 10.0;
        o[31] = ((self.sc.open_branch0 - self.sc.slew * self.turn_elapsed_branch as f64 * DT)
            .max(0.0)
            - self.wheels.branch) as f32
            / 10.0;
        let removal = self.cfg.decay_lambda + if self.fan_on { self.cfg.fan_k } else { 0.0 };
        let need = if mc > self.cfg.conc_tol {
            (mc / self.cfg.conc_tol).ln() / removal
        } else {
            0.0
        };
        let remain = (self.max_ticks - self.tick) as f64 * DT;
        o[32] = (need / remain.max(1e-6)) as f32;
        o[33] = (self.exposure / 1000.0) as f32;
        o[34] = (self.peak / 10.0) as f32;
        o[35] = (self.tick as f64 / self.max_ticks as f64) as f32;
        let tm = (self.sc.open_main0 - self.sc.slew * self.turn_elapsed_main as f64 * DT).max(0.0);
        let tb =
            (self.sc.open_branch0 - self.sc.slew * self.turn_elapsed_branch as f64 * DT).max(0.0);
        o[36] = (tm / 90.0) as f32;
        o[37] = (tb / 90.0) as f32;
        for i in 0..3 {
            o[38 + i] = (self.conc[i] / self.cfg.conc_tol).min(4.0) as f32;
        }
        o[41] = (self.presses as f64 / self.cfg.fan_presses.max(1) as f64) as f32;
        o[42] = (self.wheels.main.max(self.wheels.branch) / 90.0) as f32;
        o[43] = ((self.d_wheel_main / self.cfg.clearance_main)
            .min(self.d_wheel_branch / self.cfg.clearance_branch)) as f32;
        // 支路阀还剩多少扭矩预算（没有预算上限时给 1.0）+ 是否已经卡死
        o[44] = if self.cfg.torque_budget_branch.is_finite() {
            ((self.cfg.torque_budget_branch - self.torque_used_branch)
                / self.cfg.torque_budget_branch)
                .clamp(0.0, 1.0) as f32
        } else {
            1.0
        };
        o[45] = self.seized as u8 as f32;
        o.to_vec()
    }
}

// ---------------------------------------------------------------------------
// 规格
// ---------------------------------------------------------------------------

const O2: &[FieldSpec] = &[
    FieldSpec {
        name: "yaw",
        unit: "rad",
    },
    FieldSpec {
        name: "shoulder",
        unit: "rad",
    },
    FieldSpec {
        name: "elbow",
        unit: "rad",
    },
    FieldSpec {
        name: "roll",
        unit: "rad",
    },
    FieldSpec {
        name: "yaw_rate",
        unit: "rad/s",
    },
    FieldSpec {
        name: "shoulder_rate",
        unit: "rad/s",
    },
    FieldSpec {
        name: "elbow_rate",
        unit: "rad/s",
    },
    FieldSpec {
        name: "open_main_frac",
        unit: "1",
    },
    FieldSpec {
        name: "open_branch_frac",
        unit: "1",
    },
    FieldSpec {
        name: "grip",
        unit: "0=none,0.5=main,1=branch",
    },
    FieldSpec {
        name: "flow_total_frac",
        unit: "1",
    },
    FieldSpec {
        name: "fan_on",
        unit: "bool",
    },
    FieldSpec {
        name: "presses",
        unit: "1",
    },
    FieldSpec {
        name: "conc_low",
        unit: "mg/m3",
    },
    FieldSpec {
        name: "conc_mid",
        unit: "mg/m3",
    },
    FieldSpec {
        name: "conc_high",
        unit: "mg/m3",
    },
    FieldSpec {
        name: "conc_max",
        unit: "mg/m3",
    },
    FieldSpec {
        name: "budget_left",
        unit: "1",
    },
    FieldSpec {
        name: "last_a0",
        unit: "1",
    },
    FieldSpec {
        name: "last_a1",
        unit: "1",
    },
    FieldSpec {
        name: "last_a2",
        unit: "1",
    },
    FieldSpec {
        name: "last_a3",
        unit: "1",
    },
    FieldSpec {
        name: "phase",
        unit: "1",
    },
    FieldSpec {
        name: "stage",
        unit: "0..3",
    },
    FieldSpec {
        name: "hold_cut",
        unit: "1",
    },
    FieldSpec {
        name: "hold_vent",
        unit: "1",
    },
    FieldSpec {
        name: "hold_exit",
        unit: "1",
    },
    FieldSpec {
        name: "d_safe_ratio",
        unit: "1",
    },
    FieldSpec {
        name: "d_wheel_main_ratio",
        unit: "1",
    },
    FieldSpec {
        name: "d_wheel_branch_ratio",
        unit: "1",
    },
    FieldSpec {
        name: "lag_main",
        unit: "deg",
    },
    FieldSpec {
        name: "lag_branch",
        unit: "deg",
    },
    FieldSpec {
        name: "decay_need",
        unit: "1",
    },
    FieldSpec {
        name: "exposure",
        unit: "mg*s/m3",
    },
    FieldSpec {
        name: "peak",
        unit: "mg/m3",
    },
    FieldSpec {
        name: "time_frac",
        unit: "1",
    },
    FieldSpec {
        name: "script_open_main",
        unit: "deg",
    },
    FieldSpec {
        name: "script_open_branch",
        unit: "deg",
    },
    FieldSpec {
        name: "conc_low_ratio",
        unit: "1",
    },
    FieldSpec {
        name: "conc_mid_ratio",
        unit: "1",
    },
    FieldSpec {
        name: "conc_high_ratio",
        unit: "1",
    },
    FieldSpec {
        name: "press_progress",
        unit: "1",
    },
    FieldSpec {
        name: "open_max_frac",
        unit: "1",
    },
    FieldSpec {
        name: "clearance_margin",
        unit: "1",
    },
    FieldSpec {
        name: "torque_left_frac",
        unit: "1",
    },
    FieldSpec {
        name: "branch_seized",
        unit: "bool",
    },
];

const A2: &[FieldSpec] = &[
    FieldSpec {
        name: "d_yaw",
        unit: "rad",
    },
    FieldSpec {
        name: "d_shoulder",
        unit: "rad",
    },
    FieldSpec {
        name: "d_elbow",
        unit: "rad",
    },
    FieldSpec {
        name: "d_open",
        unit: "deg",
    },
];

pub static LEAK2_STAGES: [StageSpec; 3] = [
    StageSpec {
        id: "cut",
        name: "断源",
        criteria: &["主阀 ≤ 5°", "支路阀 ≤ 5°", "总流量 ≤ 额定 5%"],
    },
    StageSpec {
        id: "vent",
        name: "通风",
        criteria: &["风机在转", "三层最差层 ≤ 内控 0.35 ppm（≈1.0 mg/m³）"],
    },
    StageSpec {
        id: "exit",
        name: "撤离",
        criteria: &["在安全位", "离主阀 ≥ 0.30 m", "离支阀 ≥ 0.26 m"],
    },
];

static LEAK2_STAGE_SLICE: &[StageSpec] = &LEAK2_STAGES;

pub static LEAK2_SPEC: SceneSpec = SceneSpec {
    id: "leak2",
    version: "leak2/2",
    name: "二次泄漏 + 通风联动（关主阀 → 启风机 → 关支路阀 → 撤离）",
    obs: VecSpec {
        version: "leak2.obs/2",
        fields: O2,
    },
    act: VecSpec {
        version: "leak2.act/1",
        fields: A2,
    },
    stages: LEAK2_STAGE_SLICE,
    hold_ticks: HOLD_TICKS,
    max_ticks: MAX_TICKS,
    presets: &["normal", "stuck_branch", "fan_late", "branch_seized"],
    model_note: "三层分区（低 0–0.8 m / 中 0.8–1.8 m / 高 1.8 m 以上）集中参数模型，非 CFD，层间交换系数为标定占位",
};

#[cfg(test)]
mod tests {
    use super::*;

    fn run(preset: Preset2, seed: u64) -> (Option<u64>, usize, [u64; 3], String) {
        let mut env = Leak2Scene::new(preset);
        env.reset(seed);
        loop {
            let out = env.step(&[0.0; ACT2_DIM]);
            if out.done {
                break;
            }
        }
        (env.done_tick(), env.stage, env.hold, env.row.clone())
    }

    #[test]
    fn deterministic_same_seed() {
        let mut a = Leak2Scene::new(Preset2::Normal);
        let mut b = Leak2Scene::new(Preset2::Normal);
        a.reset(11);
        b.reset(11);
        let mut rows_a = Vec::new();
        let mut rows_b = Vec::new();
        for _ in 0..400 {
            let oa = a.step(&[0.1, -0.2, 0.05, -0.3]);
            let _ob = b.step(&[0.1, -0.2, 0.05, -0.3]);
            rows_a.push(a.row_json());
            rows_b.push(b.row_json());
            assert_eq!(oa.obs.len(), OBS2_DIM);
            if oa.done {
                break;
            }
        }
        assert_eq!(rows_a, rows_b);
    }

    #[test]
    fn stages_are_sequential_and_reported() {
        let (done, stage, _, _) = run(Preset2::Normal, 7);
        assert!(done.is_some(), "normal 起步档应该能做完");
        assert_eq!(stage, 3);
        // 段序：断源一定早于通风早于撤离
        let mut env = Leak2Scene::new(Preset2::Normal);
        env.reset(7);
        while !env.step(&[0.0; ACT2_DIM]).done {}
        let t = env.stage_done_at;
        assert!(t[0].unwrap() < t[1].unwrap());
        assert!(t[1].unwrap() < t[2].unwrap());
    }

    #[test]
    fn three_world_presets_finish_on_nominal_seed() {
        for p in [Preset2::Normal, Preset2::StuckBranch, Preset2::FanLate] {
            let (done, stage, _, verdict) = run(p, 7);
            assert!(done.is_some(), "{} 在 seed 7 没做完：{verdict}", p.name());
            assert_eq!(stage, 3);
        }
    }

    #[test]
    fn branch_seized_is_terminal_not_timeout() {
        let mut env = Leak2Scene::new(Preset2::BranchSeized);
        env.reset(7);
        while !env.step(&[0.0; ACT2_DIM]).done {}
        assert!(env.done_tick().is_none(), "卡死档不许算成处置完成");
        let ft = env.failed_tick().expect("卡死档必须有终局失败时刻");
        assert!(ft < env.max_ticks, "终局失败不许落在预算末尾");
        assert!(env.seized, "支路阀应该已被判卡死");
        let v = Leak2Scene::verdict(&env);
        assert!(v.contains("扭矩超限"), "理由要说明为什么不能继续：{v}");
        assert!(v.contains("建议撤离并封控"), "理由要给建议：{v}");
        assert!(v.contains("开度"), "理由要给当前开度：{v}");
    }

    #[test]
    fn vent_reason_names_the_worst_layer_in_ppm() {
        let mut env = Leak2Scene::new(Preset2::Normal);
        env.reset(7);
        // 摆到第 2 段、风机在转、只有中区超标：理由必须点名「中区」并给差值（ppm）
        env.stage = 1;
        env.fan_on = true;
        env.conc = [0.20, 2.0, 0.10];
        let r = env.reason();
        assert!(r.contains("中区"), "没点名层：{r}");
        assert!(r.contains("ppm"), "没用 ppm：{r}");
        assert!(r.contains("还差"), "没给差值：{r}");
        assert!(!r.contains("低区"), "点错层：{r}");
    }

    #[test]
    fn three_layers_are_ordered_before_vent() {
        let mut env = Leak2Scene::new(Preset2::Normal);
        env.reset(7);
        let c = env.conc;
        // 源在低区、氯气比空气重 → 开局低区浓度最高
        assert!(c[0] > c[1] && c[1] > c[2], "分层不对：{c:?}");
        assert!(c[2] > 0.0, "高区不该是 0（层间交换）");
    }
}
