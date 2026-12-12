//! 场景契约：把「一个场景」抽成 `reset / step` + 版本化规格，场景实现只实现 trait。
//!
//! 为什么单独一个模块：`hazard.rs` 是**场景 1 的物理与判据**，不是引擎框架。
//! 第二个场景（`leak2.rs`，二次泄漏 + 通风联动）进来时不许再往 `hazard.rs` 里塞
//! 分支——所以这里的 `SceneEnv` 只规定四件事：
//!
//! 1. **观测与动作是带版本、带字段名、带单位的规格**（[`VecSpec`]）。没有这一层，
//!    两个场景的 40 维会悄悄错位，跨场景的数字就不可比。
//! 2. **`reset(seed) -> obs`、`step(action) -> StepOut`**，动作越界由场景自己裁死，
//!    不把「裁剪规则」泄漏给调用方。
//! 3. **记录由场景自己序列化**（[`SceneEnv::row_json`]）：一集的 trace 是场景的
//!    可追责单位，CLI 只负责把字符串按 tick 顺序拼成文件。
//! 4. **判据阶段显式**（[`StageSpec`]）：场景 2 的分三段判据是规格的一部分，
//!    失败要说清「卡在第几段、哪一条、差多少」。
//!
//! 新增场景 = 实现 `SceneEnv` + 在 [`SCENES`] 里登记一行；引擎核心（`hazard.rs`、
//! `leak2.rs` 的物理）与回放页面都不需要动。

use crate::hazard::{HazardConfig, HazardEnv, Preset, Scenario, RESIDUAL_DIM};

/// 观测（或动作）的一维：名字 + 单位。`unit` 为空串表示无量纲。
#[derive(Debug, Clone, Copy)]
pub struct FieldSpec {
    pub name: &'static str,
    pub unit: &'static str,
}

/// 定长向量的规格：版本号 + 逐维字段。维度 = `fields.len()`，不再单独记一个数，
/// 免得两处对不上。
#[derive(Debug, Clone, Copy)]
pub struct VecSpec {
    /// 语义版本：字段含义/顺序一变就升版，旧记录不能混读。
    pub version: &'static str,
    pub fields: &'static [FieldSpec],
}

impl VecSpec {
    pub fn dim(&self) -> usize {
        self.fields.len()
    }
    /// 按名字取下标——训练/可视化按名字取，不按魔法数字。
    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.name == name)
    }
}

/// 判据的一段：断源 / 通风 / 撤离。场景 2 三段全过才算处置完成。
#[derive(Debug, Clone, Copy)]
pub struct StageSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub criteria: &'static [&'static str],
}

/// 一个场景的完整规格（`env list` 打的就是这份）。
#[derive(Debug, Clone, Copy)]
pub struct SceneSpec {
    pub id: &'static str,
    pub version: &'static str,
    pub name: &'static str,
    pub obs: VecSpec,
    pub act: VecSpec,
    pub stages: &'static [StageSpec],
    /// 一集固定要判成的东西（场景 1 一条、场景 2 三段）。
    pub hold_ticks: u64,
    pub max_ticks: u64,
    pub presets: &'static [&'static str],
    /// 骗人的地方写在规格里：模型口径一句话。
    pub model_note: &'static str,
}

/// `step` 的返回：观测 + 奖励 + 是否结束 + 当帧那句话。
#[derive(Debug, Clone)]
pub struct StepOut {
    pub obs: Vec<f32>,
    pub reward: f64,
    pub done: bool,
    /// 当前处在第几段（0 起；场景 1 恒为 0）。
    pub stage: usize,
    /// 当帧的人话理由（判定用，页面直接显示）。
    pub reason: String,
}

/// 场景契约。对象安全，`Box<dyn SceneEnv>` 直接进注册表。
pub trait SceneEnv {
    fn spec(&self) -> &'static SceneSpec;
    fn reset(&mut self, seed: u64) -> Vec<f32>;
    fn step(&mut self, action: &[f32]) -> StepOut;
    fn tick(&self) -> u64;
    fn max_ticks(&self) -> u64;
    fn done_tick(&self) -> Option<u64>;
    /// 终局失败的时刻（不可挽回，比如硬件卡死）。成功看 `done_tick`，
    /// 两个都为 `None` 才是「跑完预算还没做完」。默认：本场景没有终局失败。
    fn failed_tick(&self) -> Option<u64> {
        None
    }
    /// 一集的结论（一句话）。CLI 直接打印；默认空串。
    fn verdict(&self) -> String {
        String::new()
    }
    /// 刚才那一 tick 的记录行（JSON，一行）。
    fn row_json(&self) -> String;
    /// 结算（JSON）。
    fn summary_json(&self) -> String;
    /// 场景常数快照（JSON，页面顶部那份说明）。
    fn meta_json(&self, preset: &str) -> String;
}

// ---------------------------------------------------------------------------
// 场景 1：危化阀门（`hazard.rs`）—— 这里只是**适配器**，物理与判据仍在原处
// ---------------------------------------------------------------------------

const HAZARD_OBS: &[FieldSpec] = &[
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
        name: "open_frac",
        unit: "1",
    },
    FieldSpec {
        name: "grip",
        unit: "bool",
    },
    FieldSpec {
        name: "flow_frac",
        unit: "1",
    },
    FieldSpec {
        name: "conc_p0",
        unit: "mg/m3",
    },
    FieldSpec {
        name: "conc_p1",
        unit: "mg/m3",
    },
    FieldSpec {
        name: "conc_p2",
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
        name: "ok_open",
        unit: "bool",
    },
    FieldSpec {
        name: "ok_flow",
        unit: "bool",
    },
    FieldSpec {
        name: "ok_conc",
        unit: "bool",
    },
    FieldSpec {
        name: "ok_safe",
        unit: "bool",
    },
    FieldSpec {
        name: "hold_progress",
        unit: "1",
    },
    FieldSpec {
        name: "d_safe_ratio",
        unit: "1",
    },
    FieldSpec {
        name: "d_wheel_ratio",
        unit: "1",
    },
    FieldSpec {
        name: "wheel_lag",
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
        name: "script_open",
        unit: "deg",
    },
    FieldSpec {
        name: "conc_p0_tol",
        unit: "1",
    },
    FieldSpec {
        name: "conc_p1_tol",
        unit: "1",
    },
    FieldSpec {
        name: "conc_p2_tol",
        unit: "1",
    },
    FieldSpec {
        name: "done",
        unit: "bool",
    },
    FieldSpec {
        name: "seen_all_ok",
        unit: "bool",
    },
    FieldSpec {
        name: "bind_travel",
        unit: "deg",
    },
    FieldSpec {
        name: "turn_scale",
        unit: "1",
    },
];

const HAZARD_ACT: &[FieldSpec] = &[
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

const HAZARD_STAGES: &[StageSpec] = &[StageSpec {
    id: "dispose",
    name: "处置",
    criteria: &[
        "开度 ≤ 5°",
        "流量 ≤ 额定 5%",
        "三点浓度 ≤ 阈值",
        "臂在安全位",
    ],
}];

pub static HAZARD_SPEC: SceneSpec = SceneSpec {
    id: "hazard",
    version: "hazard/1",
    name: "单阀危化泄漏（关阀 → 等扩散 → 撤离）",
    obs: VecSpec {
        version: "hazard.obs/1",
        fields: HAZARD_OBS,
    },
    act: VecSpec {
        version: "hazard.act/1",
        fields: HAZARD_ACT,
    },
    stages: HAZARD_STAGES,
    hold_ticks: crate::hazard::HOLD_TICKS,
    max_ticks: crate::hazard::MAX_TICKS,
    presets: &["nominal", "stiff", "novent", "compound", "marginal"],
    model_note: "集中参数一阶扩散（三个采样点、无网格），不是 CFD",
};

/// 场景 1 的适配器：`HazardEnv` 一行不动，这里只做 `Vec<f32>` ↔ `[f32; N]` 的搬运。
pub struct HazardScene {
    env: HazardEnv,
    row: String,
    preset: Preset,
}

impl HazardScene {
    pub fn new(preset: Preset) -> Self {
        let mut cfg = HazardConfig::default();
        let mut sc = Scenario::from_seed(0);
        preset.apply(&mut cfg, &mut sc);
        let mut env = HazardEnv::with_preset(&cfg, &sc, preset, crate::hazard::MAX_TICKS);
        env.reset(0);
        Self {
            env,
            row: String::new(),
            preset,
        }
    }
}

impl SceneEnv for HazardScene {
    fn spec(&self) -> &'static SceneSpec {
        &HAZARD_SPEC
    }

    fn reset(&mut self, seed: u64) -> Vec<f32> {
        self.env.reset(seed);
        self.env.observe().to_vec()
    }

    fn step(&mut self, action: &[f32]) -> StepOut {
        debug_assert_eq!(action.len(), RESIDUAL_DIM);
        let mut a = [0.0f32; RESIDUAL_DIM];
        a.copy_from_slice(&action[..RESIDUAL_DIM.min(action.len())]);
        let out = self.env.step(a);
        self.row = crate::hazard::row_json(&out.row);
        StepOut {
            obs: out.obs.to_vec(),
            reward: out.reward,
            done: out.done,
            stage: 0,
            reason: out.row.reason.clone(),
        }
    }

    fn tick(&self) -> u64 {
        self.env.tick()
    }
    fn max_ticks(&self) -> u64 {
        self.env.max_ticks()
    }
    fn done_tick(&self) -> Option<u64> {
        self.env.done_tick()
    }
    fn row_json(&self) -> String {
        self.row.clone()
    }

    fn summary_json(&self) -> String {
        format!(
            "{{\"schema\":\"oriera.hazard-valve.summary/1\",\"scene\":\"hazard\",\
             \"preset\":\"{}\",\"ticks\":{},\"done_tick\":{},\"peak_conc_mg_m3\":{:.4},\
             \"exposure_mg_s_m3\":{:.3},\"rebound\":{},\"stages\":[]}}",
            self.preset.name(),
            self.env.tick(),
            self.env
                .done_tick()
                .map(|t| t.to_string())
                .unwrap_or_else(|| "null".into()),
            self.env.peak_conc(),
            self.env.exposure(),
            self.env.rebound()
        )
    }

    fn meta_json(&self, _preset: &str) -> String {
        let mut cfg = HazardConfig::default();
        let mut sc = Scenario::from_seed(0);
        self.preset.apply(&mut cfg, &mut sc);
        format!(
            "{{\"schema\":\"oriera.scene.trace/1\",\"scene\":\"hazard\",\"spec\":{}}}",
            crate::hazard::spec_snapshot_preset(&cfg, &sc, self.preset)
        )
    }
}

// ---------------------------------------------------------------------------
// 注册表
// ---------------------------------------------------------------------------

/// 场景 id → 构造函数。加场景就在这里加一行，别去动物理实现。
pub fn build(scene: &str, preset: &str) -> Result<Box<dyn SceneEnv>, String> {
    match scene {
        "hazard" => {
            let p =
                Preset::parse(preset).ok_or_else(|| format!("场景 hazard 不认识档位 {preset}"))?;
            Ok(Box::new(HazardScene::new(p)))
        }
        "leak2" => {
            let p = crate::leak2::Preset2::parse(preset).ok_or_else(|| {
                format!("场景 leak2 认识 normal|stuck_branch|fan_late|branch_seized，收到 {preset}")
            })?;
            Ok(Box::new(crate::leak2::Leak2Scene::new(p)))
        }
        "chlorine-room" => {
            let p = crate::chlorine_room::Preset3::parse(preset).ok_or_else(|| {
                format!("场景 chlorine-room 认识 sealed|abort|proceed|timeout，收到 {preset}")
            })?;
            Ok(Box::new(crate::chlorine_room::ChlorineScene::new(p)))
        }
        other => Err(format!(
            "没有场景 {other}（只有 hazard / leak2 / chlorine-room）"
        )),
    }
}

/// 所有场景的规格，`env list` 直接打这个。
pub fn all_specs() -> Vec<&'static SceneSpec> {
    vec![
        &HAZARD_SPEC,
        &crate::leak2::LEAK2_SPEC,
        &crate::chlorine_room::CHLORINE_SPEC,
    ]
}

/// `env list` 的人类可读输出。
pub fn list_text() -> String {
    let mut out = String::new();
    for s in all_specs() {
        out.push_str(&format!("{}  ({})\n  {}\n", s.id, s.version, s.name));
        out.push_str(&format!("  obs {} 维 [{}]\n", s.obs.dim(), s.obs.version));
        for (i, f) in s.obs.fields.iter().enumerate() {
            out.push_str(&format!("    {i:>2}  {:<18} {}\n", f.name, f.unit));
        }
        out.push_str(&format!(
            "  action {} 维 [{}]\n",
            s.act.dim(),
            s.act.version
        ));
        for (i, f) in s.act.fields.iter().enumerate() {
            out.push_str(&format!("    {i:>2}  {:<18} {}\n", f.name, f.unit));
        }
        for st in s.stages {
            out.push_str(&format!(
                "  段 {} {}：{}\n",
                st.id,
                st.name,
                st.criteria.join(" ∧ ")
            ));
        }
        out.push_str(&format!(
            "  保持 {} tick · 预算 {} tick · 档位 {}\n\n",
            s.hold_ticks,
            s.max_ticks,
            s.presets.join("|")
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_are_self_consistent() {
        for s in all_specs() {
            assert_eq!(s.obs.dim(), s.obs.fields.len());
            assert_eq!(s.act.dim(), s.act.fields.len());
            assert!(!s.stages.is_empty(), "{} 没有判据段", s.id);
            // 场景 1 的观测维度必须与 hazard.rs 的常量一致，不然适配器会悄悄错位
            if s.id == "hazard" {
                assert_eq!(s.obs.dim(), crate::hazard::OBS_DIM);
                assert_eq!(s.act.dim(), RESIDUAL_DIM);
            }
        }
    }

    #[test]
    fn registry_lists_all_scenes() {
        let ids: Vec<&str> = all_specs().iter().map(|s| s.id).collect();
        assert_eq!(ids, vec!["hazard", "leak2", "chlorine-room"]);
        assert!(build("hazard", "nominal").is_ok());
        assert!(build("leak2", "normal").is_ok());
        assert!(build("leak2", "nominal").is_err());
        assert!(build("chlorine-room", "abort").is_ok());
        assert!(build("chlorine-room", "normal").is_err());
        assert!(build("nope", "normal").is_err());
    }

    #[test]
    fn hazard_adapter_is_deterministic_and_matches_zero_residual() {
        let mut a = HazardScene::new(Preset::Nominal);
        let mut b = HazardScene::new(Preset::Nominal);
        a.reset(7);
        b.reset(7);
        let mut rows_a = Vec::new();
        let mut rows_b = Vec::new();
        for _ in 0..600 {
            let oa = a.step(&[0.0; 4]);
            let _ob = b.step(&[0.0; 4]);
            rows_a.push(a.row_json());
            rows_b.push(b.row_json());
            assert_eq!(oa.obs.len(), b.spec().obs.dim());
            if oa.done {
                break;
            }
        }
        assert_eq!(rows_a, rows_b);
    }
}
