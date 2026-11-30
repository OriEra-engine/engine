//! 语义场景层（`oriera.scene/1`）：把运行时物理状态翻译成智能体能读的图。
//!
//! 与 `embodied_env::scene::SceneGraph` 分工明确：那是**实验定义**（spec 里声明
//! 世界怎么建），这一层是**运行时事实**（这一 tick 世界是什么样）。节点带稳定
//! id、类型、可供性；边是 `on` / `in` / `holds` / `can_reach` / `near` 这些
//! 关系；几何一律整数微米，避免 f32 十进制输出跨平台漂移。
//!
//! 契约见 `docs/SEMANTIC-SCENE.md`。这一层**只读**：不写 world、不动 RNG、
//! 不进指纹，加不加它都不改变轨迹。

use serde::Serialize;

use crate::embodied_env::TableTopEnv;
use oriera_subsys::rigid3d::PropShape;

/// 快照在 episode 里的位置。字符串进 JSON（`initial` / `final`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frame {
    Initial,
    Final,
}

impl Frame {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Initial => "initial",
            Self::Final => "final",
        }
    }
}

/// 世界坐标（米）→ 整数微米。四舍五入到最近的 µm。
pub fn um(x: f32) -> i64 {
    (x as f64 * 1e6).round() as i64
}

fn um3(p: [f32; 3]) -> [i64; 3] {
    [um(p[0]), um(p[1]), um(p[2])]
}

/// 世界轴对齐包围盒（整数微米）。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BoxUm {
    pub min: [i64; 3],
    pub max: [i64; 3],
}

/// 一个语义节点。
#[derive(Debug, Clone, Serialize)]
pub struct Node {
    pub id: String,
    pub kind: &'static str,
    pub class: &'static str,
    pub label: String,
    pub affordances: Vec<&'static str>,
    pub state: &'static str,
    pub center_um: [i64; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub box_um: Option<BoxUm>,
}

/// 关系的证据字段。全部可选、全部整数；序列化顺序固定（结构体序）。
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct Evidence {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap_um: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlap_pct: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth_um: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dist_um: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reach_um: Option<i64>,
}

/// 一条有向关系。
#[derive(Debug, Clone, Serialize)]
pub struct Edge {
    pub src: String,
    pub rel: &'static str,
    pub dst: String,
    #[serde(skip_serializing_if = "is_empty_evidence")]
    pub evidence: Evidence,
}

fn is_empty_evidence(e: &Evidence) -> bool {
    e.gap_um.is_none()
        && e.overlap_pct.is_none()
        && e.depth_um.is_none()
        && e.dist_um.is_none()
        && e.reach_um.is_none()
}

/// 任务引用：id + 人话短语。
#[derive(Debug, Clone, Serialize)]
pub struct TaskRef {
    pub id: String,
    pub phrase: String,
}

/// 一帧语义快照。
#[derive(Debug, Clone, Serialize)]
pub struct SceneSnapshot {
    pub schema: &'static str,
    pub spec_hash: String,
    pub task: TaskRef,
    pub tick: u64,
    pub frame: &'static str,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub digest: String,
}

/// 摘要体（不含 `digest` 本身）——摘要就是它的 canonical JSON 折叠。
#[derive(Serialize)]
struct SnapshotBody<'a> {
    schema: &'static str,
    spec_hash: &'a str,
    task: &'a TaskRef,
    tick: u64,
    frame: &'static str,
    nodes: &'a [Node],
    edges: &'a [Edge],
}

/// house splitmix64 折叠，16 hex——与 `spec_hash` / 数据集指纹同族：
/// 查篡改、查漂移，不是密码学。
pub fn fold_hex(bytes: &[u8]) -> String {
    crate::spec::fold_json_hex(bytes)
}

/// fixture 的语义类别：按名字判定（spec 没有 class 字段，v1 不猜几何）。
pub fn fixture_class(name: &str) -> &'static str {
    let n = name.to_ascii_lowercase();
    if n.contains("ground") || n.contains("floor") {
        "ground"
    } else if n.contains("table") || n.contains("desk") || n.contains("counter") {
        "surface"
    } else if n.contains("shelf") {
        "shelf"
    } else if n.contains("bin") || n.contains("tray") || n.contains("basket") || n.contains("bowl")
    {
        "container"
    } else {
        "fixture"
    }
}

/// 节点 id 的 slug：小写、非字母数字折叠成 `-`，避免名字里的空格/冒号破坏 id 语法。
fn slug(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut dash = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.extend(c.to_lowercase());
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// 形状的三轴半尺寸（未旋转）。
fn shape_half_extents(shape: &PropShape) -> [f32; 3] {
    match *shape {
        PropShape::Cuboid { half } => half,
        PropShape::Cylinder { half_h, radius } => [radius, half_h, radius],
        PropShape::Sphere { r } => [r, r, r],
    }
}

/// 四元数 → 旋转矩阵（行主序）。
fn quat_mat(q: [f32; 4]) -> [[f32; 3]; 3] {
    let [x, y, z, w] = q;
    let (xx, yy, zz) = (x * x, y * y, z * z);
    let (xy, xz, yz) = (x * y, x * z, y * z);
    let (wx, wy, wz) = (w * x, w * y, w * z);
    [
        [1.0 - 2.0 * (yy + zz), 2.0 * (xy - wz), 2.0 * (xz + wy)],
        [2.0 * (xy + wz), 1.0 - 2.0 * (xx + zz), 2.0 * (yz - wx)],
        [2.0 * (xz - wy), 2.0 * (yz + wx), 1.0 - 2.0 * (xx + yy)],
    ]
}

/// 旋转后的世界轴对齐半尺寸：`ext_i = Σ_j |R_ij| · half_j`。
fn rotated_half_extents(shape: &PropShape, rot: [f32; 4]) -> [f32; 3] {
    let h = shape_half_extents(shape);
    let m = quat_mat(rot);
    let mut e = [0.0f32; 3];
    for (ei, row) in e.iter_mut().zip(m.iter()) {
        *ei = row[0].abs() * h[0] + row[1].abs() * h[1] + row[2].abs() * h[2];
    }
    e
}

/// 机械臂链长上界（m）：各关节父子 link 原点距离之和 + 末端余量。
/// **几何上界**，不含关节限位——`can_reach=false` 一定够不到，`true` 只说明
/// 距离上不排除。见 `docs/SEMANTIC-SCENE.md` §5。
pub fn chain_reach(robot: &oriera_subsys::RobotSpec) -> f32 {
    let mut sum = 0.0f32;
    for j in &robot.joints {
        if let (Some(p), Some(c)) = (
            robot.links.get(j.parent_link),
            robot.links.get(j.child_link),
        ) {
            let d = [
                c.origin[0] - p.origin[0],
                c.origin[1] - p.origin[1],
                c.origin[2] - p.origin[2],
            ];
            sum += (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        }
    }
    // 末端夹爪余量：TCP 通常比最后一个 link 原点再伸出一截（默认 5 cm）。
    sum + 0.05
}

/// 夹爪张开间隙（m）：有夹爪读 spec，没有就给 8 cm 的保守默认。
fn gripper_gap(robot: &oriera_subsys::RobotSpec) -> f32 {
    robot
        .gripper
        .as_ref()
        .map(|g| g.gap_open)
        .filter(|g| g.is_finite() && *g > 0.0)
        .unwrap_or(0.08)
}

/// 水平投影重叠百分比（0–100）：prop 足迹与 fixture 顶面的交集 / prop 足迹。
fn overlap_pct(
    prop_center: [f32; 3],
    prop_half_xz: (f32, f32),
    fix_center: [f32; 3],
    fix_half: [f32; 3],
) -> i64 {
    let px = (
        prop_center[0] - prop_half_xz.0,
        prop_center[0] + prop_half_xz.0,
    );
    let pz = (
        prop_center[2] - prop_half_xz.1,
        prop_center[2] + prop_half_xz.1,
    );
    let fx = (fix_center[0] - fix_half[0], fix_center[0] + fix_half[0]);
    let fz = (fix_center[2] - fix_half[2], fix_center[2] + fix_half[2]);
    let ix = (px.1.min(fx.1) - px.0.max(fx.0)).max(0.0);
    let iz = (pz.1.min(fz.1) - pz.0.max(fz.0)).max(0.0);
    let area = (px.1 - px.0) * (pz.1 - pz.0);
    if area <= 0.0 {
        return 0;
    }
    (((ix * iz) / area) * 100.0).round() as i64
}

impl SceneSnapshot {
    /// 从**当前**环境状态构建一帧。只读：不写 world、不动 RNG。
    pub fn from_env(env: &TableTopEnv, spec_hash: &str, tick: u64, frame: Frame) -> Self {
        let mut nodes: Vec<Node> = Vec::with_capacity(8 + env.scene.props.len());

        // fixtures（spec 序）
        for f in &env.scene.fixtures {
            let class = fixture_class(&f.name);
            let mut aff = vec!["support"];
            if class == "container" {
                aff.push("container");
            }
            nodes.push(Node {
                id: format!("fixture:{}", slug(&f.name)),
                kind: "fixture",
                class,
                label: f.name.clone(),
                affordances: aff,
                state: "static",
                center_um: um3(f.center),
                box_um: Some(BoxUm {
                    min: um3([
                        f.center[0] - f.half[0],
                        f.center[1] - f.half[1],
                        f.center[2] - f.half[2],
                    ]),
                    max: um3([
                        f.center[0] + f.half[0],
                        f.center[1] + f.half[1],
                        f.center[2] + f.half[2],
                    ]),
                }),
            });
        }

        // props（下标序）：位置取当前物理位姿
        let gap_open = gripper_gap(&env.robot);
        let mut prop_geo: Vec<([f32; 3], [f32; 3])> = Vec::with_capacity(env.scene.props.len());
        for (i, p) in env.scene.props.iter().enumerate() {
            let pose = env.prop_pose(i);
            let center = pose.map(|q| q.pos).unwrap_or([0.0; 3]);
            let rot = pose.map(|q| q.rot).unwrap_or([0.0, 0.0, 0.0, 1.0]);
            let ext = rotated_half_extents(&p.shape, rot);
            prop_geo.push((center, ext));

            let mut aff: Vec<&'static str> = Vec::new();
            let max_extent = ext[0].max(ext[1]).max(ext[2]) * 2.0;
            if max_extent <= gap_open {
                aff.push("graspable");
            }
            let (class, state) = if p.slide.is_some() {
                aff.push("openable");
                ("openable_panel", "free")
            } else if i == 0 {
                ("task_object", "free")
            } else {
                ("clutter", "free")
            };
            nodes.push(Node {
                id: format!("prop:{i}"),
                kind: "prop",
                class,
                label: p.name.clone(),
                affordances: aff,
                state,
                center_um: um3(center),
                box_um: Some(BoxUm {
                    min: um3([center[0] - ext[0], center[1] - ext[1], center[2] - ext[2]]),
                    max: um3([center[0] + ext[0], center[1] + ext[1], center[2] + ext[2]]),
                }),
            });
        }

        // robot:gripper（TCP）与 region:goal
        let tcp = env.ee_pos();
        nodes.push(Node {
            id: "robot:tcp".into(),
            kind: "robot_part",
            class: "manipulator",
            label: "tcp".into(),
            affordances: vec!["manipulate"],
            state: "active",
            center_um: um3(tcp),
            box_um: None,
        });
        nodes.push(Node {
            id: "region:goal".into(),
            kind: "region",
            class: "goal",
            label: env.task_phrase().to_string(),
            affordances: vec!["target"],
            state: "static",
            center_um: um3(env.goal()),
            box_um: None,
        });

        // 边：顺序固定（on → in → holds → can_reach → near）
        let mut edges: Vec<Edge> = Vec::new();
        let mut supported = vec![false; env.scene.props.len()];
        let mut held = vec![false; env.scene.props.len()];

        for (i, (center, ext)) in prop_geo.iter().enumerate() {
            for f in &env.scene.fixtures {
                let class = fixture_class(&f.name);
                if class == "container" {
                    let top = f.center[1] + f.half[1];
                    let bottom = f.center[1] - f.half[1];
                    let inside_xz = (center[0] - f.center[0]).abs() <= f.half[0]
                        && (center[2] - f.center[2]).abs() <= f.half[2];
                    if inside_xz && center[1] < top && center[1] > bottom {
                        edges.push(Edge {
                            src: format!("prop:{i}"),
                            rel: "in",
                            dst: format!("fixture:{}", slug(&f.name)),
                            evidence: Evidence {
                                depth_um: Some(um(top - center[1])),
                                ..Default::default()
                            },
                        });
                        supported[i] = true;
                        continue;
                    }
                }
                let prop_bottom = center[1] - ext[1];
                let fix_top = f.center[1] + f.half[1];
                let gap = prop_bottom - fix_top;
                if gap.abs() > 0.005 {
                    continue;
                }
                let pct = overlap_pct(*center, (ext[0], ext[2]), f.center, f.half);
                if pct < 50 {
                    continue;
                }
                edges.push(Edge {
                    src: format!("prop:{i}"),
                    rel: "on",
                    dst: format!("fixture:{}", slug(&f.name)),
                    evidence: Evidence {
                        gap_um: Some(um(gap)),
                        overlap_pct: Some(pct),
                        ..Default::default()
                    },
                });
                supported[i] = true;
            }
        }

        if env.holding() && !env.scene.props.is_empty() {
            held[0] = true;
            edges.push(Edge {
                src: "robot:tcp".into(),
                rel: "holds",
                dst: "prop:0".into(),
                evidence: Evidence::default(),
            });
        }

        let reach = chain_reach(&env.robot);
        for (i, (center, _)) in prop_geo.iter().enumerate() {
            let d = [tcp[0] - center[0], tcp[1] - center[1], tcp[2] - center[2]];
            let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            if dist <= reach {
                edges.push(Edge {
                    src: "robot:tcp".into(),
                    rel: "can_reach",
                    dst: format!("prop:{i}"),
                    evidence: Evidence {
                        dist_um: Some(um(dist)),
                        reach_um: Some(um(reach)),
                        ..Default::default()
                    },
                });
            }
        }

        for (i, a) in prop_geo.iter().enumerate() {
            for (j, b) in prop_geo.iter().enumerate().skip(i + 1) {
                let (pa, pb) = (a.0, b.0);
                let d = [pa[0] - pb[0], pa[1] - pb[1], pa[2] - pb[2]];
                let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                if dist <= 0.25 {
                    edges.push(Edge {
                        src: format!("prop:{i}"),
                        rel: "near",
                        dst: format!("prop:{j}"),
                        evidence: Evidence {
                            dist_um: Some(um(dist)),
                            ..Default::default()
                        },
                    });
                }
            }
        }

        // 状态回填：held > supported > free
        for node in nodes.iter_mut().filter(|n| n.kind == "prop") {
            let idx: usize = node.id.trim_start_matches("prop:").parse().unwrap();
            node.state = if held[idx] {
                "held"
            } else if supported[idx] {
                "supported"
            } else {
                "free"
            };
        }

        let task = TaskRef {
            id: env.task_id().to_string(),
            phrase: env.task_phrase().to_string(),
        };
        let digest = {
            let body = SnapshotBody {
                schema: "oriera.scene/1",
                spec_hash,
                task: &task,
                tick,
                frame: frame.as_str(),
                nodes: &nodes,
                edges: &edges,
            };
            let bytes = serde_json::to_vec(&body).expect("scene snapshot 序列化不应失败");
            fold_hex(&bytes)
        };

        Self {
            schema: "oriera.scene/1",
            spec_hash: spec_hash.to_string(),
            task,
            tick,
            frame: frame.as_str(),
            nodes,
            edges,
            digest,
        }
    }

    /// 稳定 JSON（紧凑、字段序固定）。摘要就是它的 canonical 形式折叠。
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("scene snapshot 序列化不应失败")
    }

    /// 给模型/人读的紧凑渲染。**不承诺字节稳定**——要对比就比 `digest()`。
    pub fn to_prompt(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "{} · spec {} · tick {} · {}\n",
            self.schema, self.spec_hash, self.tick, self.frame
        ));
        out.push_str(&format!("task: {} — {}\n", self.task.id, self.task.phrase));
        out.push_str("nodes:\n");
        for n in &self.nodes {
            let c = n.center_um;
            let mut line = format!(
                "  {:<18} {:<14} {:<22} center({:.3},{:.3},{:.3})m",
                n.id,
                n.class,
                n.affordances.join(","),
                c[0] as f64 / 1e6,
                c[1] as f64 / 1e6,
                c[2] as f64 / 1e6
            );
            if !n.state.is_empty() {
                line.push_str(&format!(" {}", n.state));
            }
            out.push_str(&line);
            out.push('\n');
        }
        out.push_str("relations:\n");
        for e in &self.edges {
            let mut bits = Vec::new();
            if let Some(g) = e.evidence.gap_um {
                bits.push(format!("gap {g}µm"));
            }
            if let Some(p) = e.evidence.overlap_pct {
                bits.push(format!("overlap {p}%"));
            }
            if let Some(d) = e.evidence.depth_um {
                bits.push(format!("depth {d}µm"));
            }
            if let (Some(d), Some(r)) = (e.evidence.dist_um, e.evidence.reach_um) {
                bits.push(format!(
                    "dist {:.1}cm / reach {:.1}cm",
                    d as f64 / 1e4,
                    r as f64 / 1e4
                ));
            } else if let Some(d) = e.evidence.dist_um {
                bits.push(format!("dist {:.1}cm", d as f64 / 1e4));
            }
            let ev = if bits.is_empty() {
                String::new()
            } else {
                format!(" ({})", bits.join(", "))
            };
            out.push_str(&format!("  {} {} {}{}\n", e.src, e.rel, e.dst, ev));
        }
        out
    }

    /// 快照摘要（16 hex）。
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// 某类节点（按 `class`）。
    pub fn nodes_of_class<'a>(&'a self, class: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.nodes.iter().filter(move |n| n.class == class)
    }

    /// 某条以 `src` 出发、关系为 `rel` 的边的目标 id。
    pub fn targets<'a>(&'a self, src: &'a str, rel: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.edges
            .iter()
            .filter(move |e| e.src == src && e.rel == rel)
            .map(|e| e.dst.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embodied_env::{EmbodiedEnv, TableTopEnv};

    fn snap(env: &TableTopEnv, tick: u64) -> SceneSnapshot {
        SceneSnapshot::from_env(env, "c90869dcf6a04875", tick, Frame::Initial)
    }

    #[test]
    fn default_scene_has_the_core_nodes() {
        let env = TableTopEnv::new();
        let s = snap(&env, 0);
        let ids: Vec<&str> = s.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "fixture:ground",
                "fixture:table",
                "prop:0",
                "robot:tcp",
                "region:goal"
            ]
        );
        assert_eq!(s.schema, "oriera.scene/1");
        assert_eq!(s.digest().len(), 16);
        assert!(s.digest().chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn same_state_same_digest() {
        let env = TableTopEnv::new();
        let a = snap(&env, 0);
        let b = snap(&env, 0);
        assert_eq!(a.digest(), b.digest(), "同一状态两次构建摘要必须相同");
        assert_eq!(a.to_json(), b.to_json());
    }

    #[test]
    fn tick_is_part_of_the_identity() {
        let env = TableTopEnv::new();
        let a = snap(&env, 0);
        let b = snap(&env, 7);
        assert_ne!(a.digest(), b.digest());
    }

    #[test]
    fn cube_rests_on_table_after_reset() {
        let mut env = TableTopEnv::new();
        let _ = env.reset(11);
        let s = snap(&env, 0);
        let on: Vec<(&str, &str)> = s
            .edges
            .iter()
            .filter(|e| e.rel == "on")
            .map(|e| (e.src.as_str(), e.dst.as_str()))
            .collect();
        assert!(
            on.contains(&("prop:0", "fixture:table")),
            "reset 后方块应落在桌上，实际 on 边 = {on:?}"
        );
        let cube = s.nodes.iter().find(|n| n.id == "prop:0").unwrap();
        assert_eq!(cube.state, "supported");
        assert!(cube.affordances.contains(&"graspable"));
    }

    #[test]
    fn json_is_micrometres_and_round_trips() {
        let env = TableTopEnv::new();
        let s = snap(&env, 0);
        let js = s.to_json();
        // 几何字段全整数：反序列化成 Value 后检查 center_um 的三个分量是整数。
        let v: serde_json::Value = serde_json::from_str(&js).unwrap();
        for n in v["nodes"].as_array().unwrap() {
            for c in n["center_um"].as_array().unwrap() {
                assert!(c.is_i64(), "center_um 必须是整数微米: {c}");
            }
            if let Some(b) = n.get("box_um") {
                for c in b["min"].as_array().unwrap() {
                    assert!(c.is_i64());
                }
            }
        }
        assert_eq!(v["digest"].as_str().unwrap(), s.digest());
    }

    #[test]
    fn prompt_renders_nodes_and_relations() {
        let mut env = TableTopEnv::new();
        let _ = env.reset(3);
        let s = snap(&env, 0);
        let p = s.to_prompt();
        assert!(p.contains("task: pick_place@v1"));
        assert!(p.contains("prop:0"));
        assert!(p.contains("on fixture:table"));
    }

    #[test]
    fn fixture_class_is_name_based_and_documented() {
        assert_eq!(fixture_class("ground"), "ground");
        assert_eq!(fixture_class("Table"), "surface");
        assert_eq!(fixture_class("drawer-shelf"), "shelf");
        assert_eq!(fixture_class("bin_1"), "container");
        assert_eq!(fixture_class("weird"), "fixture");
    }

    #[test]
    fn rotated_box_bounds_are_conservative() {
        // 5 cm 立方体（half = 0.025）绕 Y 转 45°：x/z 半尺寸 → (0.025+0.025)/√2 ≈ 0.03536
        let q = [
            0.0,
            (std::f32::consts::FRAC_PI_4 / 2.0).sin(),
            0.0,
            (std::f32::consts::FRAC_PI_4 / 2.0).cos(),
        ];
        let e = rotated_half_extents(&PropShape::default(), q);
        assert!((e[0] - 0.03536).abs() < 1e-4, "got {e:?}");
        assert!((e[2] - 0.03536).abs() < 1e-4, "got {e:?}");
        assert!((e[1] - 0.025).abs() < 1e-6, "y 不应变，got {e:?}");
    }
}
