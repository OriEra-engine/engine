//! 危化泄漏处置切片（`examples/18-hazard-valve`）的确定性内核。
//!
//! 这一支**不是**一条新判据族，也不是新物理后端：它是一台「能看、能回放、能
//! 追责」的最小机器，用来把世界引擎的一条完整链路（状态 → 判据 → 记录 → 回放）
//! 摆在一个具体场景里：
//!
//! - 一台 4-DOF 机械臂（基座偏航 / 肩 / 肘 / 腕滚转）面对一块带手轮的阀板；
//! - 手轮角就是开度，开度到流量是一阶关系（`flow = q_rated · open/90`）；
//! - 泄漏用**集中参数模型**：`dC_i/dt = q·c0·w_i/V − λ·C_i`，三个采样点各自的
//!   权重 `w_i` 只由到泄漏源的距离定；
//! - 判据是确定性谓词：开度 ≤ 5° ∧ 流量 ≤ 额定 5% ∧ 三个采样点浓度 ≤ 阈值 ∧
//!   机械臂在安全位，四条**连续保持 2 秒**（120 tick）才算处置完成。
//!
//! 三条硬性约束，写在这里也写进页面：
//!
//! 1. **确定性**：全 f64、无浮点噪声、无系统时间、无 RNG 之外的随机源；同一
//!    seed 两次跑出来的记录逐字节相同（`hazard_valve` 的 `determinism` 测试钉住）。
//! 2. **不许假装是 CFD**：浓度是三个标量常微分方程，没有网格、没有对流项、没有
//!    空间分辨率；权重 `w_i` 是「离源越远衰减越快」的经验核，不是流场解。
//! 3. **模型不参与判定**：判据只读 `(openness, flow, conc, ee)`，这四项都是
//!    状态量；判定使用的那份代码里没有任何模型内部参数（摩擦、时间常数都不参与）。

/// 仿真步长（s）。60 Hz 与引擎其它切片一致。
pub const DT: f64 = 1.0 / 60.0;
/// 一集的 tick 上限（s × 60）：90 s 够走完「关上 → 等浓度降下来 → 撤到安全位」。
pub const MAX_TICKS: u64 = 90 * 60;
/// 判据要求四条同时成立并连续保持的 tick 数（2.0 s）。
pub const HOLD_TICKS: u64 = 120;

/// 场景与模型的全部常量。颜色、尺度、阈值都在这里，页面读的是同一份
/// （`trace.meta.spec`），不许页面自己另写一套。
#[derive(Debug, Clone, Copy)]
pub struct HazardConfig {
    /// 额定流量（m³/s，全开时）。
    pub q_rated: f64,
    /// 泄漏介质在源处的质量浓度（mg/m³）。
    pub c_source: f64,
    /// 房间体积（m³）。
    pub room_volume: f64,
    /// 通风/沉降一阶衰减系数（1/s）。
    pub decay_lambda: f64,
    /// 判定阈值：开度（deg）。
    pub open_tol_deg: f64,
    /// 判定阈值：流量占额定的比例。
    pub flow_frac_tol: f64,
    /// 判定阈值：任一采样点浓度（mg/m³）。
    pub conc_tol: f64,
    /// 安全位（世界系，m）与到位半径（m）。
    pub safe_pos: [f64; 3],
    pub safe_radius: f64,
    /// 判据 4 的另一半：末端到阀板中心的距离必须 ≥ 该值（真的退开了）。
    pub safe_clearance: f64,
    /// 手轮中心与半径（世界系，m）。
    pub wheel_center: [f64; 3],
    pub wheel_radius: f64,
    /// 上/前臂长与腕偏移（m）。
    pub l1: f64,
    pub l2: f64,
    pub wrist: f64,
    /// 阀杆锈死：一次抓握最多能拧动多少度就得松手重抓（`INFINITY` = 不卡）。
    /// nominal 是 `INFINITY`，所以这条在默认档里是死代码，不改任何数。
    pub stiction_budget_deg: f64,
    /// 逐 tick 理由里的保持窗是否按 2 位小数 + 差多少 tick 打印。
    /// 默认 false：nominal 的理由串因此与加档位之前逐字节一致（入库 trace 不能动）。
    pub precise_hold: bool,
}

impl Default for HazardConfig {
    fn default() -> Self {
        Self {
            q_rated: 0.02,
            c_source: 5_000.0,
            room_volume: 60.0,
            decay_lambda: 0.12,
            open_tol_deg: 5.0,
            flow_frac_tol: 0.05,
            conc_tol: 1.0,
            safe_pos: [0.02, 0.0, 0.66],
            safe_radius: 0.08,
            safe_clearance: 0.30,
            wheel_center: [0.44, 0.0, 0.40],
            wheel_radius: 0.09,
            l1: 0.32,
            l2: 0.28,
            wrist: 0.06,
            stiction_budget_deg: f64::INFINITY,
            precise_hold: false,
        }
    }
}

/// 每集随 seed 抖一点初值与摩擦——「同 seed 同集、不同 seed 不同集」的口径。
/// 用仓库既有的 LCG（与 embodied 的 `Lcg` 同形），只取几个标量。
#[derive(Debug, Clone, Copy)]
pub struct Scenario {
    pub seed: u64,
    /// 阀门初始开度（deg），90° 附近 ±2°。
    pub open0_deg: f64,
    /// 手轮摩擦折减（0.85–1.0）：关得越紧越慢。
    pub friction: f64,
    /// 三个采样点的空间权重（离泄漏源越近越大）。
    pub weights: [f64; 3],
    /// 泄漏源是否已开：开局即泄漏（处置从现在开始）。
    pub policy_slew_deg_s: f64,
    /// 关阀时间窗的倍率：卡涩档要留出「卡住—松手—重抓」的余量（nominal = 1.0）。
    pub turn_window_scale: f64,
}

fn lcg(state: &mut u64) -> f64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    // 取高 24 bit → [0,1)
    ((*state >> 40) as f64) / ((1u64 << 24) as f64)
}

impl Scenario {
    pub fn from_seed(seed: u64) -> Self {
        let mut s = seed ^ 0x9E37_79B9_7F4A_7C15;
        let jitter = |s: &mut u64, lo: f64, hi: f64| lo + (hi - lo) * lcg(s);
        let w0 = jitter(&mut s, 0.95, 1.05);
        let w1 = jitter(&mut s, 0.68, 0.76);
        let w2 = jitter(&mut s, 0.46, 0.54);
        Self {
            seed,
            open0_deg: 90.0 + (lcg(&mut s) - 0.5) * 4.0,
            friction: jitter(&mut s, 0.85, 1.0),
            weights: [w0, w1, w2],
            policy_slew_deg_s: jitter(&mut s, 12.0, 14.0),
            turn_window_scale: 1.0,
        }
    }
}

/// 4-DOF 机械臂的关节角。俯仰在 x-z 平面内，偏航绕 z。
#[derive(Debug, Clone, Copy, Default)]
pub struct Arm {
    pub yaw: f64,
    pub shoulder: f64,
    pub elbow: f64,
    /// 腕滚转：抓住手轮时它就是手轮角（同一根轴的两种描述）。
    pub roll: f64,
}

impl Arm {
    /// 末端位置（世界系）。yaw 只把平面臂转到目标方位角。
    pub fn fk(&self, cfg: &HazardConfig) -> [f64; 3] {
        let r = cfg.l1 * self.shoulder.cos()
            + cfg.l2 * (self.shoulder + self.elbow).cos()
            + cfg.wrist * (self.shoulder + self.elbow).cos();
        let z = cfg.l1 * self.shoulder.sin()
            + cfg.l2 * (self.shoulder + self.elbow).sin()
            + cfg.wrist * (self.shoulder + self.elbow).sin();
        [r * self.yaw.cos(), r * self.yaw.sin(), z]
    }

    /// 平面两连杆 IK：给 (r, z) 求肩/肘。够不到时夹到可达边界（诚实退化，
    /// 不报错、不抖）——策略里所有目标点都在可达范围内，这一支只在极端 seed 用。
    pub fn solve(&self, cfg: &HazardConfig, target: [f64; 3]) -> Arm {
        let r = (target[0] * target[0] + target[1] * target[1]).sqrt();
        let yaw = target[1].atan2(target[0]);
        let l1 = cfg.l1;
        let l2 = cfg.l2 + cfg.wrist;
        let d = (r * r + target[2] * target[2])
            .sqrt()
            .clamp(1e-6, l1 + l2 - 1e-6);
        let cos_elbow = ((d * d - l1 * l1 - l2 * l2) / (2.0 * l1 * l2)).clamp(-1.0, 1.0);
        let elbow = -cos_elbow.acos(); // 肘朝下（负角），与场景图一致
        let shoulder = target[2].atan2(r) - (l2 * elbow.sin()).atan2(l1 + l2 * elbow.cos());
        Arm {
            yaw,
            shoulder,
            elbow,
            roll: self.roll,
        }
    }
}

/// 难度档：同一个场景的三条参数轴，不改场景、不改判据、不新开目录。
///
/// - `nominal`：默认，等于加参数之前的那份（`stiction = ∞`、`λ = 0.12`）——
///   入库的 seed 7 trace 因此逐字节不变；
/// - `stiff`：阀杆锈死，一次抓握最多拧 7.5° 就卡住，得松手重抓（约 11 次）；
/// - `novent`：通风失效，`λ` 降到 1/4，浓度在 90 s 预算内降不到阈值；
/// - `compound`：卡涩 + 通风失效 + 泄漏源偏向 1 号采样点；
/// - `marginal`：通风打折到「刚好赶上」那一条线（`λ` 见 [`Preset::MARGINAL_LAMBDA`]），
///   同一批 seed 里成功失败都有。
///
/// 判定代码一个字没动：档位只改**世界**，不改**尺子**。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Nominal,
    Stiff,
    Novent,
    Compound,
    Marginal,
}

impl Preset {
    /// `marginal` 的通风系数：由 λ 扫描定出来的那条线（见 PR 说明），不是拍的。
    pub const MARGINAL_LAMBDA: f64 = 0.0444;

    pub fn parse(name: &str) -> Option<Preset> {
        match name {
            "nominal" => Some(Preset::Nominal),
            "stiff" => Some(Preset::Stiff),
            "novent" => Some(Preset::Novent),
            "compound" => Some(Preset::Compound),
            "marginal" => Some(Preset::Marginal),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Preset::Nominal => "nominal",
            Preset::Stiff => "stiff",
            Preset::Novent => "novent",
            Preset::Compound => "compound",
            Preset::Marginal => "marginal",
        }
    }

    /// 把档位作用到世界参数上。`Nominal` 是恒等变换。
    pub fn apply(self, cfg: &mut HazardConfig, sc: &mut Scenario) {
        match self {
            Preset::Nominal => {}
            Preset::Stiff => {
                // 每抓一次最多拧 7.5°（原来 15° 是 5 次重抓，7.5° 翻到 11 次）。
                // 注意方向：budget 是「单次抓握能拧多少度」，调**大**反而更省事。
                cfg.stiction_budget_deg = 7.5;
                sc.turn_window_scale = 5.0;
            }
            Preset::Novent => {
                cfg.decay_lambda *= 0.25;
            }
            Preset::Compound => {
                cfg.stiction_budget_deg = 12.0;
                cfg.decay_lambda *= 0.25;
                // 泄漏源挪向 1 号采样点：近点更浓、远点更淡。
                sc.weights = [
                    sc.weights[0] * 1.35,
                    sc.weights[1] * 0.55,
                    sc.weights[2] * 0.35,
                ];
                sc.turn_window_scale = 3.0;
            }
            Preset::Marginal => {
                cfg.decay_lambda = Self::MARGINAL_LAMBDA;
                // 这一档的失败是「差几 tick」，1 位小数会把 1.98 s 抹成 2.0 s。
                cfg.precise_hold = true;
            }
        }
    }
}

/// 手轮上角度 `phi`（deg）处的抓取点：轮面在 x-z 平面内，轴沿 y。
pub fn rim_point(cfg: &HazardConfig, phi_deg: f64) -> [f64; 3] {
    let p = phi_deg.to_radians();
    [
        cfg.wheel_center[0] + cfg.wheel_radius * p.cos(),
        cfg.wheel_center[1],
        cfg.wheel_center[2] + cfg.wheel_radius * p.sin(),
    ]
}

/// 每 tick 的完整读数——这就是「可回放」的单位：一集的所有行按 tick 顺序落盘，
/// 页面拖时间轴就是取第 k 行。
#[derive(Debug, Clone)]
pub struct TickRecord {
    pub tick: u64,
    pub t: f64,
    /// 阀门开度（deg，0 = 全关）。
    pub openness_deg: f64,
    /// 瞬时流量（m³/s）。
    pub flow: f64,
    /// 三个采样点的浓度（mg/m³）。
    pub conc: [f64; 3],
    pub ee: [f64; 3],
    /// 关节角（rad）：yaw / shoulder / elbow——页面照着这份画臂，不自己算 IK。
    pub arm: [f64; 3],
    /// 是否抓着手轮。
    pub grip: bool,
    /// 末端到安全位的距离（m）。
    pub d_safe: f64,
    /// 末端到阀板中心的距离（m）。
    pub d_wheel: f64,
    /// 四条同时成立的累计秒数（判据的保持窗口）。
    pub hold_s: f64,
    pub ok_open: bool,
    pub ok_flow: bool,
    pub ok_conc: bool,
    pub ok_safe: bool,
    /// 处置是否已判成（本 tick 之前完成）。
    pub done: bool,
    /// 策略相位名（只用于页面显示）。
    pub phase: &'static str,
    /// 此刻没判成的理由（人话，唯一一条）。已判成时为 "处置完成"。
    pub reason: String,
}

impl TickRecord {
    pub fn all_ok(&self) -> bool {
        self.ok_open && self.ok_flow && self.ok_conc && self.ok_safe
    }

    /// 「哪一条没过」——按因果链固定顺序 开度 → 流量 → 浓度 → 安全位，报**第一条**
    /// 没过的。理由固定顺序而不是「缺口最大的那条」：流量本来就由开度定，先报开度
    /// 才是这台机器真实的因果顺序；同一条记录永远同一句理由（可回放、可对账）。
    fn reason_of(&self, cfg: &HazardConfig) -> String {
        let first_false = if !self.ok_open {
            0
        } else if !self.ok_flow {
            1
        } else if !self.ok_conc {
            2
        } else {
            3
        };
        match first_false {
            0 => format!(
                "阀开度 {:.1}°，还差 {:.1}° 才到 {:.0}°",
                self.openness_deg,
                self.openness_deg - cfg.open_tol_deg,
                cfg.open_tol_deg
            ),
            1 => format!(
                "瞬时流量 {:.4} m³/s，还超额定 {:.0}% 的上限（{:.4}）",
                self.flow,
                cfg.flow_frac_tol * 100.0,
                cfg.flow_frac_tol * cfg.q_rated
            ),
            3 => {
                if self.d_safe > cfg.safe_radius {
                    format!(
                        "机械臂还没撤到安全位（离安全位 {:.2} m，要求 ≤ {:.2}）",
                        self.d_safe, cfg.safe_radius
                    )
                } else {
                    format!(
                        "机械臂离阀板还太近（{:.2} m，要求 ≥ {:.2}）",
                        self.d_wheel, cfg.safe_clearance
                    )
                }
            }
            _ => {
                let (i, c) =
                    self.conc
                        .iter()
                        .enumerate()
                        .fold(
                            (0, f64::NEG_INFINITY),
                            |a, (i, c)| {
                                if *c > a.1 {
                                    (i, *c)
                                } else {
                                    a
                                }
                            },
                        );
                // 三位小数：判定前一刻经常是「1.002 vs 1.00」这种差点，两位会
                // 四舍五入成「1.00 要降到 1.00 以下」，读起来像判据自相矛盾。
                format!(
                    "房间浓度最高 {:.3} mg/m³（{} 号点），要降到 {:.2} 以下",
                    c,
                    i + 1,
                    cfg.conc_tol
                )
            }
        }
    }
}

/// 一集的产出：逐 tick 记录 + 结算。
pub struct Episode {
    pub rows: Vec<TickRecord>,
    /// 判定完成的 tick（`None` = 90 s 内没完成）。
    pub done_tick: Option<u64>,
    pub peak_conc: f64,
    /// 累计暴露：三个采样点浓度对时间的积分（mg·s/m³）之和。
    pub exposure: f64,
    /// 首次四条同时成立之后，是否又有一条掉回去过（中途反弹）。
    pub rebound: bool,
    /// 结算里那句话：卡在哪一条。
    pub verdict: String,
}

/// 策略相位（脚本，确定性）。只输出「手轮目标角 + 末端目标点」，
/// 不读判据——判据在 `TickRecord` 里单独算，模型不参与判定。
#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    Approach,
    Grip,
    Turn,
    /// 卡涩档专用：阀杆憋住，松手退开几帧再重抓（nominal 永不进入）。
    Recover,
    Retract,
    Hold,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Approach => "接近",
            Phase::Grip => "抓住手轮",
            Phase::Turn => "关阀",
            Phase::Recover => "松手重抓",
            Phase::Retract => "撤离",
            Phase::Hold => "保持",
        }
    }
}

// ======================= 环境接口（给训练用的 reset / step） =======================
//
// 同一份物理只在这里跑一次：`run_full` 是「零残留动作」的特例（见文件末尾）。
// 训练侧只需要 `HazardEnv::reset/step`，不碰判据代码。

/// 残留动作维数：三个臂关节角增量（rad）+ 手轮开度增量（deg）。
pub const RESIDUAL_DIM: usize = 4;

/// 观测维数。逐位含义见 [`HazardEnv::observe`]。
pub const OBS_DIM: usize = 40;

/// 残留动作的物理上限（再乘网络输出的 [-1,1]）：
/// 关节 ±0.05 rad/tick、手轮 ±1.0 °/tick。超出的部分直接裁掉。
pub const RESIDUAL_JOINT_RAD: f64 = 0.05;
const RESIDUAL_OPEN_DEG: f64 = 1.0;

/// 一步的判定信息：训练也能看见「为什么没过」。
#[derive(Debug, Clone, Copy)]
pub struct StepInfo {
    pub tick: u64,
    pub ok_open: bool,
    pub ok_flow: bool,
    pub ok_conc: bool,
    pub ok_safe: bool,
    pub hold_ticks: u64,
    pub done: bool,
    /// 预算用完了还没判成。
    pub exhausted: bool,
    pub phase: &'static str,
    pub openness_deg: f64,
    pub flow: f64,
    pub max_conc: f64,
}

pub struct StepOut {
    pub obs: [f32; OBS_DIM],
    /// 三项奖励：关度进展 + 浓度下降 + 终端（成功 +1 / 用完预算 -1）。
    pub reward: f64,
    pub done: bool,
    pub info: StepInfo,
    /// 这一帧的记录（页面、结算、验收都读它）。
    pub row: TickRecord,
}

/// 危化切片的标准环境：`reset(seed)` 开始，`step(残留动作)` 推进一 tick（1/60 s）。
pub struct HazardEnv {
    cfg: HazardConfig,
    sc: Scenario,
    /// 档位作用前的配置与档位本身：`reset` 时要按新 seed 重新作用一次
    /// （`compound` 的权重是「在当集权重上乘系数」，不能存结果）。
    base_cfg: HazardConfig,
    preset: Preset,
    max_ticks: u64,
    // 策略各段时长（tick），构造时算一次
    approach_ticks: u64,
    grip_ticks: u64,
    turn_ticks: u64,
    retract_ticks: u64,
    home: [f64; 3],
    // 状态
    tick: u64,
    arm: Arm,
    prev_joints: [f64; 3],
    openness: f64,
    flow: f64,
    conc: [f64; 3],
    bind_travel: f64,
    stall_ticks: u64,
    recover_until: u64,
    prev_open: f64,
    turn_elapsed: u64,
    hold_ticks: u64,
    seen_all_ok: bool,
    rebound: bool,
    done_tick: Option<u64>,
    exposure: f64,
    peak: f64,
    prev_max_conc: f64,
    last_action: [f32; RESIDUAL_DIM],
    // 上一帧的派生量（判据 / 观测）
    ee: [f64; 3],
    d_safe: f64,
    d_wheel: f64,
    ok_open: bool,
    ok_flow: bool,
    ok_conc: bool,
    ok_safe: bool,
    phase: Phase,
}

impl HazardEnv {
    pub fn new(cfg: &HazardConfig, sc: &Scenario, max_ticks: u64) -> Self {
        let approach_ticks = 120u64;
        let grip_ticks = 24u64;
        let turn_ticks = (((sc.open0_deg / sc.policy_slew_deg_s) * 60.0).ceil()
            * sc.turn_window_scale)
            .ceil() as u64
            + 24;
        let retract_ticks = 120u64;
        let mut env = HazardEnv {
            cfg: *cfg,
            sc: *sc,
            base_cfg: *cfg,
            preset: Preset::Nominal,
            max_ticks: max_ticks.clamp(1, MAX_TICKS),
            approach_ticks,
            grip_ticks,
            turn_ticks,
            retract_ticks,
            home: [0.0; 3],
            tick: 0,
            arm: Arm {
                yaw: 0.0,
                shoulder: 1.1,
                elbow: -0.9,
                roll: 0.0,
            },
            prev_joints: [0.0, 1.1, -0.9],
            openness: 0.0,
            flow: 0.0,
            conc: [0.0; 3],
            bind_travel: 0.0,
            stall_ticks: 0,
            recover_until: 0,
            prev_open: 0.0,
            turn_elapsed: 0,
            hold_ticks: 0,
            seen_all_ok: false,
            rebound: false,
            done_tick: None,
            exposure: 0.0,
            peak: 0.0,
            prev_max_conc: 0.0,
            last_action: [0.0; RESIDUAL_DIM],
            ee: [0.0; 3],
            d_safe: 0.0,
            d_wheel: 0.0,
            ok_open: false,
            ok_flow: false,
            ok_conc: false,
            ok_safe: false,
            phase: Phase::Approach,
        };
        env.reset_with(*cfg, *sc);
        env
    }

    /// 带档位构造：`reset(seed)` 会按新 seed 重新把档位作用一遍
    ///（`compound` 的权重是「在当集权重上乘系数」，不能存结果）。
    pub fn with_preset(cfg: &HazardConfig, sc: &Scenario, preset: Preset, max_ticks: u64) -> Self {
        let mut env = Self::new(cfg, sc, max_ticks);
        env.base_cfg = *cfg;
        env.preset = preset;
        let mut c = *cfg;
        let mut s = *sc;
        preset.apply(&mut c, &mut s);
        env.reset_with(c, s);
        env
    }

    /// 换 seed 重开；同一 seed + 同一动作序列 = 逐位相同的轨迹。
    pub fn reset(&mut self, seed: u64) {
        let mut cfg = self.base_cfg;
        let mut sc = Scenario::from_seed(seed);
        self.preset.apply(&mut cfg, &mut sc);
        self.reset_with(cfg, sc);
    }

    fn reset_with(&mut self, cfg: HazardConfig, sc: Scenario) {
        self.cfg = cfg;
        self.sc = sc;
        // 关阀窗口：卡涩档要把「卡住—松手—重抓」的时间也算进来
        //（nominal 的 scale = 1.0，乘 1.0 再 ceil 是恒等）。
        self.turn_ticks = (((self.sc.open0_deg / self.sc.policy_slew_deg_s) * 60.0).ceil()
            * self.sc.turn_window_scale)
            .ceil() as u64
            + 24;
        self.tick = 0;
        self.arm = Arm {
            yaw: 0.0,
            shoulder: 1.1,
            elbow: -0.9,
            roll: 0.0,
        };
        self.prev_joints = [self.arm.yaw, self.arm.shoulder, self.arm.elbow];
        self.home = self.arm.fk(&self.cfg);
        self.openness = self.sc.open0_deg;
        self.flow = self.cfg.q_rated * (self.openness / 90.0).clamp(0.0, 1.0);
        // 开局先把泄漏源灌到稳态（与批跑一致）。
        for i in 0..3 {
            self.conc[i] = self.flow * self.cfg.c_source * self.sc.weights[i]
                / self.cfg.room_volume
                / self.cfg.decay_lambda;
        }
        self.bind_travel = 0.0;
        self.stall_ticks = 0;
        self.recover_until = 0;
        self.prev_open = self.openness;
        self.turn_elapsed = 0;
        self.hold_ticks = 0;
        self.seen_all_ok = false;
        self.rebound = false;
        self.done_tick = None;
        self.exposure = 0.0;
        self.peak = self.conc.iter().cloned().fold(0.0, f64::max);
        self.prev_max_conc = self.peak;
        self.last_action = [0.0; RESIDUAL_DIM];
        self.phase = Phase::Approach;
        self.judge();
    }

    pub fn tick(&self) -> u64 {
        self.tick
    }
    pub fn max_ticks(&self) -> u64 {
        self.max_ticks
    }
    pub fn done_tick(&self) -> Option<u64> {
        self.done_tick
    }
    pub fn peak_conc(&self) -> f64 {
        self.peak
    }
    pub fn exposure(&self) -> f64 {
        self.exposure
    }
    pub fn hold_ticks(&self) -> u64 {
        self.hold_ticks
    }
    pub fn rebound(&self) -> bool {
        self.rebound
    }
    pub fn scenario(&self) -> &Scenario {
        &self.sc
    }
    pub fn config(&self) -> &HazardConfig {
        &self.cfg
    }

    /// 初始观测（reset 之后、第一步之前）。
    pub fn observe(&self) -> [f32; OBS_DIM] {
        let mut o = [0.0f32; OBS_DIM];
        let sc = &self.sc;
        let cfg = &self.cfg;
        o[0] = self.arm.yaw as f32;
        o[1] = self.arm.shoulder as f32;
        o[2] = self.arm.elbow as f32;
        o[3] = self.arm.roll as f32;
        for i in 0..3 {
            o[4 + i] = (o[i] - self.prev_joints[i] as f32) * 60.0; // 角速度（rad/s）
        }
        o[7] = (self.openness / 90.0) as f32;
        o[8] = if matches!(self.phase, Phase::Grip | Phase::Turn) || self.ok_flow {
            1.0
        } else {
            0.0
        };
        o[9] = (self.flow / cfg.q_rated) as f32;
        for i in 0..3 {
            o[10 + i] = (self.conc[i] / 10.0) as f32;
        }
        let mc = self.conc.iter().cloned().fold(0.0, f64::max);
        o[13] = (mc / 10.0) as f32;
        o[14] = (1.0 - self.tick as f64 / self.max_ticks as f64) as f32;
        o[15..(15 + RESIDUAL_DIM)].copy_from_slice(&self.last_action[..RESIDUAL_DIM]);
        o[19] = match self.phase {
            Phase::Approach => 0.0,
            Phase::Grip => 1.0 / 6.0,
            Phase::Turn => 2.0 / 6.0,
            Phase::Recover => 3.0 / 6.0,
            Phase::Retract => 4.0 / 6.0,
            Phase::Hold => 5.0 / 6.0,
        };
        o[20] = self.ok_open as u8 as f32;
        o[21] = self.ok_flow as u8 as f32;
        o[22] = self.ok_conc as u8 as f32;
        o[23] = self.ok_safe as u8 as f32;
        o[24] = (self.hold_ticks as f64 / HOLD_TICKS as f64) as f32;
        o[25] = (self.d_safe / cfg.safe_radius) as f32;
        o[26] = (self.d_wheel / cfg.safe_clearance) as f32;
        // 手轮落后脚本目标多少（deg / 10）：这块是「该多快转」的直接信号。
        let target_open =
            (sc.open0_deg - sc.policy_slew_deg_s * self.turn_elapsed as f64 * DT).max(0.0);
        o[27] = ((target_open - self.openness) / 10.0) as f32;
        // 当前浓度按当前 λ 衰减到阈值还要多少秒（相对剩余预算）：>1 说明按现状来不及。
        let remain = (self.max_ticks - self.tick) as f64 * DT;
        let need = if mc > cfg.conc_tol && cfg.decay_lambda > 0.0 {
            (mc / cfg.conc_tol).ln() / cfg.decay_lambda
        } else {
            0.0
        };
        o[28] = (need / remain.max(1e-6)) as f32;
        o[29] = (self.exposure / 1000.0) as f32;
        o[30] = (self.peak / 10.0) as f32;
        o[31] = (self.tick as f64 / self.max_ticks as f64) as f32;
        o[32] = (target_open / 90.0) as f32;
        for i in 0..3 {
            o[33 + i] = (self.conc[i] / cfg.conc_tol).min(4.0) as f32;
        }
        o[36] = if self.done_tick.is_some() { 1.0 } else { 0.0 };
        o[37] = self.seen_all_ok as u8 as f32;
        o[38] = (self.bind_travel / 15.0) as f32;
        o[39] = (sc.turn_window_scale - 1.0) as f32;
        o
    }

    fn phase_for(&self) -> Phase {
        let t = self.tick;
        if t < self.approach_ticks {
            Phase::Approach
        } else if t < self.approach_ticks + self.grip_ticks {
            Phase::Grip
        } else if t < self.approach_ticks + self.grip_ticks + self.turn_ticks {
            if t < self.recover_until {
                Phase::Recover
            } else {
                Phase::Turn
            }
        } else if t < self.approach_ticks + self.grip_ticks + self.turn_ticks + self.retract_ticks {
            Phase::Retract
        } else {
            Phase::Hold
        }
    }

    /// 脚本策略：只给目标（末端点、手轮目标角、抓不抓），不动状态。
    fn script(&self, phase: Phase) -> ([f64; 3], f64, bool) {
        let cfg = &self.cfg;
        let sc = &self.sc;
        match phase {
            Phase::Approach | Phase::Grip => {
                let p = rim_point(cfg, self.openness);
                let t = (self.tick as f64 / self.approach_ticks as f64).clamp(0.0, 1.0);
                (
                    [
                        self.home[0] + (p[0] - self.home[0]) * t,
                        self.home[1] + (p[1] - self.home[1]) * t,
                        self.home[2] + (p[2] - self.home[2]) * t,
                    ],
                    self.openness,
                    phase == Phase::Grip,
                )
            }
            Phase::Turn => {
                let elapsed = self.turn_elapsed as f64;
                let target_open = (sc.open0_deg - sc.policy_slew_deg_s * elapsed * DT).max(0.0);
                (rim_point(cfg, target_open), target_open, true)
            }
            Phase::Recover => (rim_point(cfg, self.openness), self.openness, false),
            Phase::Retract => {
                let t = ((self.tick - self.approach_ticks - self.grip_ticks - self.turn_ticks)
                    as f64
                    / self.retract_ticks as f64)
                    .clamp(0.0, 1.0);
                let from = rim_point(cfg, 0.0);
                (
                    [
                        from[0] + (cfg.safe_pos[0] - from[0]) * t,
                        from[1] + (cfg.safe_pos[1] - from[1]) * t,
                        from[2] + (cfg.safe_pos[2] - from[2]) * t,
                    ],
                    0.0,
                    false,
                )
            }
            Phase::Hold => (cfg.safe_pos, 0.0, false),
        }
    }

    fn judge(&mut self) {
        let cfg = &self.cfg;
        self.ok_open = self.openness <= cfg.open_tol_deg;
        self.ok_flow = self.flow <= cfg.flow_frac_tol * cfg.q_rated;
        self.ok_conc = self.conc.iter().all(|c| *c <= cfg.conc_tol);
        self.ok_safe = self.d_safe <= cfg.safe_radius && self.d_wheel >= cfg.safe_clearance;
    }

    /// 推进一 tick。残留动作 = 网络输出（已乘上限、裁过）；全零 = 纯脚本。
    pub fn step(&mut self, residual: [f32; RESIDUAL_DIM]) -> StepOut {
        let tick = self.tick;
        let phase = self.phase_for();
        let (target, wheel_target, gripping) = self.script(phase);
        let open_before = self.openness;

        // 手轮：脚本目标 + 残留开度增量，整段再按摩擦上限裁死。
        let slew = 60.0 * DT * self.sc.friction;
        let mut delta = (wheel_target - self.openness).clamp(-slew, slew);
        let ro =
            (residual[3] as f64 * RESIDUAL_OPEN_DEG).clamp(-RESIDUAL_OPEN_DEG, RESIDUAL_OPEN_DEG);
        delta = (delta + ro).clamp(-slew, slew);
        if gripping {
            if delta < 0.0 && self.cfg.stiction_budget_deg.is_finite() {
                let room = (self.cfg.stiction_budget_deg - self.bind_travel).max(0.0);
                if -delta > room {
                    delta = -room;
                }
                self.bind_travel += -delta;
            }
            self.openness += delta;
        } else {
            self.bind_travel = 0.0;
        }
        self.openness = self.openness.clamp(0.0, 90.0);
        self.flow = self.cfg.q_rated * (self.openness / 90.0).clamp(0.0, 1.0);
        for i in 0..3 {
            let influx = self.flow * self.cfg.c_source * self.sc.weights[i] / self.cfg.room_volume;
            self.conc[i] += (influx - self.cfg.decay_lambda * self.conc[i]) * DT;
            self.conc[i] = self.conc[i].max(0.0);
        }
        if phase == Phase::Turn
            && gripping
            && (self.openness - self.prev_open).abs() < 1e-12
            && wheel_target < self.openness - 0.5
        {
            self.stall_ticks += 1;
            if self.stall_ticks >= 3 {
                self.recover_until = tick + 40;
                self.stall_ticks = 0;
            }
        } else if phase == Phase::Turn {
            self.stall_ticks = 0;
        }
        if phase == Phase::Turn {
            self.turn_elapsed += 1;
        }
        self.prev_open = self.openness;

        // 臂：脚本 IK 解出来的姿态 + 残留偏移（三个关节角）。
        self.prev_joints = [self.arm.yaw, self.arm.shoulder, self.arm.elbow];
        let base = self.arm.solve(&self.cfg, target);
        let mut j = [base.yaw, base.shoulder, base.elbow];
        for i in 0..3 {
            let r = (residual[i] as f64 * RESIDUAL_JOINT_RAD)
                .clamp(-RESIDUAL_JOINT_RAD, RESIDUAL_JOINT_RAD);
            j[i] += r;
        }
        self.arm.yaw = j[0];
        self.arm.shoulder = j[1];
        self.arm.elbow = j[2];
        self.arm.roll = self.openness.to_radians();
        self.ee = self.arm.fk(&self.cfg);
        self.d_safe = dist(self.ee, self.cfg.safe_pos);
        self.d_wheel = dist(self.ee, self.cfg.wheel_center);

        self.exposure += (self.conc[0] + self.conc[1] + self.conc[2]) * DT;
        let mc = self.conc.iter().cloned().fold(0.0, f64::max);
        self.peak = self.peak.max(mc);

        self.judge();
        let all_ok = self.ok_open && self.ok_flow && self.ok_conc && self.ok_safe;
        if self.done_tick.is_none() {
            if all_ok {
                self.seen_all_ok = true;
                self.hold_ticks += 1;
                if self.hold_ticks >= HOLD_TICKS {
                    self.done_tick = Some(tick);
                }
            } else {
                if self.seen_all_ok {
                    self.rebound = true;
                }
                self.hold_ticks = 0;
            }
        }

        let reason = if self.done_tick.is_some() {
            "处置完成：四条同时成立并保持 2.0 s".to_string()
        } else if all_ok && self.cfg.precise_hold {
            format!(
                "四条都满足，保持 {:.2}/{:.1} s（差 {} tick）",
                self.hold_ticks as f64 * DT,
                HOLD_TICKS as f64 * DT,
                HOLD_TICKS - self.hold_ticks
            )
        } else if all_ok {
            format!(
                "四条都满足，保持 {:.1}/{:.1} s",
                self.hold_ticks as f64 * DT,
                HOLD_TICKS as f64 * DT
            )
        } else {
            let probe = TickRecord {
                tick,
                t: tick as f64 * DT,
                openness_deg: self.openness,
                flow: self.flow,
                conc: self.conc,
                ee: self.ee,
                arm: [self.arm.yaw, self.arm.shoulder, self.arm.elbow],
                grip: gripping || matches!(phase, Phase::Turn),
                d_safe: self.d_safe,
                d_wheel: self.d_wheel,
                hold_s: self.hold_ticks as f64 * DT,
                ok_open: self.ok_open,
                ok_flow: self.ok_flow,
                ok_conc: self.ok_conc,
                ok_safe: self.ok_safe,
                done: false,
                phase: phase.name(),
                reason: String::new(),
            };
            probe.reason_of(&self.cfg)
        };

        let row = TickRecord {
            tick,
            t: tick as f64 * DT,
            openness_deg: self.openness,
            flow: self.flow,
            conc: self.conc,
            ee: self.ee,
            arm: [self.arm.yaw, self.arm.shoulder, self.arm.elbow],
            grip: gripping || matches!(phase, Phase::Turn),
            d_safe: self.d_safe,
            d_wheel: self.d_wheel,
            hold_s: self.hold_ticks as f64 * DT,
            ok_open: self.ok_open,
            ok_flow: self.ok_flow,
            ok_conc: self.ok_conc,
            ok_safe: self.ok_safe,
            done: self.done_tick.is_some(),
            phase: phase.name(),
            reason,
        };

        // ---- 三项奖励：关度进展 / 浓度下降 / 终端 ----
        let exhausted = self.done_tick.is_none() && self.tick + 1 >= self.max_ticks;
        let r_gate = 0.2 * (open_before - self.openness) / 90.0;
        let r_air = 0.02 * ((self.prev_max_conc - mc) / self.cfg.conc_tol);
        let r_end = if self.done_tick.is_some() {
            1.0
        } else if exhausted {
            -1.0
        } else {
            0.0
        };
        let reward = r_gate + r_air + r_end;
        self.prev_max_conc = mc;

        self.tick += 1;
        self.last_action = residual;
        self.phase = phase;
        let obs = self.observe();
        let done = self.done_tick.is_some() || exhausted;

        StepOut {
            obs,
            reward,
            done,
            info: StepInfo {
                tick,
                ok_open: self.ok_open,
                ok_flow: self.ok_flow,
                ok_conc: self.ok_conc,
                ok_safe: self.ok_safe,
                hold_ticks: self.hold_ticks,
                done: self.done_tick.is_some(),
                exhausted,
                phase: phase.name(),
                openness_deg: self.openness,
                flow: self.flow,
                max_conc: mc,
            },
            row,
        }
    }
}

/// 跑一集（默认 90 s 预算）。返回的记录是唯一事实来源：页面、结算、验收都读它。
pub fn run(cfg: &HazardConfig, sc: &Scenario) -> Episode {
    run_with_budget(cfg, sc, MAX_TICKS)
}

/// 带 tick 预算的 `run`：预算内没判成时 `done_tick = None`，`verdict` 写最后那一帧
/// 卡在哪一条——「跑挂能看到卡在哪」就是靠这一支演示的（`--seconds 15`）。
pub fn run_with_budget(cfg: &HazardConfig, sc: &Scenario, max_ticks: u64) -> Episode {
    run_full(cfg, sc, max_ticks, 0)
}

/// `run_with_budget` + 「判成之后再多看 `tail_ticks`」。
///
/// pick_place 的教训：判成那一刻不等于之后还成立。这一支让一集在判成后继续
/// 跑 `tail_ticks` 个 tick（策略停在安全位、阀自锁），测试就能逐帧检查四条
/// 是否还成立、浓度是否回升。`tail_ticks = 0` 时与 `run_with_budget` 逐字节相同。
pub fn run_full(cfg: &HazardConfig, sc: &Scenario, max_ticks: u64, tail_ticks: u64) -> Episode {
    run_full_with(cfg, sc, max_ticks, tail_ticks, None)
}

/// 同上，但可以挂一份残差策略。`None` 与 `run_full` 逐字节等价。
pub fn run_full_with(
    cfg: &HazardConfig,
    sc: &Scenario,
    max_ticks: u64,
    tail_ticks: u64,
    policy: Option<&crate::hazard_policy::ResidualPolicy>,
) -> Episode {
    // 批跑 = 「残留动作恒为零」的一次 rollout：物理只在 `HazardEnv::step` 里有一份。
    let mut env = HazardEnv::new(cfg, sc, max_ticks);
    let budget = env.max_ticks();
    let mut obs = env.observe();
    let mut rows: Vec<TickRecord> = Vec::with_capacity(budget as usize);
    while env.tick() < budget {
        let act = match policy {
            Some(p) => p.act(&obs),
            None => [0.0; RESIDUAL_DIM],
        };
        let out = env.step(act);
        obs = out.obs;
        rows.push(out.row);
        if let Some(d) = env.done_tick() {
            if rows.last().unwrap().tick >= d + tail_ticks {
                break;
            }
        }
    }
    let verdict = match env.done_tick() {
        Some(t) => format!("处置完成 @ {:.1} s（tick {t}）", t as f64 * DT),
        None => format!(
            "{:.0} s 预算内未完成：{}",
            budget as f64 * DT,
            rows.last().map(|r| r.reason.as_str()).unwrap_or("")
        ),
    };
    Episode {
        rows,
        done_tick: env.done_tick(),
        peak_conc: env.peak_conc(),
        exposure: env.exposure(),
        rebound: env.rebound(),
        verdict,
    }
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// 供页面/CLI 共用的一份参数快照（写入 `trace.meta.spec`）。
pub fn spec_snapshot(cfg: &HazardConfig, sc: &Scenario) -> String {
    format!(
        concat!(
            "{{\"seed\":{},\"dt\":{:.6},\"hold_ticks\":{},\"max_ticks\":{},\n",
            " \"q_rated\":{:.4},\"c_source\":{:.1},\"room_volume\":{:.1},",
            "\"decay_lambda\":{:.3},\n",
            " \"open_tol_deg\":{:.1},\"flow_frac_tol\":{:.3},\"conc_tol\":{:.2},",
            "\"safe_radius\":{:.3},\"safe_clearance\":{:.3},\n",
            " \"safe_pos\":[{:.3},{:.3},{:.3}],\"wheel_center\":[{:.3},{:.3},{:.3}],",
            "\"wheel_radius\":{:.3},\n",
            " \"l1\":{:.3},\"l2\":{:.3},\"wrist\":{:.3},\n",
            " \"open0_deg\":{:.3},\"friction\":{:.4},\"policy_slew_deg_s\":{:.2},",
            "\"weights\":[{:.4},{:.4},{:.4}]}}"
        ),
        sc.seed,
        DT,
        HOLD_TICKS,
        MAX_TICKS,
        cfg.q_rated,
        cfg.c_source,
        cfg.room_volume,
        cfg.decay_lambda,
        cfg.open_tol_deg,
        cfg.flow_frac_tol,
        cfg.conc_tol,
        cfg.safe_radius,
        cfg.safe_clearance,
        cfg.safe_pos[0],
        cfg.safe_pos[1],
        cfg.safe_pos[2],
        cfg.wheel_center[0],
        cfg.wheel_center[1],
        cfg.wheel_center[2],
        cfg.wheel_radius,
        cfg.l1,
        cfg.l2,
        cfg.wrist,
        sc.open0_deg,
        sc.friction,
        sc.policy_slew_deg_s,
        sc.weights[0],
        sc.weights[1],
        sc.weights[2],
    )
}

/// 带档位的一份参数快照：`nominal` 与不带档位的 `spec_snapshot` **逐字节相同**
/// （所以入库的 seed 7 trace 不变），非 nominal 才追加档位与它改动的参数。
pub fn spec_snapshot_preset(cfg: &HazardConfig, sc: &Scenario, preset: Preset) -> String {
    let base = spec_snapshot(cfg, sc);
    if preset == Preset::Nominal {
        return base;
    }
    // 不卡涩的档写 null（`f64::INFINITY` 直接格式化出来是 `inf`，不是合法 JSON）
    let stiction = if cfg.stiction_budget_deg.is_finite() {
        format!("{:.3}", cfg.stiction_budget_deg)
    } else {
        "null".to_string()
    };
    let extra = format!(
        ",\"preset\":\"{}\",\"stiction_budget_deg\":{},\"turn_window_scale\":{:.3}",
        preset.name(),
        stiction,
        sc.turn_window_scale
    );
    let mut out = base;
    out.pop(); // 去掉结尾的 '}'
    out.push_str(&extra);
    out.push('}');
    out
}

/// 一行记录 → 一行 JSON（固定 6 位小数：同 seed 两次跑出来的字节必须相同）。
pub fn row_json(r: &TickRecord) -> String {
    format!(
        concat!(
            "{{\"tick\":{},\"t\":{:.6},\"open\":{:.6},\"flow\":{:.8},",
            "\"conc\":[{:.6},{:.6},{:.6}],",
            "\"ee\":[{:.6},{:.6},{:.6}],\"arm\":[{:.6},{:.6},{:.6}],\"grip\":{},",
            "\"dSafe\":{:.6},\"dWheel\":{:.6},",
            "\"holdS\":{:.6},\"okOpen\":{},\"okFlow\":{},\"okConc\":{},\"okSafe\":{},",
            "\"done\":{},\"phase\":\"{}\",\"reason\":\"{}\"}}"
        ),
        r.tick,
        r.t,
        r.openness_deg,
        r.flow,
        r.conc[0],
        r.conc[1],
        r.conc[2],
        r.ee[0],
        r.ee[1],
        r.ee[2],
        r.arm[0],
        r.arm[1],
        r.arm[2],
        r.grip,
        r.d_safe,
        r.d_wheel,
        r.hold_s,
        r.ok_open,
        r.ok_flow,
        r.ok_conc,
        r.ok_safe,
        r.done,
        r.phase,
        r.reason.replace('"', "\\\""),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nominal_is_the_pre_preset_baseline() {
        // 加档位之前 seed 7 的那一集：29.733 s / tick 1784 / 峰值 13.3895。
        // 档位是恒等变换，这三个数必须原样站着。
        let ep = run(&HazardConfig::default(), &Scenario::from_seed(7));
        assert_eq!(ep.done_tick, Some(1784));
        assert!((ep.peak_conc - 13.3895).abs() < 1e-3, "{}", ep.peak_conc);
    }

    #[test]
    fn presets_change_the_world_not_the_ruler() {
        let mut cfg = HazardConfig::default();
        let mut sc = Scenario::from_seed(7);
        Preset::Stiff.apply(&mut cfg, &mut sc);
        let stiff = run(&cfg, &sc);
        assert!(
            stiff.done_tick.is_some(),
            "卡涩档应当还能关下去：{}",
            stiff.verdict
        );
        assert!(
            stiff.rows.iter().any(|r| r.phase == "松手重抓"),
            "卡涩档必须出现松手重抓，否则参数没生效"
        );

        let mut cfg = HazardConfig::default();
        let mut sc = Scenario::from_seed(7);
        Preset::Novent.apply(&mut cfg, &mut sc);
        let novent = run(&cfg, &sc);
        assert!(novent.done_tick.is_none(), "通风失效档 90 s 内不该判成");
        assert!(novent.verdict.contains("浓度"), "{}", novent.verdict);
    }

    #[test]
    fn marginal_has_both_winners_and_losers() {
        // 这条线是扫出来的，不是拍的：λ=0.0444 下 20 个 seed 里 13 胜 7 负。
        // 抽两个代表钉住——seed 7 在 88.8 s 判成，seed 998 差 1 tick 没过。
        let mut cfg = HazardConfig::default();
        let mut sc = Scenario::from_seed(7);
        Preset::Marginal.apply(&mut cfg, &mut sc);
        let win = run(&cfg, &sc);
        assert!(win.done_tick.is_some(), "{}", win.verdict);
        assert!(
            win.done_tick.unwrap() as f64 / 60.0 > 88.0,
            "marginal 的成功应当贴着预算：{}",
            win.verdict
        );

        let mut cfg = HazardConfig::default();
        let mut sc = Scenario::from_seed(998);
        Preset::Marginal.apply(&mut cfg, &mut sc);
        let lose = run(&cfg, &sc);
        assert!(lose.done_tick.is_none(), "{}", lose.verdict);
        assert!(
            lose.verdict.contains("保持") && !lose.verdict.contains("浓度"),
            "这一档的失败应当是保持窗不够，而不是浓度：{}",
            lose.verdict
        );
    }

    #[test]
    fn same_seed_same_bytes() {
        let cfg = HazardConfig::default();
        let a = run(&cfg, &Scenario::from_seed(7));
        let b = run(&cfg, &Scenario::from_seed(7));
        assert_eq!(a.rows.len(), b.rows.len());
        for (x, y) in a.rows.iter().zip(b.rows.iter()) {
            assert_eq!(row_json(x), row_json(y), "tick {} 不一致", x.tick);
        }
        assert_eq!(a.done_tick, b.done_tick);
        assert_eq!(a.peak_conc, b.peak_conc);
    }

    #[test]
    fn closes_within_ninety_seconds_and_holds_two() {
        let cfg = HazardConfig::default();
        for seed in [1u64, 7, 42, 2024] {
            let ep = run(&cfg, &Scenario::from_seed(seed));
            let done = ep
                .done_tick
                .unwrap_or_else(|| panic!("seed {seed} 90 s 内没完成：{}", ep.verdict));
            assert!(done <= MAX_TICKS);
            let last = ep.rows.last().unwrap();
            assert!(last.ok_open && last.ok_flow && last.ok_conc && last.ok_safe);
            // 完成那一刻之前的 120 tick 必须四条全成立（保持窗真的成立）
            let from = done.saturating_sub(HOLD_TICKS - 1);
            for r in &ep.rows[from as usize..] {
                assert!(r.all_ok(), "保持窗内 tick {} 掉了一条", r.tick);
            }
        }
    }

    #[test]
    fn model_feeds_the_predicate_but_not_the_other_way() {
        // 关阀之后流量为 0、浓度单调下降；判定只跟着状态量走。
        let cfg = HazardConfig::default();
        let ep = run(&cfg, &Scenario::from_seed(7));
        let closed = ep
            .rows
            .iter()
            .find(|r| r.flow == 0.0)
            .expect("有全关的 tick");
        let after: Vec<_> = ep.rows.iter().filter(|r| r.tick > closed.tick).collect();
        assert!(!after.is_empty());
        for w in after.windows(2) {
            assert!(w[1].conc[0] <= w[0].conc[0] + 1e-12, "浓度反弹了");
        }
        // 关闭过程中的理由必须是「开度/流量」，不是「浓度」——模型参数不参与判定
        let mid = ep
            .rows
            .iter()
            .find(|r| r.openness_deg > 40.0 && r.openness_deg < 50.0)
            .expect("有半开时刻");
        assert!(mid.reason.contains("阀开度"), "{}", mid.reason);
    }

    /// 同一 seed + 同一动作序列 = 逐位相同（obs 位模式与整行 JSON 都比）。
    #[test]
    fn env_deterministic_given_seed_and_actions() {
        let cfg = HazardConfig::default();
        let sc = Scenario::from_seed(0);
        let mut a = HazardEnv::with_preset(&cfg, &sc, Preset::Marginal, 1200);
        let mut b = HazardEnv::with_preset(&cfg, &sc, Preset::Marginal, 1200);
        a.reset(998);
        b.reset(998);
        let mut oa;
        let mut ob;
        for i in 0..1200u32 {
            let t = i as f32;
            let act = [
                (t * 0.37).sin() * 0.9,
                (t * 0.11).cos() * 0.7,
                (t * 0.05).sin() * 0.5,
                (t * 0.03).cos() * 0.8,
            ];
            let ra = a.step(act);
            let rb = b.step(act);
            assert_eq!(
                row_json(&ra.row),
                row_json(&rb.row),
                "第 {i} tick 的轨迹行不一致"
            );
            oa = ra.obs;
            ob = rb.obs;
            for k in 0..OBS_DIM {
                assert_eq!(
                    oa[k].to_bits(),
                    ob[k].to_bits(),
                    "第 {i} tick 的 obs[{k}] 不一致"
                );
            }
            if ra.done {
                break;
            }
        }
        assert_eq!(a.done_tick(), b.done_tick());
        assert_eq!(a.peak_conc().to_bits(), b.peak_conc().to_bits());
    }

    #[test]
    fn reason_follows_the_causal_chain() {
        let cfg = HazardConfig::default();
        let base = TickRecord {
            tick: 0,
            t: 0.0,
            openness_deg: 40.0,
            flow: 0.01,
            conc: [0.2, 0.1, 0.1],
            ee: cfg.safe_pos,
            arm: [0.0, 1.1, -0.9],
            grip: false,
            d_safe: 0.0,
            d_wheel: 0.5,
            hold_s: 0.0,
            ok_open: false,
            ok_flow: false,
            ok_conc: true,
            ok_safe: true,
            done: false,
            phase: "关阀",
            reason: String::new(),
        };
        // 半开且流量超标：因果链上先报开度（流量本来就由开度定）
        let r = base.reason_of(&cfg);
        assert!(r.contains("阀开度 40.0°"), "{r}");
        // 开度已过、流量还超 → 报流量
        let mut f = base.clone();
        f.openness_deg = 3.0;
        f.ok_open = true;
        let r = f.reason_of(&cfg);
        assert!(r.contains("瞬时流量"), "{r}");
        // 全关但浓度高：选浓度
        let mut c = base.clone();
        c.openness_deg = 0.0;
        c.flow = 0.0;
        c.conc = [6.4, 1.0, 1.0];
        c.ok_open = true;
        c.ok_flow = true;
        c.ok_conc = false;
        assert!(
            c.reason_of(&cfg).contains("浓度最高 6.40"),
            "{}",
            c.reason_of(&cfg)
        );
        // 都满足但没撤到位：选安全位
        let mut s = c;
        s.conc = [0.1, 0.1, 0.1];
        s.ok_conc = true;
        s.d_safe = 0.21;
        s.ok_safe = false;
        assert!(
            s.reason_of(&cfg).contains("安全位"),
            "{}",
            s.reason_of(&cfg)
        );
    }
}
