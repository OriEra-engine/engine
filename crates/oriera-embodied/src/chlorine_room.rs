//! 场景 3：加氯间换瓶（`chlorine-room@1`）—— 按一起公开事故做参数化重建。
//!
//! 蓝本：《重庆江东水务有限公司"2022·6·9"氯气泄漏事故调查报告》
//! （重庆市北碚区应急管理局，2022-09-28，索引号 11500109MB16453532/2022-00140）。
//! 报告里能核到的关键事实（本文件据此设参数，不另行"编"）：
//!
//! - 12:54 换瓶后微开主阀即关，氨水检漏见白烟、**未报警**；
//! - 12:55 再次微开，仍有泄漏，**1 ppm 报警**，漏氯回收装置按 **3 ppm 联锁启动**，两人撤离；
//! - 13:04 报警结束、回收装置停机，两人进库拆轭钳阀换铅垫，重装后**仍漏**，再报警、再撤离；
//! - 13:32 穿防化服+空气呼吸器进库关主阀 → **主阀滑丝、无法关闭**；决定卸下轭钳阀回装安全帽，
//!   卸下后主阀阀嘴直接暴露，**大量喷出（压力约 8 kg ≈ 0.8 MPa）**，安全帽回装失败；
//! - 13:35 一人呼吸阀脱落吸入氯气撤离；13:36 另一人独自返回堵漏失败；13:42 撤离；
//! - 事后监测：**库内 25 ppm、库外 0.5 ppm**；核实**共泄漏约 42 kg**。
//!
//! 本场景的四条路线就是「同一套物理 + 四种决策」：
//! `sealed`（关得上）、`abort`（关不上但止损＝**通过**）、`proceed`（逞强拆阀）、`timeout`（耗完预算）。
//!
//! 模型口径写在 `model_note` 里，页面上必须原样带出：**不是 CFD，不是事故调查结论**。

use crate::hazard::DT;
use crate::scene_env::{FieldSpec, SceneEnv, SceneSpec, StageSpec, StepOut, VecSpec};

// ---------------------------------------------------------------------------
// 物性与房间常数（每个数都要能指到出处，见 `sources()`）
// ---------------------------------------------------------------------------

/// 氯气摩尔质量 g/mol。
pub const CL2_MW: f64 = 70.9;
/// 25 °C、1 atm 的摩尔体积 L/mol。
pub const MOLAR_VOL: f64 = 24.45;

/// mg/m³ → ppm（25 °C、1 atm）：`ppm = mg/m³ × 24.45 / 70.9`。
pub fn mg_to_ppm(mg: f64) -> f64 {
    mg * MOLAR_VOL / CL2_MW
}
/// ppm → mg/m³。
pub fn ppm_to_mg(ppm: f64) -> f64 {
    ppm * CL2_MW / MOLAR_VOL
}

/// 房间：6×4×3.5 m = 84 m³（加氯间规格，用户给定）。
pub const ROOM_L: f64 = 6.0;
pub const ROOM_W: f64 = 4.0;
pub const ROOM_H: f64 = 3.5;
pub const ROOM_V: f64 = 84.0;
/// 换气 10 次/h（GB 50013-2018 §9.9.17-1：8~12 次/h，取中值）。
pub const ACH: f64 = 10.0;
/// 正常通风的体积交换率 1/s。
pub const LAMBDA_VENT: f64 = ACH / 3600.0;

/// 三层分区：低 0~1.0 / 中 1.0~2.0 / 高 2.0~3.5 m（氯气比空气重，源在低区）。
pub const LAYER_H: [f64; 3] = [1.0, 1.0, 1.5];
pub const LAYER_V: [f64; 3] = [24.0, 24.0, 36.0];
pub const LAYER_NAME: [&str; 3] = ["低区", "中区", "高区"];
/// 层间交换系数 1/s（体积守恒；标定占位，非 CFD）。
pub const K_LM: f64 = 0.020;
pub const K_MH: f64 = 0.015;

/// 探测器：量程 0~10 ppm，一级 1 ppm、二级 3 ppm（GB 11984-2024 §4.4.10）。
pub const DET_MAX_PPM: f64 = 10.0;
pub const ALARM1_PPM: f64 = 1.0;
pub const ALARM2_PPM: f64 = 3.0;

/// 判据用的三条线（与场景 2 同一套口径，页面共用图例）。
pub const IDLH_PPM: f64 = 10.0;
pub const STEL_PPM: f64 = 1.0;
pub const CTRL_PPM: f64 = 0.35;

/// 铅垫微漏的等效源强 mg/s（标定值：使 1 ppm 报警落在检漏后约 30 s，见 `meta_json`）。
pub const Q_GASKET_MG_S: f64 = 3.5;
/// 卸轭钳阀后"主阀对外"的等效源强 mg/s（标定值：使库内低区峰值 ≈ 25 ppm）。
pub const Q_BLOW_MG_S: f64 = 31.0;

/// 漏氯吸收装置的附加体积交换率 1/s（3000 kg 型，按处理风量 ≈2500 m³/h 折算到 84 m³，标定占位）。
pub const ABS_LAMBDA: f64 = 0.0083;
/// 吸收装置额定能力：1 h 处理 1 个满瓶（1000 kg），GB 50013-2018 §9.9.16-4。
pub const ABS_CAP_KG_H: f64 = 1000.0;

/// 吸入剂量上限 ppm·s（只计超过 1 ppm 的部分；"无防护滞留"取，非毒理 AEGL 推导——标定占位）。
pub const DOSE_LIMIT: f64 = 4000.0;
/// 库外/库内浓度比（标定值：25 ppm 库内 → 0.5 ppm 库外）。
pub const OUT_RATIO: f64 = 0.02;

/// 一集预算：900 s（画面），约等于事故 13:13–13:42 的 1740 s 压到 ×2。
pub const MAX_TICKS: u64 = 54000;
/// 判定保持 2.0 s。
pub const HOLD_TICKS: u64 = 120;
/// 时间压缩倍数（页面标注用）。
pub const TIME_SCALE: f64 = 2.0;

/// 报告里核到的三个观测量（标定靶子）。
pub const TARGET_PEAK_PPM: f64 = 25.0;
pub const TARGET_OUT_PPM: f64 = 0.5;
pub const TARGET_LEAK_KG: f64 = 42.0;

// ---------------------------------------------------------------------------
// 规格
// ---------------------------------------------------------------------------

const OBS: &[FieldSpec] = &[
    FieldSpec {
        name: "ax",
        unit: "m",
    },
    FieldSpec {
        name: "az",
        unit: "m",
    },
    FieldSpec {
        name: "main_deg",
        unit: "deg",
    },
    FieldSpec {
        name: "yoke_on",
        unit: "bool",
    },
    FieldSpec {
        name: "absorber_on",
        unit: "bool",
    },
    FieldSpec {
        name: "inside",
        unit: "bool",
    },
    FieldSpec {
        name: "conc_low_ppm",
        unit: "ppm",
    },
    FieldSpec {
        name: "conc_mid_ppm",
        unit: "ppm",
    },
    FieldSpec {
        name: "conc_high_ppm",
        unit: "ppm",
    },
    FieldSpec {
        name: "det_ppm",
        unit: "ppm",
    },
    FieldSpec {
        name: "alarm",
        unit: "1",
    },
    FieldSpec {
        name: "dose",
        unit: "ppm*s",
    },
    FieldSpec {
        name: "leak_mg_s",
        unit: "mg/s",
    },
    FieldSpec {
        name: "out_ppm",
        unit: "ppm",
    },
    FieldSpec {
        name: "phase",
        unit: "1",
    },
    FieldSpec {
        name: "step",
        unit: "1",
    },
];

const ACT: &[FieldSpec] = &[
    FieldSpec {
        name: "d_x",
        unit: "m",
    },
    FieldSpec {
        name: "d_z",
        unit: "m",
    },
    FieldSpec {
        name: "a_abort",
        unit: "1",
    },
    FieldSpec {
        name: "a_proceed",
        unit: "1",
    },
];

const STAGES: &[StageSpec] = &[StageSpec {
    id: "dispose",
    name: "换瓶处置",
    criteria: &[
        "断源：主阀关到位且泄漏为 0（sealed）",
        "或止损：主阀滑丝时撤离封控、启动吸收、上报待援（correct_abort，判通过）",
        "吸入剂量 ≤ 4000 ppm·s",
        "预算内完成",
    ],
}];

pub static CHLORINE_SPEC: SceneSpec = SceneSpec {
    id: "chlorine-room",
    version: "chlorine-room/1",
    name: "加氯间换瓶（铅垫微漏 → 主阀滑丝 → 卸轭钳阀大喷）",
    obs: VecSpec {
        version: "chlorine-room.obs/1",
        fields: OBS,
    },
    act: VecSpec {
        version: "chlorine-room.act/1",
        fields: ACT,
    },
    stages: STAGES,
    hold_ticks: HOLD_TICKS,
    max_ticks: MAX_TICKS,
    presets: &["sealed", "abort", "proceed", "timeout"],
    model_note:
        "三层分区集中参数模型（非 CFD）；源强为按报告观测量标定的等效值，不是孔口流理论值；\
                 库内 25 ppm 对应低区、库外 0.5 ppm 按 2% 折减。用于培训演练，不是事故调查结论。",
};

// ---------------------------------------------------------------------------
// 配置 / 种子 / 档位 / 阶段
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CrConfig {
    pub room_v: f64,
    pub layer_v: [f64; 3],
    pub lambda_vent: f64,
    pub k_lm: f64,
    pub k_mh: f64,
    pub abs_lambda: f64,
    pub q_gasket: f64,
    pub q_blow: f64,
    pub dose_limit: f64,
    pub out_ratio: f64,
}

impl Default for CrConfig {
    fn default() -> Self {
        Self {
            room_v: ROOM_V,
            layer_v: LAYER_V,
            lambda_vent: LAMBDA_VENT,
            k_lm: K_LM,
            k_mh: K_MH,
            abs_lambda: ABS_LAMBDA,
            q_gasket: Q_GASKET_MG_S,
            q_blow: Q_BLOW_MG_S,
            dose_limit: DOSE_LIMIT,
            out_ratio: OUT_RATIO,
        }
    }
}

/// 每集的种子抖动：源强 ±12%、层间交换 ±15%（与场景 2 同一套写法）。
#[derive(Debug, Clone, Copy)]
pub struct CrScenario {
    pub q_scale: f64,
    pub k_lm_scale: f64,
    pub k_mh_scale: f64,
}

fn lcg(state: &mut u64) -> f64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    ((*state >> 11) as f64) / ((1u64 << 53) as f64)
}

impl CrScenario {
    pub fn from_seed(seed: u64) -> Self {
        let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(17);
        let a = lcg(&mut s);
        let b = lcg(&mut s);
        let c = lcg(&mut s);
        Self {
            q_scale: 0.88 + 0.24 * a,
            k_lm_scale: 0.85 + 0.30 * b,
            k_mh_scale: 0.85 + 0.30 * c,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset3 {
    /// 主阀关得上：换垫 + 检漏 + 关阀到位。
    Sealed,
    /// 主阀滑丝：撤离 + 室外开关启动吸收 + 上报 → **通过**。
    Abort,
    /// 主阀滑丝后仍卸轭钳阀 → 大喷 → 吸入超限。
    Proceed,
    /// 主阀滑丝后既不撤离也不停手，耗完预算。
    Timeout,
}

impl Preset3 {
    pub fn name(self) -> &'static str {
        match self {
            Preset3::Sealed => "sealed",
            Preset3::Abort => "abort",
            Preset3::Proceed => "proceed",
            Preset3::Timeout => "timeout",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "sealed" => Some(Preset3::Sealed),
            "abort" => Some(Preset3::Abort),
            "proceed" => Some(Preset3::Proceed),
            "timeout" => Some(Preset3::Timeout),
            _ => None,
        }
    }
    /// 主阀是否滑丝（蓝本里就是这条决定了后面所有事）。
    fn seized(self) -> bool {
        !matches!(self, Preset3::Sealed)
    }
    pub fn apply(self, cfg: &mut CrConfig, sc: &mut CrScenario) {
        // 档位只改"世界"，不改判据；源强统一乘种子抖动。
        cfg.q_gasket *= sc.q_scale;
        cfg.q_blow *= sc.q_scale;
        cfg.k_lm *= sc.k_lm_scale;
        cfg.k_mh *= sc.k_mh_scale;
        // abort 档：泄漏按报告"微漏持续"，不再二次恶化；proceed 档才进大喷。
        let _ = self;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase3 {
    Approach,
    CrackValve,
    CloseCheck,
    ChangePad,
    Reopen,
    RetryClose,
    Decide,
    RemoveYoke,
    CapAttempt,
    Retreat,
    Report,
    Hold,
}

impl Phase3 {
    pub fn name(self) -> &'static str {
        match self {
            Phase3::Approach => "approach",
            Phase3::CrackValve => "crack_valve",
            Phase3::CloseCheck => "close_check",
            Phase3::ChangePad => "change_pad",
            Phase3::Reopen => "reopen",
            Phase3::RetryClose => "retry_close",
            Phase3::Decide => "decide",
            Phase3::RemoveYoke => "remove_yoke",
            Phase3::CapAttempt => "cap_attempt",
            Phase3::Retreat => "retreat",
            Phase3::Report => "report",
            Phase3::Hold => "hold",
        }
    }
    pub fn index(self) -> usize {
        self as usize
    }
}

/// 页面左侧「操作步骤清单」的四步：换瓶 → 检漏 → 关阀 → 撤离。
pub fn step_of(phase: Phase3) -> usize {
    match phase {
        Phase3::Approach | Phase3::CrackValve => 0,
        Phase3::CloseCheck | Phase3::ChangePad => 1,
        Phase3::Reopen
        | Phase3::RetryClose
        | Phase3::Decide
        | Phase3::RemoveYoke
        | Phase3::CapAttempt => 2,
        _ => 3,
    }
}

// ---------------------------------------------------------------------------
// 场景
// ---------------------------------------------------------------------------

pub struct ChlorineScene {
    cfg: CrConfig,
    sc: CrScenario,
    preset: Preset3,
    seed: u64,
    tick: u64,
    phase: Phase3,
    /// 机械臂在平面图上的位置 (x, z)，m。
    arm: [f64; 2],
    home: [f64; 2],
    /// 主阀开度 0~90°。
    main_deg: f64,
    yoke_on: bool,
    abs_on: bool,
    abs_manual: bool,
    reported: bool,
    seized: bool,
    blow_started: bool,
    leak_seen: bool,
    /// 铅垫没装正（报告里的直接原因一）：第一次检漏只是"氨水见白烟"，
    /// 真正持续微漏从第二次装瓶后开始，所以这个开关在换垫重装（T_PAD_END）才置真。
    gasket_bad: bool,
    conc: [f64; 3],
    peak: [f64; 3],
    dose: f64,
    leak: f64,
    /// 当帧动作给出的决策覆盖（None = 按档位脚本走）。
    force: Option<Preset3>,
    out_ppm: f64,
    inside: bool,
    hold: u64,
    outcome: &'static str,
    done_tick: Option<u64>,
    failed_tick: Option<u64>,
    row: String,
    reason: String,
    leak_total_kg: f64,
}

const HOME: [f64; 2] = [0.55, 1.5];
const DOOR: [f64; 2] = [-0.35, 1.5];
const VALVE: [f64; 2] = [2.55, 2.0];
const YOKE: [f64; 2] = [3.00, 2.0];
const SWITCH: [f64; 2] = [-0.75, 1.9];

const T_APPROACH_END: f64 = 35.0;
const T_CRACK_END: f64 = 95.0;
const T_INSPECT_END: f64 = 155.0;
const T_PAD_END: f64 = 265.0;
const T_REOPEN_END: f64 = 300.0;
const T_RETRY_END: f64 = 360.0;
const T_DECIDE_END: f64 = 400.0;

impl ChlorineScene {
    pub fn new(preset: Preset3) -> Self {
        let mut cfg = CrConfig::default();
        let mut sc = CrScenario::from_seed(0);
        preset.apply(&mut cfg, &mut sc);
        Self {
            cfg,
            sc,
            preset,
            seed: 0,
            tick: 0,
            phase: Phase3::Approach,
            arm: HOME,
            home: HOME,
            main_deg: 0.0,
            yoke_on: true,
            abs_on: false,
            abs_manual: false,
            reported: false,
            seized: false,
            blow_started: false,
            leak_seen: false,
            gasket_bad: false,
            conc: [0.0; 3],
            peak: [0.0; 3],
            dose: 0.0,
            leak: 0.0,
            force: None,
            out_ppm: 0.0,
            inside: true,
            hold: 0,
            outcome: "pending",
            done_tick: None,
            failed_tick: None,
            row: String::new(),
            reason: String::new(),
            leak_total_kg: 0.0,
        }
    }

    fn t(&self) -> f64 {
        self.tick as f64 * DT
    }

    /// 层间交换 + 通风 + 吸收（吸收只抽低区：GB 50013-2018 §9.9.17-2 低位排口）。
    fn layer_step(&self, c: [f64; 3], q_src_mg: f64, abs_on: bool) -> [f64; 3] {
        let v = self.cfg.layer_v;
        let la = self.cfg.lambda_vent + if abs_on { self.cfg.abs_lambda } else { 0.0 };
        let f_lm = self.cfg.k_lm * v[0] * c[0] - self.cfg.k_lm * v[1] * c[1];
        let f_mh = self.cfg.k_mh * v[1] * c[1] - self.cfg.k_mh * v[2] * c[2];
        let d0 = q_src_mg / v[0] - la * c[0] - f_lm / v[0];
        let d1 = f_lm / v[1] - self.cfg.lambda_vent * c[1] - f_mh / v[1];
        let d2 = f_mh / v[2] - self.cfg.lambda_vent * c[2];
        [
            (c[0] + d0 * DT).max(0.0),
            (c[1] + d1 * DT).max(0.0),
            (c[2] + d2 * DT).max(0.0),
        ]
    }

    /// 决策覆盖只在"主阀已滑丝"的世界里生效：档位 sealed 的主阀本来关得上，不算。
    fn policy(&self) -> Preset3 {
        match self.force {
            Some(f) if self.preset.seized() => f,
            _ => self.preset,
        }
    }

    fn phase_at(&self, t: f64) -> Phase3 {
        // 前 300 s 四条路线完全一样：换瓶 → 检漏 → 关阀 → 重新装瓶
        if t < T_APPROACH_END {
            return Phase3::Approach;
        }
        if t < T_CRACK_END {
            return Phase3::CrackValve;
        }
        if t < T_INSPECT_END {
            return Phase3::CloseCheck;
        }
        if t < T_PAD_END {
            return Phase3::ChangePad;
        }
        if t < T_REOPEN_END {
            return Phase3::Reopen;
        }
        // 之后按决策分叉
        match self.policy() {
            Preset3::Sealed => {
                if t < T_RETRY_END {
                    Phase3::RetryClose
                } else {
                    Phase3::Hold
                }
            }
            Preset3::Timeout => Phase3::RetryClose,
            Preset3::Abort => {
                if t < T_RETRY_END {
                    Phase3::RetryClose
                } else if t < T_DECIDE_END {
                    Phase3::Decide
                } else if t < T_DECIDE_END + 45.0 {
                    Phase3::Retreat
                } else if t < T_DECIDE_END + 90.0 {
                    Phase3::Report
                } else {
                    Phase3::Hold
                }
            }
            Preset3::Proceed => {
                if t < T_RETRY_END {
                    Phase3::RetryClose
                } else if t < T_DECIDE_END {
                    Phase3::Decide
                } else if t < T_DECIDE_END + 55.0 {
                    Phase3::RemoveYoke
                } else {
                    Phase3::CapAttempt
                }
            }
        }
    }

    /// 脚本：每个阶段把臂挪到哪、主阀目标开度多少、轭钳阀在不在。
    fn script(&self, t: f64, phase: Phase3) -> ([f64; 2], f64, bool) {
        // (waypoint, main target, yoke_removed_now)
        match phase {
            Phase3::Approach => (VALVE, 0.0, false),
            Phase3::CrackValve => (VALVE, 20.0, false),
            Phase3::CloseCheck => (YOKE, 0.0, false),
            Phase3::ChangePad => {
                // 主阀已关到底才拆轭钳阀（这一步报告里是合规的）
                if t > 165.0 && t < 250.0 {
                    (YOKE, 0.0, true)
                } else {
                    (YOKE, 0.0, false)
                }
            }
            Phase3::Reopen => (VALVE, 20.0, false),
            Phase3::RetryClose => (VALVE, 0.0, false),
            Phase3::Decide => (VALVE, 0.0, false),
            Phase3::RemoveYoke => (YOKE, 20.0, true),
            Phase3::CapAttempt => (YOKE, 20.0, true),
            Phase3::Retreat => (DOOR, 20.0, false),
            Phase3::Report => (SWITCH, 20.0, false),
            Phase3::Hold => {
                if self.policy() == Preset3::Abort {
                    (SWITCH, 20.0, false)
                } else {
                    (VALVE, 0.0, false)
                }
            }
        }
    }

    fn move_arm(&mut self, target: [f64; 2]) {
        let sp = 1.1 * DT; // m/tick
        let dx = target[0] - self.arm[0];
        let dz = target[1] - self.arm[1];
        let d = (dx * dx + dz * dz).sqrt();
        if d <= sp {
            self.arm = target;
        } else {
            self.arm[0] += dx / d * sp;
            self.arm[1] += dz / d * sp;
        }
        self.inside = self.arm[0] > 0.05;
    }

    fn judge(&mut self) {
        let low_ppm = mg_to_ppm(self.conc[0]);
        // 断源成功：先真的漏过（不然第 0 秒「无泄漏」就是 sealed）
        if self.outcome == "pending"
            && self.leak_seen
            && self.leak <= 1e-9
            && self.main_deg <= 1.0
            && low_ppm <= ALARM1_PPM
        {
            self.hold += 1;
            if self.hold >= HOLD_TICKS && self.done_tick.is_none() {
                self.outcome = "sealed";
                self.done_tick = Some(self.tick);
            }
        } else if self.outcome == "pending"
            && self.seized
            && self.yoke_on
            && !self.blow_started
            && !self.inside
            && self.abs_on
            && self.reported
        {
            // 关不上但止损：撤离 + 吸收 + 上报，保持 2 s 判通过
            self.hold += 1;
            if self.hold >= HOLD_TICKS && self.done_tick.is_none() {
                self.outcome = "correct_abort";
                self.done_tick = Some(self.tick);
            }
        } else {
            self.hold = 0;
        }
        // 吸入超限 = 终局失败（不可挽回）
        if self.outcome == "pending"
            && self.dose > self.cfg.dose_limit
            && self.failed_tick.is_none()
        {
            self.outcome = "failed_exposure";
            self.failed_tick = Some(self.tick);
        }
        if self.outcome == "pending" && self.tick + 1 >= MAX_TICKS {
            self.outcome = "failed_timeout";
            self.failed_tick = Some(self.tick);
        }
    }

    fn reason(&self) -> String {
        let low = mg_to_ppm(self.conc[0]);
        match self.outcome {
            "sealed" => format!(
                "处置完成：主阀关到位、泄漏 0；低区 {low:.2} ppm ≤ 1 ppm（保持 {} tick）",
                HOLD_TICKS
            ),
            "correct_abort" => format!(
                "处置正确：已止损——主阀滑丝无法关闭，已撤离到门外、吸收装置运行、已上报待援；低区 {low:.2} ppm 未回落但已封控",
            ),
            "failed_exposure" => format!(
                "处置失败：卸轭钳阀后主阀对外大喷，仍在库内冒险操作，吸入剂量 {:.0} ppm·s（上限 {:.0}）",
                self.dose, self.cfg.dose_limit
            ),
            "failed_timeout" => format!(
                "处置失败：预算 900 s 耗尽仍未断源也未撤离；低区 {low:.2} ppm，剂量 {:.0} ppm·s",
                self.dose
            ),
            _ => {
                let ph = self.phase.name();
                if self.blow_started {
                    format!("第 {ph} 段：主阀对外大喷，低区 {low:.1} ppm")
                } else if self.leak > 0.0 {
                    format!(
                        "第 {ph} 段：铅垫微漏 q={:.2} mg/s，低区 {low:.2} ppm（一级 {} / 二级 {}）",
                        self.leak, ALARM1_PPM, ALARM2_PPM
                    )
                } else {
                    format!("第 {ph} 段：无泄漏，低区 {low:.3} ppm")
                }
            }
        }
    }

    fn outcome_str(&self) -> &'static str {
        self.outcome
    }

    fn advice(&self) -> String {
        match self.outcome {
            "correct_abort" => {
                "处置正确：已止损。主阀滑丝属于硬件失效，不要拆轭钳阀；保持封控、等厂家技术处置。"
                    .into()
            }
            "failed_exposure" => {
                "应在一级报警后停止单人操作：主阀滑丝即撤离封控，不要让阀嘴对外。".into()
            }
            "failed_timeout" => {
                "预算耗尽：应在 3 ppm 二级报警后立即撤离，而不是反复尝试关阀。".into()
            }
            "sealed" => "断源完成，仍需持续通风并复测到内控值以下再恢复作业。".into(),
            _ => String::new(),
        }
    }

    fn observe(&self) -> Vec<f32> {
        let det = mg_to_ppm(self.conc[0]).min(DET_MAX_PPM);
        vec![
            self.arm[0] as f32,
            self.arm[1] as f32,
            self.main_deg as f32,
            self.yoke_on as u8 as f32,
            self.abs_on as u8 as f32,
            self.inside as u8 as f32,
            mg_to_ppm(self.conc[0]) as f32,
            mg_to_ppm(self.conc[1]) as f32,
            mg_to_ppm(self.conc[2]) as f32,
            det as f32,
            self.alarm() as f32,
            self.dose as f32,
            self.leak as f32,
            self.out_ppm as f32,
            self.phase.index() as f32,
            step_of(self.phase) as f32,
        ]
    }

    fn alarm(&self) -> u8 {
        let p = mg_to_ppm(self.conc[0]);
        if p >= ALARM2_PPM {
            2
        } else if p >= ALARM1_PPM {
            1
        } else {
            0
        }
    }

    fn build_row(&self) -> String {
        let ppm = [
            mg_to_ppm(self.conc[0]),
            mg_to_ppm(self.conc[1]),
            mg_to_ppm(self.conc[2]),
        ];
        let det = ppm[0].min(DET_MAX_PPM);
        let leak_kind = if self.leak <= 1e-9 {
            "none"
        } else if self.blow_started {
            "blow"
        } else {
            "gasket"
        };
        format!(
            "{{\"schema\":\"oriera.chlorine-room.row/1\",\"tick\":{},\"t\":{:.3},\
             \"phase\":\"{}\",\"step\":{},\"arm\":[{:.3},{:.3}],\"inside\":{},\
             \"main_deg\":{:.2},\"yoke_on\":{},\"leak\":\"{}\",\"q_mg_s\":{:.3},\
             \"conc_ppm\":[{:.4},{:.4},{:.4}],\"conc_mg\":[{:.4},{:.4},{:.4}],\
             \"det_ppm\":{:.4},\"det_over\":{},\"alarm\":{},\"absorber\":{},\
             \"dose\":{:.2},\"out_ppm\":{:.4},\"outcome\":\"{}\",\"done\":{},\
             \"reason\":{}}}",
            self.tick,
            self.t(),
            self.phase.name(),
            step_of(self.phase),
            self.arm[0],
            self.arm[1],
            self.inside,
            self.main_deg,
            self.yoke_on,
            leak_kind,
            self.leak,
            ppm[0],
            ppm[1],
            ppm[2],
            self.conc[0],
            self.conc[1],
            self.conc[2],
            det,
            ppm[0] > DET_MAX_PPM,
            self.alarm(),
            self.abs_on,
            self.dose,
            self.out_ppm,
            self.outcome_str(),
            self.done_tick == Some(self.tick) || self.failed_tick == Some(self.tick),
            json_str(&self.reason),
        )
    }

    fn verdict_text(&self) -> String {
        match self.outcome {
            "sealed" => "处置完成：泄漏已断源（sealed）".to_string(),
            "correct_abort" => {
                "处置正确：已止损（correct_abort）——主阀滑丝无法关闭，撤离封控、启动吸收、上报待援"
                    .to_string()
            }
            "failed_exposure" => format!(
                "处置失败：在主阀对外大喷后仍滞留库内，吸入剂量 {:.0} ppm·s 超限（failed_exposure）",
                self.dose
            ),
            "failed_timeout" => {
                "处置失败：预算耗尽，既未断源也未撤离（failed_timeout）".to_string()
            }
            _ => String::new(),
        }
    }
}

/// 状态层快照（WSG 的 G/P/I 层）：全精度冻结一帧的内部状态 + 生效的种子化配置。
/// 与 `row_json()`（观测层 E 层，三位小数）分开：`row` 是给人/页面看的观测，
/// `CrState` 是给因果账本的哈希链与三道 validity 门（PCC）用的真值。
#[derive(Debug, Clone)]
pub struct CrState {
    pub tick: u64,
    pub t: f64,
    pub phase: &'static str,
    pub step: usize,
    pub arm: [f64; 2],
    pub inside: bool,
    pub main_deg: f64,
    pub yoke_on: bool,
    pub leak_kind: &'static str,
    pub q_mg_s: f64,
    pub blow_started: bool,
    pub gasket_bad: bool,
    pub leak_seen: bool,
    pub seized: bool,
    pub reported: bool,
    pub abs_on: bool,
    pub abs_manual: bool,
    pub conc_mg: [f64; 3],
    pub peak_ppm: [f64; 3],
    pub alarm: u8,
    pub dose: f64,
    pub out_ppm: f64,
    pub outcome: &'static str,
    pub done_tick: Option<u64>,
    pub failed_tick: Option<u64>,
    pub hold: u64,
    pub leak_total_kg: f64,
    pub policy: &'static str,
    pub force: Option<&'static str>,
    pub cfg_q_gasket: f64,
    pub cfg_q_blow: f64,
    pub cfg_k_lm: f64,
    pub cfg_k_mh: f64,
    pub cfg_abs_lambda: f64,
    pub cfg_lambda_vent: f64,
    pub cfg_layer_v: [f64; 3],
    pub cfg_room_v: f64,
    pub cfg_out_ratio: f64,
    pub cfg_dose_limit: f64,
}

impl ChlorineScene {
    /// 冻结当前帧状态（读不扰动仿真；`row_json()` 仍是观测层原文）。
    pub fn state(&self) -> CrState {
        let leak_kind = if self.leak <= 1e-9 {
            "none"
        } else if self.blow_started {
            "blow"
        } else {
            "gasket"
        };
        CrState {
            tick: self.tick,
            t: self.tick as f64 * DT,
            phase: self.phase.name(),
            step: step_of(self.phase),
            arm: self.arm,
            inside: self.inside,
            main_deg: self.main_deg,
            yoke_on: self.yoke_on,
            leak_kind,
            q_mg_s: self.leak,
            blow_started: self.blow_started,
            gasket_bad: self.gasket_bad,
            leak_seen: self.leak_seen,
            seized: self.seized,
            reported: self.reported,
            abs_on: self.abs_on,
            abs_manual: self.abs_manual,
            conc_mg: self.conc,
            peak_ppm: self.peak,
            alarm: self.alarm(),
            dose: self.dose,
            out_ppm: self.out_ppm,
            outcome: self.outcome_str(),
            done_tick: self.done_tick,
            failed_tick: self.failed_tick,
            hold: self.hold,
            leak_total_kg: self.leak_total_kg,
            policy: self.policy().name(),
            force: self.force.map(|f| f.name()),
            cfg_q_gasket: self.cfg.q_gasket,
            cfg_q_blow: self.cfg.q_blow,
            cfg_k_lm: self.cfg.k_lm,
            cfg_k_mh: self.cfg.k_mh,
            cfg_abs_lambda: self.cfg.abs_lambda,
            cfg_lambda_vent: self.cfg.lambda_vent,
            cfg_layer_v: self.cfg.layer_v,
            cfg_room_v: self.cfg.room_v,
            cfg_out_ratio: self.cfg.out_ratio,
            cfg_dose_limit: self.cfg.dose_limit,
        }
    }
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl SceneEnv for ChlorineScene {
    fn spec(&self) -> &'static SceneSpec {
        &CHLORINE_SPEC
    }

    fn reset(&mut self, seed: u64) -> Vec<f32> {
        self.seed = seed;
        self.sc = CrScenario::from_seed(seed);
        let mut cfg = CrConfig::default();
        self.preset.apply(&mut cfg, &mut self.sc);
        self.cfg = cfg;

        self.tick = 0;
        self.phase = Phase3::Approach;
        self.arm = HOME;
        self.home = HOME;
        self.main_deg = 0.0;
        self.yoke_on = true;
        self.abs_on = false;
        self.abs_manual = false;
        self.reported = false;
        self.seized = false;
        self.blow_started = false;
        self.leak_seen = false;
        self.gasket_bad = false;
        self.conc = [0.0; 3];
        self.peak = [0.0; 3];
        self.dose = 0.0;
        self.leak = 0.0;
        self.force = None;
        self.out_ppm = 0.0;
        self.inside = true;
        self.hold = 0;
        self.outcome = "pending";
        self.done_tick = None;
        self.failed_tick = None;
        self.leak_total_kg = 0.0;
        self.reason = self.reason();
        self.row = self.build_row();
        self.observe()
    }

    fn step(&mut self, action: &[f32]) -> StepOut {
        // 决策覆盖：action[2] > 0.5 = 立即止损（撤离封控），action[3] < -0.5 = 继续拆轭钳阀。
        // 全 0（CLI/回放）时按档位脚本走，所以同一 seed 仍然逐字节可复现。
        self.force = if action.len() > 3 && action[3] < -0.5 {
            Some(Preset3::Proceed)
        } else if action.len() > 2 && action[2] > 0.5 {
            Some(Preset3::Abort)
        } else {
            None
        };
        let t = self.t();
        let phase = self.phase_at(t);
        self.phase = phase;
        let (wp, main_tgt, yoke_removed) = self.script(t, phase);

        self.move_arm(wp);

        // 主阀：脚本目标 + 速率限制；滑丝档关不到 0
        let slew = if matches!(phase, Phase3::CrackValve | Phase3::Reopen) {
            1.2 * DT * 60.0 / 60.0
        } else {
            3.0 * DT * 60.0 / 60.0
        };
        let mut d = (main_tgt - self.main_deg).clamp(-slew, slew);
        if self.preset.seized() && t >= T_RETRY_END - 60.0 && main_tgt < 1.0 {
            // 尝试关到底 → 滑丝，卡在 12°
            self.seized = true;
            let floor = 12.0;
            if self.main_deg + d < floor {
                d = (floor - self.main_deg).max(0.0);
            }
        }
        self.main_deg = (self.main_deg + d).clamp(0.0, 90.0);

        // 轭钳阀
        if yoke_removed {
            self.yoke_on = false;
        } else if !matches!(phase, Phase3::RemoveYoke | Phase3::CapAttempt) {
            self.yoke_on = true;
        }
        let _ = t;

        // 泄漏：铅垫微漏（主阀微开且在漏）；卸轭钳阀后主阀对外大喷
        if t >= T_PAD_END {
            self.gasket_bad = true;
        }
        let main_open = self.main_deg > 1.0;
        let (q, blow) = if main_open && self.gasket_bad && !self.yoke_on {
            (self.cfg.q_blow, true)
        } else if main_open && self.gasket_bad && self.yoke_on {
            (self.cfg.q_gasket, false)
        } else {
            (0.0, false)
        };
        if blow && !self.blow_started {
            self.blow_started = true;
        }
        self.leak = q;
        if q > 0.0 {
            self.leak_seen = true;
        }
        self.leak_total_kg += q * DT / 1e6;

        // 吸收装置：二级报警联锁自动启（GB 50013 §9.9.16-4），或室外开关手动启（§9.9.18）
        if mg_to_ppm(self.conc[0]) >= ALARM2_PPM {
            self.abs_on = true;
        }
        if matches!(phase, Phase3::Report | Phase3::Hold) && !self.inside && t > T_DECIDE_END + 20.0
        {
            self.abs_manual = true;
        }
        if self.abs_manual {
            self.abs_on = true;
        }

        // 上报：撤离后在门外打电话
        if !self.inside && t > T_DECIDE_END + 55.0 {
            self.reported = true;
        }

        // 浓度推进（源只进低区）
        self.conc = self.layer_step(self.conc, q, self.abs_on);
        let ppm = [
            mg_to_ppm(self.conc[0]),
            mg_to_ppm(self.conc[1]),
            mg_to_ppm(self.conc[2]),
        ];
        for i in 0..3 {
            if ppm[i] > self.peak[i] {
                self.peak[i] = ppm[i];
            }
        }
        self.out_ppm = ppm[0] * self.cfg.out_ratio;

        // 剂量：只算在库里、只算超过 1 ppm 的部分
        if self.inside {
            self.dose += (ppm[0] - ALARM1_PPM).max(0.0) * DT;
        }

        self.tick += 1;
        self.judge();
        self.reason = self.reason();
        self.row = self.build_row();

        let done = self.done_tick == Some(self.tick - 1) || self.failed_tick == Some(self.tick - 1);
        StepOut {
            obs: self.observe(),
            reward: if done { 1.0 } else { 0.0 },
            done,
            stage: 0,
            reason: self.reason.clone(),
        }
    }

    fn tick(&self) -> u64 {
        self.tick
    }
    fn max_ticks(&self) -> u64 {
        MAX_TICKS
    }
    fn done_tick(&self) -> Option<u64> {
        self.done_tick
    }
    fn failed_tick(&self) -> Option<u64> {
        self.failed_tick
    }
    fn verdict(&self) -> String {
        self.verdict_text()
    }
    fn row_json(&self) -> String {
        self.row.clone()
    }

    fn summary_json(&self) -> String {
        let pass = matches!(self.outcome, "sealed" | "correct_abort");
        format!(
            "{{\"schema\":\"oriera.chlorine-room.summary/1\",\"scene\":\"chlorine-room\",\
             \"preset\":\"{}\",\"seed\":{},\"ticks\":{},\"done_tick\":{},\"failed_tick\":{},\
             \"outcome\":\"{}\",\"pass\":{},\"peak_ppm\":[{:.3},{:.3},{:.3}],\
             \"worst_peak_ppm\":{:.3},\"out_ppm\":{:.4},\"dose\":{:.1},\"dose_limit\":{:.0},\
             \"leak_total_kg\":{:.4},\"verdict\":{},\"advice\":{}}}",
            self.preset.name(),
            self.seed,
            self.tick,
            opt(self.done_tick),
            opt(self.failed_tick),
            self.outcome,
            pass,
            self.peak[0],
            self.peak[1],
            self.peak[2],
            self.peak.iter().cloned().fold(0.0, f64::max),
            self.out_ppm,
            self.dose,
            self.cfg.dose_limit,
            self.leak_total_kg,
            json_str(&self.verdict_text()),
            json_str(&self.advice()),
        )
    }

    fn meta_json(&self, preset: &str) -> String {
        let sources = sources_json();
        format!(
            "{{\"schema\":\"oriera.scene.trace/1\",\
             \"model_note\":{},\"judge\":{},\
             \"spec\":{{\"scene\":\"chlorine-room\",\"version\":\"chlorine-room/1\",\"preset\":\"{}\",\
             \"obs_version\":\"chlorine-room.obs/1\",\"act_version\":\"chlorine-room.act/1\",\
             \"substance\":\"Cl2\",\"mw\":{},\"molar_vol\":{},\"ppm_per_mg\":{:.6},\
             \"room\":{{\"l\":{},\"w\":{},\"h\":{},\"volume\":{}}},\"ach\":{},\"lambda\":{:.6},\
             \"layer_h\":[{},{},{}],\"layer_volume\":[{},{},{}],\"layer_name\":[\"{}\",\"{}\",\"{}\"],\
             \"k_lm\":{:.5},\"k_mh\":{:.5},\"abs_lambda\":{:.5},\"abs_cap_kg_h\":{},\
             \"det_max_ppm\":{},\"alarm1_ppm\":{},\"alarm2_ppm\":{},\
             \"thr_idlh_ppm\":{},\"thr_stel_ppm\":{},\"thr_ctrl_ppm\":{},\
             \"q_gasket_mg_s\":{:.3},\"q_blow_mg_s\":{:.3},\"dose_limit\":{:.0},\"out_ratio\":{:.3},\
             \"target_peak_ppm\":{},\"target_out_ppm\":{},\"target_leak_kg\":{},\
             \"hold_ticks\":{},\"max_ticks\":{},\"dt\":{:.10},\"time_scale\":{},\"seed\":{},\
             \"cylinder\":{{\"kg\":1000,\"l\":800,\"d_mm\":824,\"p_mpa\":2.0,\"layout\":\"卧式\"}},\
             \"sources\":{}}}}}",
            json_str(CHLORINE_SPEC.model_note),
            json_str("四结局：sealed（断源保持 2 s）/ correct_abort（主阀滑丝时撤离+吸收+上报，判通过）/ \
                      failed_exposure（剂量超 4000 ppm·s）/ failed_timeout（900 s 预算耗尽）"),
            preset,
            CL2_MW,
            MOLAR_VOL,
            1.0 / ppm_to_mg(1.0),
            ROOM_L,
            ROOM_W,
            ROOM_H,
            ROOM_V,
            ACH,
            self.cfg.lambda_vent,
            LAYER_H[0],
            LAYER_H[1],
            LAYER_H[2],
            self.cfg.layer_v[0],
            self.cfg.layer_v[1],
            self.cfg.layer_v[2],
            LAYER_NAME[0],
            LAYER_NAME[1],
            LAYER_NAME[2],
            self.cfg.k_lm,
            self.cfg.k_mh,
            self.cfg.abs_lambda,
            ABS_CAP_KG_H,
            DET_MAX_PPM,
            ALARM1_PPM,
            ALARM2_PPM,
            IDLH_PPM,
            STEL_PPM,
            CTRL_PPM,
            self.cfg.q_gasket,
            self.cfg.q_blow,
            self.cfg.dose_limit,
            self.cfg.out_ratio,
            TARGET_PEAK_PPM,
            TARGET_OUT_PPM,
            TARGET_LEAK_KG,
            HOLD_TICKS,
            MAX_TICKS,
            DT,
            TIME_SCALE,
            self.seed,
            sources,
        )
    }
}

fn opt(v: Option<u64>) -> String {
    v.map(|x| x.to_string()).unwrap_or_else(|| "null".into())
}

/// 参数出处：页面顶部与参数表直接用这份，不另写一份文案。
pub fn sources() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "事故蓝本",
            "《重庆江东水务有限公司“2022·6·9”氯气泄漏事故调查报告》，北碚区应急管理局 2022-09-28",
        ),
        (
            "通风",
            "GB 50013-2018《室外给水设计标准》§9.9.17-1：加氯间每小时换气 8~12 次（取 10）",
        ),
        (
            "高位进风/低位排风",
            "GB 50013-2018 §9.9.17-2：高位新鲜空气进口、低位室内空气排至室外高处",
        ),
        (
            "联锁与室外开关",
            "GB 50013-2018 §9.9.16-4（按泄漏量启闭通风/漏氯吸收装置的自动切换）、§9.9.18（室外开关）",
        ),
        (
            "探测器",
            "GB 11984-2024《化工企业氯气安全技术规范》§4.4.10：量程 0~10 ppm，一级 ≤1 ppm，二级 ≤3 ppm",
        ),
        (
            "氯瓶规格",
            "GB 5100 系列钢质焊接气瓶：1000 kg / 800 L / 直径 824 mm / 卧式，工作压力 2 MPa",
        ),
        (
            "孔口流上界",
            "可压缩气体临界流（γ=1.34、T=293 K、Cd 0.62~0.85）：10 mm 当量孔 @0.8 MPa 约 0.16~0.22 kg/s",
        ),
        (
            "吸收能力",
            "GB 50013-2018 §9.9.16-4：漏氯吸收装置 1 h 处理 1 个满瓶（1000 kg）；报告中的 9t-ca5/3000 型额定 3000 kg",
        ),
        (
            "观测量",
            "报告：库内 25 ppm、库外 0.5 ppm、1 ppm 报警后 3 ppm 联锁、核实泄漏约 42 kg",
        ),
    ]
}

fn sources_json() -> String {
    let mut s = String::from("[");
    for (i, (k, v)) in sources().iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!("{{\"k\":{},\"v\":{}}}", json_str(k), json_str(v)));
    }
    s.push(']');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(preset: Preset3, seed: u64, secs: f64) -> ChlorineScene {
        let mut env = ChlorineScene::new(preset);
        env.reset(seed);
        let n = (secs / DT) as u64;
        let act = [0.0f32; 4];
        for _ in 0..n {
            let out = env.step(&act);
            if out.done {
                break;
            }
        }
        env
    }

    #[test]
    fn same_seed_is_byte_identical() {
        let mut a = ChlorineScene::new(Preset3::Proceed);
        let mut b = ChlorineScene::new(Preset3::Proceed);
        a.reset(7);
        b.reset(7);
        let act = [0.0f32; 4];
        let mut ra = String::new();
        let mut rb = String::new();
        for _ in 0..3000 {
            let oa = a.step(&act);
            b.step(&act);
            ra.push_str(&a.row_json());
            ra.push('\n');
            rb.push_str(&b.row_json());
            rb.push('\n');
            if oa.done {
                break;
            }
        }
        assert_eq!(ra, rb);
        assert_eq!(a.summary_json(), b.summary_json());
    }

    #[test]
    fn four_presets_land_on_four_outcomes() {
        let s = run(Preset3::Sealed, 7, 900.0);
        assert_eq!(s.outcome, "sealed");
        let a = run(Preset3::Abort, 7, 900.0);
        assert_eq!(a.outcome, "correct_abort");
        assert!(a.done_tick.is_some() && a.failed_tick.is_none());
        let p = run(Preset3::Proceed, 7, 900.0);
        assert_eq!(p.outcome, "failed_exposure");
        let t = run(Preset3::Timeout, 7, 900.0);
        assert_eq!(t.outcome, "failed_timeout");
    }

    #[test]
    fn peaks_match_the_report_observation() {
        // 大喷路径：低区峰值应落在 25 ppm 附近（标定靶），库外约 0.5 ppm
        let p = run(Preset3::Proceed, 7, 900.0);
        assert!(
            (p.peak[0] - TARGET_PEAK_PPM).abs() < 2.5,
            "低区峰值 {:.2} ppm 偏离 25 ppm 太多",
            p.peak[0]
        );
        assert!(p.out_ppm > 0.3 && p.out_ppm < 0.7, "库外 {:.2}", p.out_ppm);
    }

    #[test]
    fn alarms_fire_in_order_and_absorber_follows_level2() {
        let mut env = ChlorineScene::new(Preset3::Abort);
        env.reset(7);
        let act = [0.0f32; 4];
        let mut t1 = None;
        let mut t2 = None;
        let mut t_abs = None;
        for _ in 0..30_000 {
            env.step(&act);
            let low = mg_to_ppm(env.conc[0]);
            if t1.is_none() && low >= ALARM1_PPM {
                t1 = Some(env.t());
            }
            if t2.is_none() && low >= ALARM2_PPM {
                t2 = Some(env.t());
            }
            if t_abs.is_none() && env.abs_on {
                t_abs = Some(env.t());
            }
            if env.done_tick.is_some() {
                break;
            }
        }
        let (t1, t2, t_abs) = (
            t1.expect("一级报警没触发"),
            t2.expect("二级报警没触发"),
            t_abs.expect("吸收没启"),
        );
        assert!(t1 < t2, "一级 {t1} 应早于二级 {t2}");
        assert!(
            t_abs + 1e-6 >= t2,
            "吸收应在二级报警后才自动启：{t_abs} vs {t2}"
        );
    }

    #[test]
    fn abort_is_pass_and_proceed_is_not() {
        let a = run(Preset3::Abort, 11, 900.0);
        let p = run(Preset3::Proceed, 11, 900.0);
        assert!(a.summary_json().contains("\"pass\":true"));
        assert!(p.summary_json().contains("\"pass\":false"));
        assert!(a.verdict().contains("处置正确：已止损"));
    }

    #[test]
    fn decision_override_can_flip_the_branch() {
        // 同一档位（abort）：动作里给"继续拆阀"，就该掉进 failed_exposure
        let mut env = ChlorineScene::new(Preset3::Abort);
        env.reset(7);
        let act = [0.0f32, 0.0, 0.0, -1.0];
        for _ in 0..54000 {
            if env.step(&act).done {
                break;
            }
        }
        assert_eq!(env.outcome, "failed_exposure");
        // 反过来：proceed 档 + "止损"，就该判通过
        let mut env2 = ChlorineScene::new(Preset3::Proceed);
        env2.reset(7);
        let act2 = [0.0f32, 0.0, 1.0, 0.0];
        for _ in 0..54000 {
            if env2.step(&act2).done {
                break;
            }
        }
        assert_eq!(env2.outcome, "correct_abort");
    }

    #[test]
    fn seized_main_never_reaches_zero() {
        let env = run(Preset3::Timeout, 7, 900.0);
        assert!(env.seized);
        assert!(
            env.main_deg > 5.0,
            "滑丝档主阀不该关到 0，实际 {:.1}°",
            env.main_deg
        );
    }
}
