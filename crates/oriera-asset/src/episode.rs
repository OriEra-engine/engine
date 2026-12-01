//! Episode 契约与 `oriera.episode/1` — RFC 0010
//! （`docs/rfcs/0010-episode-contract.md`），落地 FOUNDATION 法则三 §3.0–3.2：
//! 每个测评 episode 都是可复现的实验单元——场景版本、初始状态、随机种子、
//! 扰动级别、被测本体参数和指标接口，全部显式定义、唯一标识、完整记录。
//!
//! 五节折叠（编码纪律与 [`super::scene_fp`] 同族：长度前缀、节次序固定、
//! splitmix64 同种子）：`scene`（场景指纹整串）/ `contract` / `seed` /
//! `subject` / `metrics`。
//!
//! **与场景指纹的关键差异**：sfp「默认值出身份」（场景节可缺省），episode
//! 契约是实验声明——字段**必填、缺一即拒**。初始状态没写清楚的 episode
//! 不配拥有身份。
//!
//! **指纹不可反推**：[`EpisodeFpRecord`] 必须随测评结果落盘。

use std::collections::BTreeMap;

use serde::Deserialize;
use serde::Serialize;
use serde_json::Value as Json;

use super::scene_fp::{assert_hex, canonical_world, fold_hex, push_len_str, SectionSummary};

/// 指纹协议版本。
pub const EPISODE_VERSION: &str = "oriera.episode/1";

/// episode 契约（`oriera.episode.contract/1`）：五字段必填——类型系统层面
/// 没有 `Option`，JSON 路径缺字段 / 多字段（`deny_unknown_fields`）都在
/// [`EpisodeContract::from_value`] 被拒。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EpisodeContract {
    /// 初始状态：起点位姿 + 朝向。
    pub start: StartPose,
    /// 目标物体 / 区域。
    pub goal: Goal,
    /// 成功判定谓词的规范标识。
    pub success: SuccessSpec,
    /// 最大步数（截断条件；0 = 无意义，拒绝）。
    pub max_steps: u64,
    /// 扰动级别（档位引用 + 参数）。
    pub perturbation: PerturbationSpec,
}

/// 起点位姿 + 朝向。位置 = 整数微米（世界系，`scene_semantic::um` 先例，
/// 防 f32 十进制跨平台漂移）；朝向 = **归一化**四元数 (w,x,y,z) 的
/// `f32::to_bits()` 小端折叠（连续量按位进身份）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartPose {
    pub position_um: [i64; 3],
    pub orientation_qwxyz_bits: [u32; 4],
}

/// 目标：`oriera.scene/1` 稳定 id（#241）或轴对齐区域框（整数微米）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Goal {
    Entity { id: String },
    Region { min_um: [i64; 3], max_um: [i64; 3] },
}

/// 成功判定谓词的规范标识：v1 用 `"task@version"` 字符串 + 参数
/// （对象或 null；有限数值，经 [`canonical_world`] 门）。谓词 DSL 留 v2。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuccessSpec {
    pub task: String,
    pub params: Json,
}

/// 扰动级别：档位 id（引用 spec `randomization` 档位；资产级随机随
/// RFC 0006 P1 种子注册表收编）+ 参数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PerturbationSpec {
    pub level: String,
    pub params: Json,
}

/// 指标接口标识（现有 `EvalProtocol` 的引用）：协议 + 成功判据版本 +
/// protocol 内容 hash（缺席显式标记；实现 hash 防 Goodhart 留 v2）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricsRef {
    /// 指标接口标识（如 `course@v1`）。
    pub protocol: String,
    /// 成功判据版本（如 `v2`）。
    pub success_criteria: String,
    /// protocol 内容 hash hex16；`None` = 缺席显式标记。
    pub protocol_hash: Option<String>,
}

fn validate_params(params: &Json, what: &str) -> Result<(), String> {
    match params {
        Json::Null => Ok(()),
        Json::Object(_) => canonical_world(params).map_err(|e| format!("scene_fp.{what}: {e}")),
        other => Err(format!(
            "scene_fp.{what}: params 须为对象或 null，得到 {other}"
        )),
    }
}

impl EpisodeContract {
    /// JSON → 契约：缺字段 / 多字段 / 类型不符都在这里被拒（serde
    /// `deny_unknown_fields` + 无默认值），随后跑 [`Self::validate`]。
    pub fn from_value(value: &Json) -> Result<Self, String> {
        let contract: Self =
            serde_json::from_value(value.clone()).map_err(|e| format!("scene_fp.contract: {e}"))?;
        contract.validate()?;
        Ok(contract)
    }

    /// 完整性校验：必填语义在类型之外的部分（非空、正步数、params 形状）。
    pub fn validate(&self) -> Result<(), String> {
        if self.max_steps == 0 {
            return Err("scene_fp.contract.max_steps = 0：无意义的 episode".into());
        }
        if self.success.task.trim().is_empty() {
            return Err("scene_fp.contract.success.task: 空".into());
        }
        validate_params(&self.success.params, "contract.success.params")?;
        if self.perturbation.level.trim().is_empty() {
            return Err("scene_fp.contract.perturbation.level: 空".into());
        }
        validate_params(&self.perturbation.params, "contract.perturbation.params")?;
        Ok(())
    }

    /// 规范化 JSON（key 排序由 BTreeMap 保证；有限性经 [`canonical_world`]）。
    pub fn canonical_json(&self) -> Result<String, String> {
        self.validate()?;
        let v = serde_json::to_value(self).expect("契约序列化必成功");
        canonical_world(&v)?;
        Ok(serde_json::to_string(&v).expect("Value 序列化必成功"))
    }
}

impl MetricsRef {
    fn validate(&self) -> Result<(), String> {
        if self.protocol.trim().is_empty() {
            return Err("scene_fp.metrics.protocol: 空".into());
        }
        if self.success_criteria.trim().is_empty() {
            return Err("scene_fp.metrics.success_criteria: 空".into());
        }
        match &self.protocol_hash {
            None => Ok(()),
            Some(h) => assert_hex(h, 16, "metrics.protocol_hash"),
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut b = Vec::new();
        push_len_str(&mut b, &self.protocol);
        push_len_str(&mut b, &self.success_criteria);
        match &self.protocol_hash {
            None => b.push(0),
            Some(h) => {
                b.push(1);
                push_len_str(&mut b, h);
            }
        }
        b
    }
}

/// 组合 episode 身份（RFC 0010）：五节折叠，节次序固定
/// （scene → contract → seed → subject → metrics）。全记录必须随结果落盘。
///
/// - `scene_sfp`：场景指纹整串（`oriera.sfp/1:<hex16>`，RFC 0006）。
/// - `subject`：被测本体身份摘要——具身 = `robot_identity_hash` hex16，
///   其他垂直 = 参数规范化摘要（非空）。
pub fn episode_fp(
    scene_sfp: &str,
    contract: &EpisodeContract,
    seed: u64,
    subject: &str,
    metrics: &MetricsRef,
) -> Result<EpisodeFpRecord, String> {
    const SFP_PREFIX: &str = "oriera.sfp/1:";
    let hex = scene_sfp
        .strip_prefix(SFP_PREFIX)
        .ok_or_else(|| format!("scene_fp.scene = {scene_sfp:?}: 须以 {SFP_PREFIX} 开头"))?;
    assert_hex(hex, 16, "scene.sfp")?;
    let canonical_contract = contract.canonical_json()?;
    metrics.validate()?;
    if subject.trim().is_empty() {
        return Err("scene_fp.subject: 空".into());
    }

    let mut bytes = Vec::new();
    push_len_str(&mut bytes, scene_sfp);
    push_len_str(&mut bytes, &canonical_contract);
    bytes.extend_from_slice(&seed.to_le_bytes());
    push_len_str(&mut bytes, subject);
    bytes.extend_from_slice(&metrics.encode());

    let mut sections = BTreeMap::new();
    sections.insert(
        "scene",
        SectionSummary {
            bytes: scene_sfp.len(),
            fold: fold_hex(scene_sfp.as_bytes()),
        },
    );
    sections.insert(
        "contract",
        SectionSummary {
            bytes: canonical_contract.len(),
            fold: fold_hex(canonical_contract.as_bytes()),
        },
    );
    sections.insert(
        "seed",
        SectionSummary {
            bytes: 8,
            fold: fold_hex(&seed.to_le_bytes()),
        },
    );
    sections.insert(
        "subject",
        SectionSummary {
            bytes: subject.len(),
            fold: fold_hex(subject.as_bytes()),
        },
    );
    let metrics_bytes = metrics.encode();
    sections.insert(
        "metrics",
        SectionSummary {
            bytes: metrics_bytes.len(),
            fold: fold_hex(&metrics_bytes),
        },
    );

    let hex = super::scene_fp::fold(&bytes);
    let hex = format!("{hex:016x}");
    Ok(EpisodeFpRecord {
        version: EPISODE_VERSION,
        episode_id: format!("{EPISODE_VERSION}:{hex}"),
        dir_key: hex[..8].to_string(),
        sections,
        scene: scene_sfp.to_string(),
        contract: contract.clone(),
        seed,
        subject: subject.to_string(),
        metrics: metrics.clone(),
        tool_version: env!("CARGO_PKG_VERSION").to_string(),
    })
}

/// 全记录：**必须随测评结果落盘**。复现实验靠它对齐，判等靠 `episode_id`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EpisodeFpRecord {
    pub version: &'static str,
    /// `oriera.episode/1:<hex16>`。
    pub episode_id: String,
    /// 前 8 hex（目录键惯例同 `spec_hash8`）。
    pub dir_key: String,
    /// 现身各节的诊断摘要。
    pub sections: BTreeMap<&'static str, SectionSummary>,
    pub scene: String,
    pub contract: EpisodeContract,
    pub seed: u64,
    pub subject: String,
    pub metrics: MetricsRef,
    pub tool_version: String,
}

impl EpisodeFpRecord {
    /// 8 位十六进制指纹本体（去掉协议前缀）。
    pub fn hex(&self) -> &str {
        self.episode_id
            .rsplit(':')
            .next()
            .expect("episode_id 恒含 ':'")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn demo_contract() -> EpisodeContract {
        EpisodeContract {
            start: StartPose {
                position_um: [500, 300, 900],
                orientation_qwxyz_bits: [0x3f80_0000, 0, 0, 0x3f80_0000],
            },
            goal: Goal::Entity {
                id: "sem/table_top".into(),
            },
            success: SuccessSpec {
                task: "pick_place@v2".into(),
                params: json!({ "goal_xz_tol_um": 5000 }),
            },
            max_steps: 200,
            perturbation: PerturbationSpec {
                level: "spec-default".into(),
                params: Json::Null,
            },
        }
    }

    fn demo_metrics() -> MetricsRef {
        MetricsRef {
            protocol: "course@v1".into(),
            success_criteria: "v2".into(),
            protocol_hash: Some("0123abcd0123abcd".into()),
        }
    }

    fn demo_input() -> (String, EpisodeContract, u64, String, MetricsRef) {
        (
            "oriera.sfp/1:aedbb6c1e745c204".into(),
            demo_contract(),
            200,
            "0123abcd0123abcd".into(),
            demo_metrics(),
        )
    }

    /// 金样一（RFC 验收①）：固定五节 ⇒ episode_id 逐位钉死。这个常量
    /// 钉住五节的编码、次序与折叠——任何一位变化都必须在此显式失败。
    #[test]
    fn golden_five_sections_pinned() {
        let (sfp, contract, seed, subject, metrics) = demo_input();
        let fp = episode_fp(&sfp, &contract, seed, &subject, &metrics).expect("fp");
        assert_eq!(fp.episode_id, "oriera.episode/1:b8ef1c49b769b960");
        assert_eq!(fp.dir_key.len(), 8);
        assert_eq!(fp.sections.len(), 5);
    }

    /// RFC 验收②：五要素各改一位 ⇒ 身份各自变。
    #[test]
    fn each_element_changes_identity() {
        let (sfp, contract, seed, subject, metrics) = demo_input();
        let base = episode_fp(&sfp, &contract, seed, &subject, &metrics).expect("base");

        let other_sfp = episode_fp(
            "oriera.sfp/1:ffffffffffffffff",
            &contract,
            seed,
            &subject,
            &metrics,
        )
        .expect("sfp");
        assert_ne!(base.episode_id, other_sfp.episode_id, "换场景 ⇒ 变");

        let mut c2 = contract.clone();
        if let Goal::Entity { id } = &mut c2.goal {
            *id = "sem/shelf".into();
        }
        let other_contract = episode_fp(&sfp, &c2, seed, &subject, &metrics).expect("contract");
        assert_ne!(base.episode_id, other_contract.episode_id, "改目标 ⇒ 变");

        let other_seed = episode_fp(&sfp, &contract, seed + 1, &subject, &metrics).expect("seed");
        assert_ne!(base.episode_id, other_seed.episode_id, "换种子 ⇒ 变");

        let other_subject =
            episode_fp(&sfp, &contract, seed, "ffffffffffffffff", &metrics).expect("subject");
        assert_ne!(base.episode_id, other_subject.episode_id, "换本体 ⇒ 变");

        let mut m2 = metrics.clone();
        m2.success_criteria = "v1".into();
        let other_metrics = episode_fp(&sfp, &contract, seed, &subject, &m2).expect("metrics");
        assert_ne!(base.episode_id, other_metrics.episode_id, "换指标接口 ⇒ 变");
    }

    /// RFC 验收③：契约缺字段 / 多字段 / params 形状不对 / 零步数 ⇒ Err。
    #[test]
    fn contract_gate_rejects_incomplete_declarations() {
        let missing_goal = json!({
            "start": { "position_um": [0, 0, 0], "orientation_qwxyz_bits": [0, 0, 0, 0] },
            "success": { "task": "pick_place@v2", "params": null },
            "max_steps": 100,
            "perturbation": { "level": "l0", "params": null },
        });
        assert!(
            EpisodeContract::from_value(&missing_goal).is_err(),
            "缺 goal 必拒"
        );

        let unknown = json!({
            "start": { "position_um": [0, 0, 0], "orientation_qwxyz_bits": [0, 0, 0, 0] },
            "goal": { "Entity": { "id": "x" } },
            "success": { "task": "t@v1", "params": null },
            "max_steps": 100,
            "perturbation": { "level": "l0", "params": null },
            "cheat": true,
        });
        assert!(EpisodeContract::from_value(&unknown).is_err(), "多字段必拒");

        let bad_params = json!({
            "start": { "position_um": [0, 0, 0], "orientation_qwxyz_bits": [0, 0, 0, 0] },
            "goal": { "Region": { "min_um": [0, 0, 0], "max_um": [1, 1, 1] } },
            "success": { "task": "t@v1", "params": [1, 2] },
            "max_steps": 100,
            "perturbation": { "level": "l0", "params": null },
        });
        assert!(
            EpisodeContract::from_value(&bad_params).is_err(),
            "params 数组必拒"
        );

        let mut zero = demo_contract();
        zero.max_steps = 0;
        assert!(zero.validate().is_err(), "零步数必拒");

        let mut empty_task = demo_contract();
        empty_task.success.task = "  ".into();
        assert!(empty_task.validate().is_err(), "空 task 必拒");
    }

    /// 入口闸门：scene 串格式 / 空 subject / 空 protocol 被拒。
    #[test]
    fn input_gates() {
        let (sfp, contract, seed, subject, metrics) = demo_input();
        assert!(
            episode_fp(
                "oriera.episode/1:aaaaaaaaaaaaaaaa",
                &contract,
                seed,
                &subject,
                &metrics
            )
            .is_err(),
            "scene 串必须是 sfp 协议"
        );
        assert!(
            episode_fp(&sfp, &contract, seed, " ", &metrics).is_err(),
            "空 subject 必拒"
        );
        let mut m = metrics.clone();
        m.protocol = "".into();
        assert!(
            episode_fp(&sfp, &contract, seed, &subject, &m).is_err(),
            "空 protocol 必拒"
        );
    }

    /// 全记录与输入一致（record 是对齐用的完整凭据，不是指纹的子集）。
    #[test]
    fn record_carries_full_input() {
        let (sfp, contract, seed, subject, metrics) = demo_input();
        let fp = episode_fp(&sfp, &contract, seed, &subject, &metrics).expect("fp");
        assert_eq!(fp.scene, sfp);
        assert_eq!(fp.contract, contract);
        assert_eq!(fp.seed, seed);
        assert_eq!(fp.subject, subject);
        assert_eq!(fp.metrics, metrics);
        assert_eq!(fp.hex().len(), 16);
    }
}
