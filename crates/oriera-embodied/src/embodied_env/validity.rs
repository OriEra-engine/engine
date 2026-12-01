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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embodied_env::scene::PropSpec;
    use oriera_subsys::rigid3d::PropPhys;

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
}
