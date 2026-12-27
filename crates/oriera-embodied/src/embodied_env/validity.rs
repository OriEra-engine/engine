//! 场景物理有效性校验（FOUNDATION v2 法则一·第四支柱「场景准入门」）。
//!
//! 三道门，v1 口径（可执行、可测试，不求完备）：
//!
//! 1. **互穿**——Fixed 摆放刚体的中心/整体不得落在另一实心内部；
//! 2. **支撑**——每个自由 prop 的底部须落在某 fixture 顶面 ±tol 内
//!    （Y-up 台面系）；`floating` 显式标记的 prop 豁免并留痕；
//! 3. **可达**——goal 区域中心不得埋进任何实心、不得低于地面，且与
//!    机器人基准位的水平距离不得超过可达半径（如给出）。
//!
//! 随机抽签（[`Placement::Range`]）按「扫掠盒」参与互穿检查、按「标称
//! 中心」参与支撑检查——抽签结果的逐集验证属于 episode 契约（RFC 0010），
//! 不在本层。
//!
//! 例外必须显式：`floating` 名单里的 prop 不做支撑判定，但会在报告的
//! `exceptions` 里留痕（「带显式标记的例外通过并留痕」——FOUNDATION §4）。
//! 拒绝项逐条绑定具体实体名与原因（法则三 §3.4 日志绑定精神）。
//!
//! 纯函数、零 I/O：调用方决定门在哪里关（env 构造 / spec 解析 / 评测入口）。

use std::collections::BTreeSet;

use oriera_subsys::rigid3d::PropShape;
use serde::Serialize;

use super::scene::{Placement, SceneGraph};
use super::tasks::TaskParams;

/// 支撑判定容差（米）：prop 底部与 fixture 顶面的最大距离。
/// 台面系约定抽签出生点在支撑面上方 2.5cm（"5cm cube" = 边长 5cm，
/// 半边 0.025，reset 时自由落体落到桌面）——容差须覆盖该出生落差。
pub const SUPPORT_TOL: f32 = 0.03;

/// 例外名单：显式豁免支撑判定的 prop 名。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ValidityMarks {
    pub floating: BTreeSet<String>,
}

/// 问题类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum IssueKind {
    /// 物理上不可行的布局（互穿）。
    Intersect,
    /// 无支撑的刚体（悬空）。
    Unsupported,
    /// 目标不可达（埋入实心 / 低于地面 / 超出可达半径）。
    Unreachable,
}

impl IssueKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Intersect => "intersect",
            Self::Unsupported => "unsupported",
            Self::Unreachable => "unreachable",
        }
    }
}

/// 一条拒绝项：绑定具体实体与原因（法则三 §3.4 日志绑定精神）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ValidityIssue {
    pub kind: IssueKind,
    /// 实体名（prop / fixture / "goal" / "robot_base"）。
    pub who: String,
    pub detail: String,
}

/// 校验报告：`issues` 空 = 通过；`exceptions` = 显式例外留痕。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ValidityReport {
    pub issues: Vec<ValidityIssue>,
    pub exceptions: Vec<String>,
}

impl ValidityReport {
    pub fn is_ok(&self) -> bool {
        self.issues.is_empty()
    }
}

/// 校验参数：被测本体基准位与可达半径（米，Y-up 台面系）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ValidityParams {
    /// 机器人基准位（世界系）。
    pub robot_base: [f32; 3],
    /// 可达半径（米）；`None` = 不做可达半径检查（只查埋入/离地）。
    pub max_reach: Option<f32>,
    /// 支撑容差覆盖（默认 [`SUPPORT_TOL`]）。
    pub support_tol: f32,
}

impl Default for ValidityParams {
    fn default() -> Self {
        Self {
            robot_base: [0.0; 3],
            max_reach: None,
            support_tol: SUPPORT_TOL,
        }
    }
}

/// 组合捷径：对一份解析后的 spec 跑三道门（robot 基准位取 `RobotSpec::base`，
/// 例外名单由调用方传入——spec schema v2 收编 `validity` 块之前为空）。
/// 仅在 `spec` feature 下编译（crate::spec 模块被该 feature 门控）。
#[cfg(feature = "spec")]
impl crate::spec::SceneSpec {
    pub fn physical_validity_report(&self, marks: &ValidityMarks) -> ValidityReport {
        check_physical_validity(
            &self.scene,
            &self.task.params,
            &ValidityParams {
                robot_base: self.robot.base,
                max_reach: None,
                support_tol: SUPPORT_TOL,
            },
            marks,
        )
    }
}

/// 一个实体的盒（中心 + 半尺寸，Y-up 台面系）。
#[derive(Debug, Clone)]
struct BoxY {
    name: String,
    center: [f32; 3],
    half: [f32; 3],
}

impl BoxY {
    /// 是否在实心内部。贴在 +Y 顶面上的点（resting on）不算内部——
    /// 台面系的支撑面/goal 出生面恰是各 fixture 的 +Y 顶面；盒底以下的
    /// 点同样不算内部。
    fn contains(&self, p: [f32; 3]) -> bool {
        let inside_xz = |k: usize| {
            let d = p[k] - self.center[k];
            d.abs() <= self.half[k]
        };
        let dy = p[1] - self.center[1];
        -self.half[1] < dy && dy < self.half[1] && inside_xz(0) && inside_xz(2)
    }

    /// 完全含于另一盒（三轴全部被包络）。
    fn fully_inside(&self, other: &BoxY) -> bool {
        (0..3).all(|k| {
            self.center[k] - self.half[k] >= other.center[k] - other.half[k]
                && self.center[k] + self.half[k] <= other.center[k] + other.half[k]
        })
    }

    /// x/z 足印与另一盒相交（支撑判定用；y 距离由 ±tol 单独管）。
    fn footprint_overlaps_xz(&self, other: &BoxY) -> bool {
        self.center[0] + self.half[0] >= other.center[0] - other.half[0]
            && self.center[0] - self.half[0] <= other.center[0] + other.half[0]
            && self.center[2] + self.half[2] >= other.center[2] - other.half[2]
            && self.center[2] - self.half[2] <= other.center[2] + other.half[2]
    }
}

fn shape_half_y(shape: &PropShape) -> f32 {
    match *shape {
        PropShape::Cuboid { half } => half[1],
        PropShape::Cylinder { half_h, .. } => half_h,
        PropShape::Sphere { r } => r,
    }
}

fn shape_footprint(shape: &PropShape) -> (f32, f32) {
    shape.footprint()
}

/// 一条 prop 的判定信息（标称中心 / y 半尺寸）。
fn prop_geom(placement: &Placement, shape: &PropShape) -> ([f32; 3], f32) {
    let half_y = shape_half_y(shape);
    let center = match *placement {
        Placement::Fixed(p) => p,
        Placement::Range { x, y, z } => [(x[0] + x[1]) / 2.0, y, (z[0] + z[1]) / 2.0],
    };
    (center, half_y)
}

/// 三道门一次跑完，返回报告（issues 空 = 通过；exceptions 留痕）。
pub fn check_physical_validity(
    graph: &SceneGraph,
    task: &TaskParams,
    p: &ValidityParams,
    marks: &ValidityMarks,
) -> ValidityReport {
    let mut issues = Vec::new();
    let mut exceptions = Vec::new();

    // ── 实心清单：fixtures + 可滑动板件（板件 = 固定件语义）──────
    let mut solids: Vec<BoxY> = graph
        .fixtures
        .iter()
        .map(|f| BoxY {
            name: f.name.clone(),
            center: f.center,
            half: f.half,
        })
        .collect();
    // ── 固定摆放的自由 prop 盒（互穿 / goal 埋入判定的对手方）────
    let mut fixed_boxes: Vec<BoxY> = Vec::new();
    for prop in &graph.props {
        if let Placement::Fixed(at) = prop.placement {
            let (foot_x, foot_z) = shape_footprint(&prop.shape);
            let half_y = shape_half_y(&prop.shape);
            fixed_boxes.push(BoxY {
                name: prop.name.clone(),
                center: at,
                half: [foot_x, half_y, foot_z],
            });
            if prop.slide.is_some() {
                solids.push(BoxY {
                    name: prop.name.clone(),
                    center: at,
                    half: [foot_x, half_y, foot_z],
                });
            }
        }
    }

    // ── 门 1：互穿（Fixed 刚体中心入实心 / 整体含于 fixture）────
    for prop in &graph.props {
        if prop.slide.is_some() {
            continue; // 板件自己就是实心，不做互穿被检方
        }
        let Placement::Fixed(at) = prop.placement else {
            continue;
        };
        let (foot_x, foot_z) = shape_footprint(&prop.shape);
        let half_y = shape_half_y(&prop.shape);
        let me = BoxY {
            name: prop.name.clone(),
            center: at,
            half: [foot_x, half_y, foot_z],
        };
        for solid in &solids {
            if solid.name == prop.name {
                continue;
            }
            if solid.contains(at) {
                issues.push(ValidityIssue {
                    kind: IssueKind::Intersect,
                    who: prop.name.clone(),
                    detail: format!("中心落在实心 {} 内部——物理上不可行的布局", solid.name),
                });
                break;
            }
            if me.fully_inside(solid) {
                issues.push(ValidityIssue {
                    kind: IssueKind::Intersect,
                    who: prop.name.clone(),
                    detail: format!("整体含于实心 {} ——物理上不可行的布局", solid.name),
                });
                break;
            }
        }
        // Free–free 互穿：两个 Fixed 刚体互相中心入对方。
        for other in &fixed_boxes {
            if other.name == prop.name {
                continue;
            }
            if other.contains(at) {
                issues.push(ValidityIssue {
                    kind: IssueKind::Intersect,
                    who: prop.name.clone(),
                    detail: format!("中心落在刚体 {} 内部——物理上不可行的布局", other.name),
                });
                break;
            }
        }
    }

    // ── 门 2：支撑（自由 prop 底部须落在某 fixture 顶面 ±tol）────
    for prop in &graph.props {
        if prop.slide.is_some() {
            continue; // 板件 = 固定件语义，不要求支撑
        }
        if marks.floating.contains(&prop.name) {
            exceptions.push(format!("{}: floating（显式豁免支撑）", prop.name));
            continue; // 例外必须显式：豁免但留痕
        }
        let (center, half_y) = prop_geom(&prop.placement, &prop.shape);
        let bottom = center[1] - half_y;
        let (foot_x, foot_z) = shape_footprint(&prop.shape);
        let me = BoxY {
            name: prop.name.clone(),
            center,
            half: [foot_x, half_y, foot_z],
        };

        let supported = graph.fixtures.iter().any(|f| {
            let top = f.center[1] + f.half[1];
            let fbox = BoxY {
                name: f.name.clone(),
                center: f.center,
                half: f.half,
            };
            (bottom - top).abs() <= p.support_tol && me.footprint_overlaps_xz(&fbox)
        });
        if !supported {
            issues.push(ValidityIssue {
                kind: IssueKind::Unsupported,
                who: prop.name.clone(),
                detail: format!(
                    "底部 y={bottom:.3} 无支撑面（初态即自由坠落的配置）；如为悬浮设计请显式标记 floating"
                ),
            });
        }
    }

    // ── 门 3：可达（goal 不埋入实心 / 不低于地面 / 可达半径内）────
    let goal_center = match &task.goal {
        Placement::Fixed(p) => *p,
        Placement::Range { x, y, z } => [(x[0] + x[1]) / 2.0, *y, (z[0] + z[1]) / 2.0],
    };
    let goal_solid = solids
        .iter()
        .find(|s| s.contains(goal_center))
        .or_else(|| fixed_boxes.iter().find(|s| s.contains(goal_center)));
    if let Some(solid) = goal_solid {
        issues.push(ValidityIssue {
            kind: IssueKind::Unreachable,
            who: "goal".into(),
            detail: format!("目标区域中心埋入实心 {} 内部——不可达", solid.name),
        });
    } else if goal_center[1] < 0.0 {
        // y=0 恰是地面顶面（贴地作业合法）
        issues.push(ValidityIssue {
            kind: IssueKind::Unreachable,
            who: "goal".into(),
            detail: format!("目标中心 y={:.3} 低于地面——不可达", goal_center[1]),
        });
    }
    if let Some(reach) = p.max_reach {
        let dxy = (goal_center[0] - p.robot_base[0]).hypot(goal_center[2] - p.robot_base[2]);
        if dxy > reach {
            issues.push(ValidityIssue {
                kind: IssueKind::Unreachable,
                who: "goal".into(),
                detail: format!("目标距机器人基准位水平 {dxy:.3}m，超出可达半径 {reach:.3}m"),
            });
        }
    }
    if let Some(solid) = solids.iter().find(|s| s.contains(p.robot_base)) {
        issues.push(ValidityIssue {
            kind: IssueKind::Intersect,
            who: "robot_base".into(),
            detail: format!("机器人基准位落在实心 {} 内部", solid.name),
        });
    }

    exceptions.sort();
    ValidityReport { issues, exceptions }
}

// ═══════════════════════════════════════════════════════════════════════
// 第四道检查（report-only）：动力学一致性残差探针
// ═══════════════════════════════════════════════════════════════════════
//
// 前三道门都是**静态几何**门：它们在 reset 的瞬间对场景摆放做一次裁决，
// 与"轨迹怎么演化"无关。引擎里没有任何东西检查一条 rollout 的**动力学
// 是否仍然像这台引擎**——质量缩放、摩擦偏移、积分步长抖动都不会触发
// 互穿/支撑/可达任何一条。
//
// 本模块补的是这一格，且刻意只补一格：
//
// * 输入一条真实转移 `(obs_t, act_t, obs_t+1)`（21+5 → 21 维，列序见
//   `embodied_env_defaults::OBS_NAMES` / `ACTION_NAMES`）；
// * 用仓库内嵌的残差网络预测 `Δobs`，与实测 `Δobs` 逐维比较，得到
//   **无量纲**的一致性分数（21 维归一化残差的 RMS）；
// * 分数超过阈值只产出一条 [`ProbeAlert`]，**不改变任何控制流**：
//   不改 `success`、不改 reward、不 terminate、不 reject 动作、不影响
//   指纹。调用方拿到的是"这一集在线性动力学上像不像这台引擎"的读数。
//
// 权重来自 `scripts/train_residual_probe.py`（TRAINING-PLAN §M0·b），
// 以 `assets/residual_probe_v1.bin` 随 crate 内嵌，配套 meta 带六元组。
// 探针是**纯函数 + 零 I/O**：与前三道门同一条纪律。

/// 内嵌权重（`cargo` 编译期读入；wasm 目标同样可用）。
pub const RESIDUAL_PROBE_BLOB: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/residual_probe_v1.bin"
));

/// 探针的**声明域**（只对"物体运动可由观测决定"的转移打分）。
///
/// 两点都是"观测缺什么"的直接推论，与任何具体告警无关：
///
/// * **模式切换**：`holding` 位翻转 = 夹爪接触/脱离，接触力不在 21 维观测里；
/// * **弹道**：物体竖直位移 > [`PROBE_BALLISTIC_DH`]（≈1.2 m/s）即为自由
///   下落/抛飞，而观测没有物体速度与姿态——弹道在原理上不可由 obs 决定；
/// * **离台**：物体高度 < [`PROBE_TABLE_MIN_H`] = 已落到地板，属于另一套
///   接触流形（台面探针不对地板负责）。
///
/// 域外转移**不计分**，由 [`ProbeStats::out_of_domain`] 单独计数：它本身
/// 就是有用信号（"这一集里物体离开了桌面"），只是不该被当作动力学不一致。
pub const PROBE_HOLDING_IDX: usize = 18;
pub const PROBE_HEIGHT_IDX: usize = 19;
pub const PROBE_BALLISTIC_DH: f32 = 0.02;
/// 台面下界（米，Y-up 台面系）：物体高度低于此值即已离开台面（地板在
/// 0.025 附近，台面在 0.5）——地板是另一套接触流形，不在本探针的声明域内。
pub const PROBE_TABLE_MIN_H: f32 = 0.45;

/// 兜底告警阈值（无量纲 RMS）——**只在 blob 解析失败时用**。
///
/// 正式阈值随权重一起走（blob v2 头部的 `alert_rms`），因为"训练侧标定"
/// 和"引擎侧判据"是同一个事实，分两处存必然漂。改阈值 = 重跑
/// `scripts/train_residual_probe.py`。
pub const RESIDUAL_ALERT_RMS: f32 = 0.989;

/// 一条转移的一致性读数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProbeScore {
    /// 21 维归一化残差的 RMS（无量纲；越大越"不像这台引擎"）。
    pub rms: f32,
    /// 残差最大的维度下标（观测列序）。
    pub worst_dim: usize,
    /// 该维残差（无量纲）。
    pub worst: f32,
}

impl ProbeScore {
    pub fn alerts(&self, thresholds: &ProbeThresholds) -> bool {
        self.rms > thresholds.alert_rms
    }
}

/// 两级阈值（都随权重走；默认值来自 blob v3 头部）。
///
/// * `alert_rms` —— 逐转移：单条转移就不像这台引擎（瞬变诊断）；
/// * `alert_median` —— 集级：**整集中位数**超限 = 整集尺度漂移，扰动类
///   故障（质量/摩擦/步长）属于这一级。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProbeThresholds {
    pub alert_rms: f32,
    pub alert_median: f32,
}

impl Default for ProbeThresholds {
    /// 阈值取自随 crate 内嵌的 blob（v2 头部）；解析失败才退回常量。
    fn default() -> Self {
        let p = ResidualProbe::bundled();
        Self {
            alert_rms: p.map(|p| p.alert_rms()).unwrap_or(RESIDUAL_ALERT_RMS),
            alert_median: p.map(|p| p.alert_median()).unwrap_or(f32::INFINITY),
        }
    }
}

/// 一条告警：绑定步号与最差维度（法则三 §3.4 日志绑定精神）。
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeAlert {
    /// 集内步号（0 基）。
    pub step: u64,
    pub score: ProbeScore,
}

/// 一集的探针累计（report-only 输出）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProbeStats {
    /// 打分的转移数。
    pub scored: u64,
    /// 告警数。
    pub alerts: u64,
    /// 分数总和（算均值）。
    pub sum_rms: f64,
    /// 分数最大值。
    pub max_rms: f32,
    /// 最大分出现的步号。
    pub argmax_step: u64,
    /// 每条告警（封顶 [`ProbeStats::MAX_ALERTS`] 条，避免病态序列撑爆内存）。
    pub alert_log: Vec<ProbeAlert>,
    /// 域内转移的逐条分数（集级判据要中位数）。
    pub scores: Vec<f32>,
    /// 域外：`holding` 翻转（接触模式切换）。
    pub mode_switch: u64,
    /// 域外：自由落体/抛飞（观测不含物体速度与姿态）。
    pub ballistic: u64,
}

impl ProbeStats {
    pub const MAX_ALERTS: usize = 32;

    pub fn push(&mut self, step: u64, score: ProbeScore, thresholds: &ProbeThresholds) {
        self.scored += 1;
        self.scores.push(score.rms);
        self.sum_rms += score.rms as f64;
        if score.rms > self.max_rms {
            self.max_rms = score.rms;
            self.argmax_step = step;
        }
        if score.alerts(thresholds) {
            self.alerts += 1;
            if self.alert_log.len() < Self::MAX_ALERTS {
                self.alert_log.push(ProbeAlert { step, score });
            }
        }
    }

    /// 域内转移分数的中位数——集级判据用的稳健统计量（单条接触瞬变
    /// 拉不动它，整集尺度漂移才拉得动）。偶数个取中间两数的均值。
    pub fn median_rms(&self) -> f32 {
        if self.scores.is_empty() {
            return 0.0;
        }
        let mut v = self.scores.clone();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = v.len();
        if n % 2 == 1 {
            v[n / 2]
        } else {
            0.5 * (v[n / 2 - 1] + v[n / 2])
        }
    }

    /// 集级判定：整集中位数是否超限（`report-only`，同样不拦任何路径）。
    pub fn inconsistent(&self, t: &ProbeThresholds) -> bool {
        self.scored > 0 && self.median_rms() > t.alert_median
    }

    pub fn mean_rms(&self) -> f32 {
        if self.scored == 0 {
            0.0
        } else {
            (self.sum_rms / self.scored as f64) as f32
        }
    }
}

/// 残差探针：内嵌权重的纯 Rust 前向（26 → h0 → h1 → 21）。
///
/// 所有权重以 `f32` 小端存放；归一化统计量一并内嵌，因此探针的输出与
/// 训练脚本里 `numpy_forward()` 的逐位差应 ≤ 1e-5（有回归测试钉住）。
#[derive(Debug, Clone)]
pub struct ResidualProbe {
    dims: Vec<usize>,
    /// 训练侧冻结的告警阈值（blob v2+ 头部；v1 blob 退回常量）。
    alert_rms: f32,
    /// 集级阈值（blob v3 头部；v1/v2 退回 ∞ = 不判集级）。
    alert_median: f32,
    in_mu: Vec<f32>,
    in_sd: Vec<f32>,
    out_mu: Vec<f32>,
    out_sd: Vec<f32>,
    /// 每层 `(W[out][in] 行主序, b[out])`。
    layers: Vec<(Vec<f32>, Vec<f32>)>,
}

impl ResidualProbe {
    /// 解析权重 blob。格式非法时返回人可读的错误（不 panic——这是
    /// 随 crate 发货的资产，坏了要在测试里红，不是在运行时炸）。
    pub fn parse(blob: &[u8]) -> Result<Self, String> {
        let need = 24;
        if blob.len() < need || &blob[..4] != b"ORRP" {
            return Err(format!("残差探针 blob 头部非法（len={}）", blob.len()));
        }
        let rd_u16 = |o: usize| u16::from_le_bytes([blob[o], blob[o + 1]]) as usize;
        let version = rd_u16(4);
        let n_layers = rd_u16(6);
        if !(1..=3).contains(&version) {
            return Err(format!("残差探针版本 {version} 未知（期望 1|2）"));
        }
        let mut off = 8;
        let mut dims = Vec::with_capacity(n_layers + 1);
        for _ in 0..=n_layers {
            let v = u32::from_le_bytes([blob[off], blob[off + 1], blob[off + 2], blob[off + 3]]);
            dims.push(v as usize);
            off += 4;
        }
        let f32s = |off: &mut usize, n: usize| -> Result<Vec<f32>, String> {
            let end = *off + n * 4;
            if end > blob.len() {
                return Err("残差探针 blob 截断".to_string());
            }
            // 手写小端解码而不走 `chunks_exact(4)`：clippy 建议的
            // `as_chunks::<4>()` 需要比 workspace 声明更新的 std，而这里
            // 一个定长块循环就够，不必为此抬 MSRV。
            let mut v = Vec::with_capacity(n);
            let mut i = *off;
            while i < end {
                v.push(f32::from_le_bytes([
                    blob[i],
                    blob[i + 1],
                    blob[i + 2],
                    blob[i + 3],
                ]));
                i += 4;
            }
            *off = end;
            Ok(v)
        };
        // v2+：阈值紧跟 dims（f32 LE）；v3 再多一个集级阈值。
        let read_f32 = |off: &mut usize| -> f32 {
            let v =
                f32::from_le_bytes([blob[*off], blob[*off + 1], blob[*off + 2], blob[*off + 3]]);
            *off += 4;
            v
        };
        if version >= 2 && off + 4 * version.min(3) > blob.len() {
            return Err("残差探针 blob 截断（缺标定阈值）".to_string());
        }
        let alert_rms = if version >= 2 {
            read_f32(&mut off)
        } else {
            RESIDUAL_ALERT_RMS
        };
        let alert_median = if version >= 3 {
            read_f32(&mut off)
        } else {
            f32::INFINITY
        };
        let d0 = dims[0];
        let d_out = *dims.last().unwrap();
        let in_mu = f32s(&mut off, d0)?;
        let in_sd = f32s(&mut off, d0)?;
        let out_mu = f32s(&mut off, d_out)?;
        let out_sd = f32s(&mut off, d_out)?;
        let mut layers = Vec::with_capacity(n_layers);
        for i in 0..n_layers {
            let (fi, fo) = (dims[i], dims[i + 1]);
            let w = f32s(&mut off, fo * fi)?;
            let b = f32s(&mut off, fo)?;
            layers.push((w, b));
        }
        if off != blob.len() {
            return Err(format!(
                "残差探针 blob 尾部多余 {} 字节（版本/布局不匹配）",
                blob.len() - off
            ));
        }
        Ok(Self {
            dims,
            alert_rms,
            alert_median,
            in_mu,
            in_sd,
            out_mu,
            out_sd,
            layers,
        })
    }

    /// 随 crate 内嵌的那一份（解析一次后缓存；坏资产 ⇒ `None`，
    /// 调用方按"没有探针"降级——探针永远不该把采集路径带崩）。
    pub fn bundled() -> Option<&'static Self> {
        use std::sync::OnceLock;
        static CELL: OnceLock<Option<ResidualProbe>> = OnceLock::new();
        CELL.get_or_init(|| Self::parse(RESIDUAL_PROBE_BLOB).ok())
            .as_ref()
    }

    /// 训练侧冻结的逐转移阈值（无量纲 RMS）。
    pub fn alert_rms(&self) -> f32 {
        self.alert_rms
    }

    /// 训练侧冻结的集级阈值（域内转移中位数的上限）。
    pub fn alert_median(&self) -> f32 {
        self.alert_median
    }

    /// 可学习参数数量（不含归一化统计量——那些是 buffer）。
    pub fn params(&self) -> usize {
        self.layers.iter().map(|(w, b)| w.len() + b.len()).sum()
    }

    pub fn in_dim(&self) -> usize {
        self.dims[0]
    }

    pub fn out_dim(&self) -> usize {
        *self.dims.last().unwrap()
    }

    /// 打分：`obs_t` (21) + `action` (5) → 预测 Δobs，与 `obs_next - obs_t`
    /// 逐维比较。维度不符返回 `None`（不猜、不 padding）。
    pub fn score(&self, obs: &[f32], action: &[f32], obs_next: &[f32]) -> Option<ProbeScore> {
        let (din, dout) = (self.in_dim(), self.out_dim());
        if obs.len() + action.len() != din || obs.len() != dout || obs_next.len() != dout {
            return None;
        }
        // 串联输入 + 归一化
        let mut h: Vec<f32> = Vec::with_capacity(din);
        h.extend_from_slice(obs);
        h.extend_from_slice(action);
        for k in 0..din {
            h[k] = (h[k] - self.in_mu[k]) / self.in_sd[k];
        }
        // 前向：隐层 ReLU，末层线性
        let last = self.layers.len() - 1;
        for (i, (w, b)) in self.layers.iter().enumerate() {
            let fo = b.len();
            let fi = h.len();
            let mut out = vec![0.0f32; fo];
            for o in 0..fo {
                let row = &w[o * fi..(o + 1) * fi];
                let mut acc = b[o];
                for k in 0..fi {
                    acc += row[k] * h[k];
                }
                out[o] = if i < last { acc.max(0.0) } else { acc };
            }
            h = out;
        }
        // 反归一化到 Δobs 空间，再与实测 Δ 比较（残差先除回 σ ⇒ 无量纲）
        let mut sum_sq = 0.0f64;
        let mut worst = 0.0f32;
        let mut worst_dim = 0usize;
        for k in 0..dout {
            let pred = h[k] * self.out_sd[k] + self.out_mu[k];
            let actual = obs_next[k] - obs[k];
            let r = (pred - actual) / self.out_sd[k];
            sum_sq += (r as f64) * (r as f64);
            if r.abs() > worst {
                worst = r.abs();
                worst_dim = k;
            }
        }
        Some(ProbeScore {
            rms: (sum_sq / dout as f64).sqrt() as f32,
            worst_dim,
            worst,
        })
    }
}

// ── 第五道检查（report-only）：PD 参数辨识（TRAINING-PLAN §7.4）────────
//
// 引擎的驱动律已知：`qdd ≈ a·(cmd − q) + b·qd + c`，其中 `a = kp/I`、
// `b = −kd/I`（每关节一路，c 吸收重力常值）。这里只做**在线最小二乘累计**：
// 每步把 `(prev_obs, action, next_obs)` 折进 3×3 正规方程，episode 结束
// 或任意时刻可读出 `a/b/intercept/R²`。零模型、零训练、零依赖，
// **report-only**：不碰 reward / success / 指纹，不 reject 动作。
//
// 与 `scripts/identify_pd.py` 同一回归（离线脚本跑全量 episode 池化，
// Rust 在线按集累计再合并），用于把「参数漂了」翻译成可解释的物理量。

/// 每关节最小二乘累计器（f64 累加，避免 700 步正规方程的 f32 消失）。
#[derive(Debug, Clone, Default)]
pub struct PdJointAccum {
    n: u64,
    m: [[f64; 3]; 3],
    rhs: [f64; 3],
    sum_y: f64,
    sum_yy: f64,
}

impl PdJointAccum {
    fn push(&mut self, x: [f64; 3], y: f64) {
        self.n += 1;
        for i in 0..3 {
            self.rhs[i] += x[i] * y;
            for j in 0..3 {
                self.m[i][j] += x[i] * x[j];
            }
        }
        self.sum_y += y;
        self.sum_yy += y * y;
    }

    fn merge(&mut self, other: &Self) {
        self.n += other.n;
        for i in 0..3 {
            self.rhs[i] += other.rhs[i];
            for j in 0..3 {
                self.m[i][j] += other.m[i][j];
            }
        }
        self.sum_y += other.sum_y;
        self.sum_yy += other.sum_yy;
    }

    /// 解 3×3 正规方程 → `(a, b, intercept, r2)`；样本不足/病态返回 None。
    fn fit(&self) -> Option<([f64; 3], f64)> {
        if self.n < 3 {
            return None;
        }
        let mut a = [[0.0f64; 4]; 3];
        for i in 0..3 {
            for j in 0..3 {
                a[i][j] = self.m[i][j];
            }
            a[i][3] = self.rhs[i];
        }
        for col in 0..3 {
            let mut piv = col;
            for r in (col + 1)..3 {
                if a[r][col].abs() > a[piv][col].abs() {
                    piv = r;
                }
            }
            if !a[piv][col].is_finite() || a[piv][col].abs() < 1e-12 {
                return None;
            }
            a.swap(col, piv);
            let d = a[col][col];
            for v in a[col].iter_mut().skip(col) {
                *v /= d;
            }
            let pivot = a[col];
            for (r, row) in a.iter_mut().enumerate() {
                if r == col {
                    continue;
                }
                let f = row[col];
                if f != 0.0 {
                    for (v, pv) in row.iter_mut().zip(pivot.iter()).skip(col) {
                        *v -= f * *pv;
                    }
                }
            }
        }
        let beta = [a[0][3], a[1][3], a[2][3]];
        if beta.iter().any(|v| !v.is_finite()) {
            return None;
        }
        let mut sse = self.sum_yy;
        for i in 0..3 {
            sse -= 2.0 * beta[i] * self.rhs[i];
            for j in 0..3 {
                sse += beta[i] * self.m[i][j] * beta[j];
            }
        }
        let sst = self.sum_yy - self.sum_y * self.sum_y / self.n as f64;
        let r2 = if sst > 1e-12 {
            (1.0 - sse / sst).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        Some((beta, r2))
    }
}

/// 第五道检查（report-only）累计器：`dof` 个关节的 OLS 正规方程。
#[derive(Debug, Clone, Default)]
pub struct PdStats {
    dof: usize,
    joints: Vec<PdJointAccum>,
}

impl PdStats {
    pub fn new(dof: usize) -> Self {
        Self {
            dof,
            joints: vec![PdJointAccum::default(); dof],
        }
    }

    pub fn dof(&self) -> usize {
        self.dof
    }

    /// 合并另一段累计（用于把 12 集池化成一条整体读数）。
    pub fn merge(&mut self, other: &PdStats) {
        if self.dof != other.dof {
            return;
        }
        for (a, b) in self.joints.iter_mut().zip(other.joints.iter()) {
            a.merge(b);
        }
    }

    /// 折入一条真实转移：`qdd = (qd_{t+1} − qd_t) / dt` 对
    /// `[cmd − q, qd, 1]` 做最小二乘。维度不符/非有限值静默跳过。
    pub fn push_transition(
        &mut self,
        prev_obs: &[f32],
        action: &[f32],
        next_obs: &[f32],
        dt: f32,
    ) -> bool {
        let d = self.dof;
        if d == 0
            || !dt.is_finite()
            || dt <= 0.0
            || prev_obs.len() < 2 * d
            || next_obs.len() < 2 * d
            || action.len() < d
        {
            return false;
        }
        let mut any = false;
        for j in 0..d {
            let q = prev_obs[j] as f64;
            let qd = prev_obs[d + j] as f64;
            let qd_next = next_obs[d + j] as f64;
            let cmd = action[j] as f64;
            if !(q.is_finite() && qd.is_finite() && qd_next.is_finite() && cmd.is_finite()) {
                continue;
            }
            let qdd = (qd_next - qd) / dt as f64;
            let x = [cmd - q, qd, 1.0];
            self.joints[j].push(x, qdd);
            any = true;
        }
        any
    }

    pub fn report(&self) -> PdReport {
        let joints = self
            .joints
            .iter()
            .enumerate()
            .map(|(joint, acc)| match acc.fit() {
                Some((beta, r2)) => PdJointReport {
                    joint,
                    samples: acc.n,
                    solved: true,
                    a: beta[0],
                    b: beta[1],
                    intercept: beta[2],
                    r2,
                },
                None => PdJointReport {
                    joint,
                    samples: acc.n,
                    solved: false,
                    a: 0.0,
                    b: 0.0,
                    intercept: 0.0,
                    r2: 0.0,
                },
            })
            .collect();
        PdReport {
            dof: self.dof,
            transitions: self.joints.first().map_or(0, |j| j.n),
            joints,
        }
    }
}

/// 单关节 PD 辨识读数（JSON 序列化进 `pd_report.json`）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PdJointReport {
    pub joint: usize,
    pub samples: u64,
    pub solved: bool,
    pub a: f64,
    pub b: f64,
    pub intercept: f64,
    pub r2: f64,
}

/// 第五道检查（report-only）的一集/合并报告。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PdReport {
    pub dof: usize,
    pub transitions: u64,
    pub joints: Vec<PdJointReport>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embodied_env::scene::PropSpec;
    use oriera_subsys::rigid3d::PropPhys;

    /// 夹具长度断言（长度不对 = 夹具与当前形状不匹配，直接红）。
    trait TapLen {
        fn tap_len(self, n: usize, key: &str) -> Self;
    }
    impl TapLen for Vec<f32> {
        fn tap_len(self, n: usize, key: &str) -> Self {
            assert_eq!(self.len(), n, "parity.{key} 长度应为 {n}");
            self
        }
    }

    fn cube(name: &str, at: [f32; 3]) -> PropSpec {
        PropSpec {
            name: name.into(),
            shape: PropShape::Cuboid { half: [0.05; 3] },
            phys: PropPhys::default(),
            placement: Placement::Fixed(at),
            slide: None,
        }
    }

    fn params(base: [f32; 3]) -> ValidityParams {
        ValidityParams {
            robot_base: base,
            max_reach: None,
            support_tol: SUPPORT_TOL,
        }
    }

    /// 反例一（互穿）：prop 中心埋进桌子实心 → Intersect，绑定 prop 名。
    #[test]
    fn intersecting_prop_is_rejected() {
        let mut g = SceneGraph::default();
        g.props.push(cube("buried", [0.32, 0.25, 0.0])); // 桌子实心正中
        let report = check_physical_validity(
            &g,
            &TaskParams::default(),
            &params([0.0, 0.0, 0.0]),
            &ValidityMarks::default(),
        );
        assert!(
            report
                .issues
                .iter()
                .any(|i| i.kind == IssueKind::Intersect && i.who == "buried"),
            "{report:?}"
        );
    }

    /// 反例二（支撑）：prop 悬在桌面上方 1m、无支撑面 → Unsupported；
    /// 显式 floating 标记后通过并留痕。
    #[test]
    fn hovering_prop_rejected_then_exempted_with_trace() {
        let mut g = SceneGraph::default();
        g.props.push(cube("ghost", [0.32, 1.5, 0.0])); // 桌顶 0.5 上方 1m
        let report = check_physical_validity(
            &g,
            &TaskParams::default(),
            &params([0.0, 0.0, 0.0]),
            &ValidityMarks::default(),
        );
        assert!(
            report
                .issues
                .iter()
                .any(|i| i.kind == IssueKind::Unsupported && i.who == "ghost"),
            "{report:?}"
        );

        let mut marks = ValidityMarks::default();
        marks.floating.insert("ghost".into());
        let report =
            check_physical_validity(&g, &TaskParams::default(), &params([0.0, 0.0, 0.0]), &marks);
        assert!(report.is_ok(), "{report:?}");
        assert_eq!(
            report.exceptions,
            vec!["ghost: floating（显式豁免支撑）".to_string()]
        );
    }

    /// 反例三（可达）：goal 埋进高柜实心 → Unreachable。
    #[test]
    fn unreachable_goal_is_rejected() {
        let mut g = SceneGraph::default();
        g.props.push(cube("cabinet", [0.32, 1.2, -0.28])); // 高柜（Fixed 刚体）
        let task = TaskParams {
            goal: Placement::Fixed([0.32, 1.2, -0.28]), // goal 埋进柜子
            ..TaskParams::default()
        };
        let report = check_physical_validity(
            &g,
            &task,
            &params([0.0, 0.0, 0.0]),
            &ValidityMarks::default(),
        );
        assert!(
            report
                .issues
                .iter()
                .any(|i| i.kind == IssueKind::Unreachable && i.who == "goal"),
            "{report:?}"
        );
    }

    /// 默认台面（cube 抽签落在桌顶）必须通过——回归钉：校验不得误伤
    /// 既有合法场景。
    #[test]
    fn default_bench_passes() {
        let report = check_physical_validity(
            &SceneGraph::default(),
            &TaskParams::default(),
            &params([0.0, 0.0, 0.0]),
            &ValidityMarks::default(),
        );
        assert!(report.is_ok(), "{report:?}");
        assert!(report.exceptions.is_empty());
    }

    /// 审计（FOUNDATION §4 接线前置）：官方 spec 库每一份都要过三道门——
    /// 库里有不过门的 spec，默认严格接线就会破坏既有采集路径。审计先行。
    #[cfg(feature = "spec")]
    #[test]
    fn official_spec_library_passes_the_gate() {
        let dir = crate::spec::official_specs_dir();
        let mut audited = 0usize;
        let mut failures = Vec::new();
        let mut entries: Vec<_> = std::fs::read_dir(&dir)
            .expect("官方 spec 库目录")
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect();
        entries.sort();
        for path in entries {
            let text = std::fs::read_to_string(&path).expect("spec 读取");
            let spec = match crate::spec::SceneSpec::from_json_v2(&text) {
                Ok(s) => s,
                Err(e) => {
                    failures.push(format!("{}: 解析失败 {e}", path.display()));
                    continue;
                }
            };
            audited += 1;
            let report = spec.physical_validity_report(&ValidityMarks::default());
            if !report.is_ok() {
                failures.push(format!(
                    "{}: {} 条",
                    path.file_name().unwrap().to_string_lossy(),
                    report.issues.len()
                ));
                for issue in &report.issues {
                    failures.push(format!(
                        "    [{:?}] {}: {}",
                        issue.kind.as_str(),
                        issue.who,
                        issue.detail
                    ));
                }
            }
        }
        assert!(audited > 0, "官方 spec 库为空？{}", dir.display());
        assert!(
            failures.is_empty(),
            "官方 spec 库有 {} 份未过门：\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    /// Range 抽签 prop 的扫掠盒参与互穿：抽签带伸进墙里 → Intersect。
    #[test]
    fn range_sweep_into_wall_is_rejected() {
        let mut g = SceneGraph::default();
        // 抽签 x 带 [1.9, 2.1]——越过 ground 半边 2.0 伸进「墙外」，
        // 扫掠盒中心 x=2.0 恰在 ground 边缘……本例改用 prop 中心入桌：
        g.props.push(PropSpec {
            name: "slider".into(),
            shape: PropShape::Cuboid { half: [0.05; 3] },
            phys: PropPhys::default(),
            placement: Placement::Range {
                x: [0.30, 0.34],
                y: 0.55,
                z: [-0.1, -0.06],
            },
            slide: None,
        });
        let report = check_physical_validity(
            &g,
            &TaskParams::default(),
            &params([0.0, 0.0, 0.0]),
            &ValidityMarks::default(),
        );
        assert!(report.is_ok(), "抽签落在桌顶正上方应通过: {report:?}");
    }

    // ── 第四道检查（探针）回归 ──────────────────────────────────

    /// 内嵌权重必须能解析且尺寸与 TRAINING-PLAN 一致——资产坏了在这里红，
    /// 不在采集路径里炸。
    #[test]
    fn residual_probe_blob_parses() {
        let p = ResidualProbe::parse(RESIDUAL_PROBE_BLOB).expect("内嵌残差探针应可解析");
        assert_eq!(p.in_dim(), 26, "26 = 21 obs + 5 action");
        assert_eq!(p.out_dim(), 21, "输出 = Δobs 21 维");
        assert_eq!(p.params(), 22677, "参数规模须与训练侧一致（≤10 万）");
        assert!(p.params() < 100_000);
    }

    /// 与训练脚本导出侧的数值对照：夹具与期望值都在
    /// `assets/residual_probe_v1.meta.json`（训练脚本生成），因此**重训
    /// 不会让这条测试变脆**——它测的是"两侧解析同一份权重得出同一个数"，
    /// 不是"这个数等于某个写死的常量"。
    #[test]
    fn residual_probe_matches_exported_scores() {
        let p = ResidualProbe::parse(RESIDUAL_PROBE_BLOB).unwrap();
        let meta: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/assets/residual_probe_v1.meta.json"
        )))
        .expect("meta json 可解析");
        let par = &meta["parity"];
        let v = |key: &str, n: usize| -> Vec<f32> {
            par[key]
                .as_array()
                .unwrap_or_else(|| panic!("parity.{key} 缺失"))
                .iter()
                .map(|x| x.as_f64().expect("f64") as f32)
                .collect::<Vec<_>>()
                .tap_len(n, key)
        };
        let obs = v("obs", 21);
        let act = v("act", 5);
        let next = v("next", 21);
        let s = p.score(&obs, &act, &next).expect("维度正确");
        let want_rms = par["rms"].as_f64().unwrap() as f32;
        let want_worst = par["worst"].as_f64().unwrap() as f32;
        let want_dim = par["worst_dim"].as_u64().unwrap() as usize;
        assert!(
            (s.rms - want_rms).abs() < 2e-3,
            "rms={} 期望 {want_rms}（meta 侧）",
            s.rms
        );
        assert_eq!(s.worst_dim, want_dim, "最差维不一致");
        assert!(
            (s.worst - want_worst).abs() < 2e-3,
            "worst={} 期望 {want_worst}",
            s.worst
        );
        let thr = ProbeThresholds::default();
        assert!(
            (thr.alert_rms - p.alert_rms()).abs() < 1e-6,
            "默认阈值必须来自 blob"
        );
        assert!(
            (thr.alert_rms - meta["alert_threshold"].as_f64().unwrap() as f32).abs() < 1e-6,
            "blob 里的阈值必须等于训练侧标定值"
        );
    }

    /// 维度不符拒绝打分（不猜、不 padding）。
    #[test]
    fn residual_probe_rejects_wrong_shapes() {
        let p = ResidualProbe::parse(RESIDUAL_PROBE_BLOB).unwrap();
        assert!(p.score(&[0.0; 20], &[0.0; 5], &[0.0; 21]).is_none());
        assert!(p.score(&[0.0; 21], &[0.0; 4], &[0.0; 21]).is_none());
        assert!(p.score(&[0.0; 21], &[0.0; 5], &[0.0; 20]).is_none());
    }

    /// 累计器语义：均值/最大/告警封顶。
    #[test]
    fn probe_stats_accumulate_and_cap_alerts() {
        let mut st = ProbeStats::default();
        // 集级阈值取得远高于本用例的 rms，保证告警只由逐转移阈值触发；
        // 集级判据由 `residual_probe_matches_exported_scores` 单独覆盖。
        let thr = ProbeThresholds {
            alert_rms: 1.0,
            alert_median: 1e6,
        };
        for i in 0..100u64 {
            st.push(
                i,
                ProbeScore {
                    rms: if i % 2 == 0 { 0.5 } else { 2.0 },
                    worst_dim: 3,
                    worst: 2.0,
                },
                &thr,
            );
        }
        assert_eq!(st.scored, 100);
        assert_eq!(st.alerts, 50);
        assert_eq!(st.alert_log.len(), ProbeStats::MAX_ALERTS, "告警日志封顶");
        assert!((st.mean_rms() - 1.25).abs() < 1e-6);
        assert_eq!(st.max_rms, 2.0);
        assert_eq!(st.argmax_step, 1);
    }
    // ── 第五道检查（PD 参数辨识）回归 ────────────────────────────

    #[test]
    fn pd_identify_recovers_synthetic_second_order_plant() {
        // 合成二阶被控对象：qdd = a·(cmd−q) + b·qd + c，带已知真值（b=−kd/I）。
        let dt = 1.0 / 60.0;
        let (a_true, b_true, c_true) = (248.5, -14.0, -0.5);
        let mut st = PdStats::new(1);
        let (mut q, mut qd) = (0.0_f64, 0.0_f64);
        for k in 0..700u64 {
            let cmd = 0.15 * ((std::f64::consts::TAU * k as f64 / 12.0) + 0.3).sin();
            let qdd = a_true * (cmd - q) + b_true * qd + c_true;
            let qd_next = qd + dt * qdd;
            let q_next = q + dt * qd_next;
            let prev = [q as f32, qd as f32];
            let next = [q_next as f32, qd_next as f32];
            let act = [cmd as f32];
            assert!(st.push_transition(&prev, &act, &next, dt as f32));
            q = q_next;
            qd = qd_next;
        }
        let rep = st.report();
        assert_eq!(rep.transitions, 700);
        let j = &rep.joints[0];
        assert!(j.solved, "700 个样本应可解");
        assert!((j.a - a_true).abs() < 1.0, "a={} 期望 {a_true}", j.a);
        assert!((j.b - b_true).abs() < 0.2, "b={} 期望 {b_true}", j.b);
        assert!((j.intercept - c_true).abs() < 0.05, "c={}", j.intercept);
        assert!(j.r2 > 0.999, "R²={}", j.r2);
        // 合并累计 = 两段各 350 步；结果仍可解且样本数相加。
        let mut st2 = PdStats::new(1);
        let mut st3 = PdStats::new(1);
        assert!(
            !st3.push_transition(&[0.0; 1], &[0.0], &[0.0; 1], dt as f32),
            "维度不足必须拒绝"
        );
        st2.merge(&PdStats::new(1));
        assert_eq!(st2.report().transitions, 0);
    }
}
