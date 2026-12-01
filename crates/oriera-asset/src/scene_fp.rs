//! 场景指纹 `oriera.sfp/1` — RFC 0006（`docs/rfcs/0006-scene-fingerprint.md`），
//! 落地 FOUNDATION 法则三·硬约束一：布局、物体位姿、材质物理参数、光照、
//! 任务定义共同生成唯一版本号；**版本一变，旧结果不得与新结果混用**。
//!
//! 设计 = 「分节复合」：指纹是对「现身的节」按固定次序做 splitmix64 折叠
//! （与具身 `spec.rs::fold_json`、`World::state_hash` 同族同种子——哈希故事
//! 全仓只有一句话：身份 = splitmix64 over 规范化字节）。四个节：
//!
//! | 节 | 输入 | 规范化 |
//! |---|---|---|
//! | `spec` | 具身 `SceneSpec::spec_hash_hex` | 指针 `embodied:<hex16>`，不重序列化 |
//! | `lighting` | [`LightingFp`]（render 侧 `SceneEnv` 的镜像） | `f32::to_bits()` 小端；等于 [`LightingFp::DEFAULT`] ⇒ 整节不现身 |
//! | `assets` | `[(asset_id, sha256)]` | 按 id 排序；缺 digest = 显式 `digest-absent` |
//! | `world` | 非具身场景定义 JSON | [`canonical_world`]：递归拒非有限浮点，key 排序输出 |
//!
//! 规范化总则（RFC）：默认值出身份；浮点一律 `to_bits`；列表按稳定键排序；
//! 节记录 = `len(name)||name||len(bytes)||bytes`（长度前缀防拼接歧义）；
//! 未知节 ⇒ 协议 bump `oriera.sfp/2`，本版拒收（API 是闭集，天然满足）。
//!
//! **指纹不可反推**：[`SceneFpRecord`] 是必须随结果落盘的全记录（含各节输入），
//! 复现实验靠全记录对齐，判等靠指纹串。

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value as Json;

/// 指纹协议版本。
pub const SFP_VERSION: &str = "oriera.sfp/1";

/// 折叠种子（ASCII "oriera"，与 `World::state_hash`、具身 spec_hash 同族）。
const FOLD_SEED: u64 = 0x0000_6f72_6965_7261;

pub(crate) fn mix(mut h: u64, x: u64) -> u64 {
    h ^= x;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 29;
    h = h.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    h ^= h >> 32;
    h
}

/// 与具身 `spec.rs::fold_json` 逐位同款（对同一字节序列给出同一 u64）。
pub(crate) fn fold(bytes: &[u8]) -> u64 {
    let mut h = FOLD_SEED;
    for chunk in bytes.chunks(8) {
        let mut buf = [0u8; 8];
        buf[..chunk.len()].copy_from_slice(chunk);
        h = mix(h, u64::from_le_bytes(buf));
    }
    let tail = (bytes.len() as u64) << 56; // 长度收尾：防 "12" + "3" 与 "1" + "23" 同折叠
    mix(h, tail)
}

pub(crate) fn fold_hex(bytes: &[u8]) -> String {
    format!("{:016x}", fold(bytes))
}

pub(crate) fn push_len_str(b: &mut Vec<u8>, s: &str) {
    b.extend_from_slice(&(s.len() as u64).to_le_bytes());
    b.extend_from_slice(s.as_bytes());
}

fn push_f32(b: &mut Vec<u8>, x: f32) {
    b.extend_from_slice(&x.to_bits().to_le_bytes());
}

fn assert_finite(xs: &[f32], what: &str) -> Result<(), String> {
    if xs.iter().all(|x| x.is_finite()) {
        Ok(())
    } else {
        Err(format!(
            "scene_fp.{what}: 含非有限浮点（NaN/Inf），拒绝入指纹"
        ))
    }
}

pub(crate) fn assert_hex(s: &str, want: usize, what: &str) -> Result<(), String> {
    if s.len() == want && s.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(format!("scene_fp.{what} = {s:?}: 须为 {want} 位十六进制"))
    }
}

/// lighting 节输入：`oriera-render::gpu::SceneEnv` 的逐字段镜像（render 侧
/// 适配器负责 `SceneEnv -> LightingFp`；本 crate 不依赖 render）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct LightingFp {
    pub clear: [f32; 4],
    pub light_dir: [f32; 3],
    pub light_intensity: f32,
    pub sky: Option<SkyFp>,
}

/// 程序化天空参数（`gpu::SceneSky` 的镜像）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct SkyFp {
    pub sun_dir: [f32; 3],
    pub horizon_tint: [f32; 3],
    pub zenith_tint: [f32; 3],
    pub ground_tint: [f32; 3],
    pub sun_radiance: f32,
    pub sun_disc_deg: f32,
    pub overcast: f32,
}

impl LightingFp {
    /// 缺省锚（RFC 0006 决议 4）：`gpu::SceneEnv::DEFAULT` 的逐值镜像
    /// （clear `[0.05, 0.08, 0.13, 1.0]` / light_dir `[-0.45, 0.55, -0.70]`
    /// / intensity `1.0` / sky `None`）。等于缺省 ⇒ lighting 节不现身。
    pub const DEFAULT: Self = Self {
        clear: [0.05, 0.08, 0.13, 1.0],
        light_dir: [-0.45, 0.55, -0.70],
        light_intensity: 1.0,
        sky: None,
    };

    fn is_default(&self) -> bool {
        *self == Self::DEFAULT
    }

    fn encode(&self) -> Vec<u8> {
        let mut b = Vec::new();
        // 定长数组的形状即契约，不写长度前缀；可变内容（sky 的有无）用 tag。
        for x in self.clear {
            push_f32(&mut b, x);
        }
        for x in self.light_dir {
            push_f32(&mut b, x);
        }
        push_f32(&mut b, self.light_intensity);
        match self.sky {
            None => b.push(0),
            Some(sky) => {
                b.push(1);
                for x in [
                    sky.sun_dir,
                    sky.horizon_tint,
                    sky.zenith_tint,
                    sky.ground_tint,
                ] {
                    for v in x {
                        push_f32(&mut b, v);
                    }
                }
                push_f32(&mut b, sky.sun_radiance);
                push_f32(&mut b, sky.sun_disc_deg);
                push_f32(&mut b, sky.overcast);
            }
        }
        b
    }
}

/// assets 节的条目：`digest = None` 即 RFC 的 `digest-absent`（弱化指纹强度
/// 但不变更协议，全记录里必须可见）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AssetRef {
    pub id: String,
    /// SHA-256 十六进制（64 位字符）；`None` = digest 缺席。
    pub digest: Option<String>,
}

/// 构建场景指纹。方法逐一对应四个节；每节返回 `Err` 即拒绝该节
/// （非法输入不静默）。`lighting` 等于缺省、`world` 为空对象/空数组时
/// 该节自动不现身（规范化总则 1：默认值出身份）。
#[derive(Debug, Default)]
pub struct SceneFpBuilder {
    spec: Option<String>,
    lighting: Option<LightingFp>,
    assets: Option<Vec<AssetRef>>,
    world: Option<Json>,
}

impl SceneFpBuilder {
    /// `spec` 节：具身 `SceneSpec::spec_hash_hex`（16 位十六进制指针）。
    pub fn spec_hash(mut self, embodied_hex16: &str) -> Result<Self, String> {
        assert_hex(embodied_hex16, 16, "spec_hash")?;
        self.spec = Some(format!("embodied:{embodied_hex16}"));
        Ok(self)
    }

    /// `lighting` 节；[`LightingFp::DEFAULT`] ⇒ 该节不现身。
    pub fn lighting(mut self, lighting: LightingFp) -> Result<Self, String> {
        for (what, xs) in [
            ("lighting.clear", &lighting.clear[..]),
            ("lighting.light_dir", &lighting.light_dir[..]),
        ] {
            assert_finite(xs, what)?;
        }
        assert_finite(&[lighting.light_intensity], "lighting.light_intensity")?;
        if let Some(sky) = lighting.sky {
            for (what, xs) in [
                ("sky.sun_dir", &sky.sun_dir[..]),
                ("sky.horizon_tint", &sky.horizon_tint[..]),
                ("sky.zenith_tint", &sky.zenith_tint[..]),
                ("sky.ground_tint", &sky.ground_tint[..]),
            ] {
                assert_finite(xs, what)?;
            }
            assert_finite(
                &[sky.sun_radiance, sky.sun_disc_deg, sky.overcast],
                "sky.scalars",
            )?;
        }
        if !lighting.is_default() {
            self.lighting = Some(lighting);
        }
        Ok(self)
    }

    /// `assets` 节：按 id 排序后编码；id 重复即拒绝。
    pub fn assets(mut self, assets: Vec<AssetRef>) -> Result<Self, String> {
        let mut list = assets;
        list.sort_by(|a, b| a.id.cmp(&b.id));
        for a in &list {
            if a.id.is_empty() {
                return Err("scene_fp.assets: 存在空 asset_id".into());
            }
            match &a.digest {
                None => {}
                Some(d) => assert_hex(d, 64, "assets.digest")?,
            }
        }
        if let Some(dup) = list.windows(2).find(|w| w[0].id == w[1].id) {
            return Err(format!("scene_fp.assets: asset_id {:?} 重复", dup[0].id));
        }
        if !list.is_empty() {
            self.assets = Some(list);
        }
        Ok(self)
    }

    /// `world` 节：非具身场景定义。空对象/空数组 ⇒ 该节不现身。
    pub fn world(mut self, world: &Json) -> Result<Self, String> {
        canonical_world(world)?;
        let empty = matches!(world, Json::Object(o) if o.is_empty())
            || matches!(world, Json::Array(a) if a.is_empty());
        if !empty {
            self.world = Some(world.clone());
        }
        Ok(self)
    }

    /// 折叠出指纹与全记录。没有任何节 ⇒ `Err`（空场景没有身份）。
    pub fn finish(self) -> Result<SceneFpRecord, String> {
        let mut canonical = Vec::new();
        let mut sections = BTreeMap::new();

        let put = |canonical: &mut Vec<u8>,
                   sections: &mut BTreeMap<&'static str, SectionSummary>,
                   name: &'static str,
                   bytes: Vec<u8>| {
            canonical.extend_from_slice(&(name.len() as u64).to_le_bytes());
            canonical.extend_from_slice(name.as_bytes());
            canonical.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
            canonical.extend_from_slice(&bytes);
            sections.insert(
                name,
                SectionSummary {
                    bytes: bytes.len(),
                    fold: fold_hex(&bytes),
                },
            );
        };

        if let Some(hex) = &self.spec {
            let mut bytes = Vec::new();
            push_len_str(&mut bytes, hex);
            put(&mut canonical, &mut sections, "spec", bytes);
        }
        if let Some(l) = &self.lighting {
            put(&mut canonical, &mut sections, "lighting", l.encode());
        }
        if let Some(assets) = &self.assets {
            let mut bytes = Vec::new();
            bytes.extend_len(assets.len() as u64);
            for a in assets {
                push_len_str(&mut bytes, &a.id);
                match &a.digest {
                    None => bytes.push(0),
                    Some(d) => {
                        bytes.push(1);
                        push_len_str(&mut bytes, d);
                    }
                }
            }
            put(&mut canonical, &mut sections, "assets", bytes);
        }
        if let Some(world) = &self.world {
            let mut bytes = Vec::new();
            push_len_str(
                &mut bytes,
                &serde_json::to_string(world).expect("Value 序列化必成功"),
            );
            put(&mut canonical, &mut sections, "world", bytes);
        }

        if sections.is_empty() {
            return Err("scene_fp: 没有任何节——空场景没有身份".into());
        }
        let hex = fold_hex(&canonical);
        Ok(SceneFpRecord {
            version: SFP_VERSION,
            sfp: format!("{SFP_VERSION}:{hex}"),
            dir_key: hex[..8].to_string(),
            sections,
            spec: self.spec,
            lighting: self.lighting,
            assets: self.assets,
            world: self.world,
            tool_version: env!("CARGO_PKG_VERSION").to_string(),
        })
    }
}

/// 具身评测的组合捷径（RFC 0006 落地步骤 2 的接线入口）：`spec` 节 = 指针，
/// lighting/assets 有则现身。render 侧经 `SceneEnv::lighting_fp()` 得到
/// `Option<LightingFp>` 传入（本 crate 不依赖 render，镜像在 render 侧）。
/// 全记录必须随结果落盘（指纹不可反推）。
pub fn embodied_scene_fp(
    spec_hash_hex: &str,
    lighting: Option<LightingFp>,
    assets: Vec<AssetRef>,
) -> Result<SceneFpRecord, String> {
    let builder = SceneFpBuilder::default().spec_hash(spec_hash_hex)?;
    let builder = match lighting {
        Some(l) => builder.lighting(l)?,
        None => builder,
    };
    builder.assets(assets)?.finish()
}

trait ExtendLen {
    fn extend_len(&mut self, n: u64);
}
impl ExtendLen for Vec<u8> {
    fn extend_len(&mut self, n: u64) {
        self.extend_from_slice(&n.to_le_bytes());
    }
}

/// 单节的诊断摘要（全记录里每节一条）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SectionSummary {
    pub bytes: usize,
    /// 该节字节的 splitmix64 摘要（诊断用；判等看 `sfp`）。
    pub fold: String,
}

/// 全记录：**必须随测评结果落盘**。复现实验靠它对齐，判等靠 `sfp` 串。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SceneFpRecord {
    pub version: &'static str,
    /// `oriera.sfp/1:<hex16>`。
    pub sfp: String,
    /// 前 8 hex，`runs/<dir_key>/` 目录键（与 spec_hash8 惯例一致）。
    pub dir_key: String,
    /// 现身各节的诊断摘要。
    pub sections: BTreeMap<&'static str, SectionSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lighting: Option<LightingFp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assets: Option<Vec<AssetRef>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub world: Option<Json>,
    pub tool_version: String,
}

impl SceneFpRecord {
    /// 8 位十六进制指纹本体（去掉协议前缀）。
    pub fn hex(&self) -> &str {
        self.sfp.rsplit(':').next().expect("sfp 恒含 ':'")
    }
}

/// `world` 节的门（RFC 0006 决议 1：门在原语侧，一次实现处处受门）：
/// 递归拒绝非有限浮点；key 排序由 serde_json 保证（workspace 未开
/// `preserve_order`，`Map` 即 BTreeMap）。已知限制：重复 key 在 `Value`
/// 层已被 last-wins 吞掉，本门不做文本级重复键检测；非有限浮点经 `json!`
/// 宏会先变成 `null`（产生端须自觉用微米整数/有限 f64），非有限检查属纵深防御。
pub fn canonical_world(world: &Json) -> Result<(), String> {
    match world {
        Json::Number(n) => {
            if n.as_f64().map(|f| f.is_finite()).unwrap_or(false) || n.is_i64() || n.is_u64() {
                Ok(())
            } else {
                Err(format!("scene_fp.world: 非有限数值 {n}"))
            }
        }
        Json::Array(a) => {
            for (i, v) in a.iter().enumerate() {
                canonical_world(v).map_err(|e| format!("scene_fp.world[{i}]: {e}"))?;
            }
            Ok(())
        }
        Json::Object(o) => {
            for (k, v) in o {
                canonical_world(v).map_err(|e| format!("scene_fp.world.{k}: {e}"))?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn full_builder() -> SceneFpBuilder {
        SceneFpBuilder::default()
            .spec_hash("c90869dcf6a04875")
            .expect("golden spec")
            .lighting(LightingFp {
                clear: [0.1, 0.2, 0.3, 1.0],
                light_dir: [-0.5, 0.5, -0.5],
                light_intensity: 1.7,
                sky: Some(SkyFp {
                    sun_dir: [0.4, 0.8, 0.1],
                    horizon_tint: [0.9, 0.7, 0.5],
                    zenith_tint: [0.2, 0.4, 0.9],
                    ground_tint: [0.5, 0.4, 0.3],
                    sun_radiance: 8.0,
                    sun_disc_deg: 0.53,
                    overcast: 0.2,
                }),
            })
            .expect("non-default lighting")
            .assets(vec![
                AssetRef {
                    id: "scene.ply".into(),
                    digest: Some("ab".repeat(32)),
                },
                AssetRef {
                    id: "wall_tex.png".into(),
                    digest: None,
                },
            ])
            .expect("assets")
            .world(&json!({"room": {"bounds_um": [0, 0, 0, 6000, 2800, 5000], "doors": 2}}))
            .expect("world")
    }

    /// 金样一（RFC 验收①）：固定节输入 ⇒ 指纹逐位一致。这个常量钉住
    /// 全部节的编码、次序与折叠——任何一位变化都必须在此显式失败。
    #[test]
    fn golden_full_identity() {
        let fp = full_builder().finish().expect("finish");
        assert_eq!(fp.sfp, format!("{SFP_VERSION}:aedbb6c1e745c204"));
        assert_eq!(fp.dir_key.len(), 8);
        assert_eq!(fp.sections.len(), 4);
    }

    /// RFC 验收②：改一盏灯 ⇒ 指纹变。
    #[test]
    fn lighting_bit_flip_changes_sfp() {
        let base = full_builder().finish().expect("base");
        let mut l = LightingFp {
            clear: [0.1, 0.2, 0.3, 1.0],
            light_dir: [-0.5, 0.5, -0.5],
            light_intensity: 1.7,
            sky: None,
        };
        let a = SceneFpBuilder::default()
            .spec_hash("c90869dcf6a04875")
            .expect("spec")
            .lighting(l)
            .expect("lighting")
            .finish()
            .expect("finish");
        l.light_intensity = 1.8;
        let b = SceneFpBuilder::default()
            .spec_hash("c90869dcf6a04875")
            .expect("spec")
            .lighting(l)
            .expect("lighting")
            .finish()
            .expect("finish");
        assert_ne!(a.sfp, b.sfp);
        assert_ne!(a.sfp, base.sfp, "有天空与无天空必须是不同场景");
    }

    /// RFC 验收③：换资产 digest ⇒ 指纹变；digest 缺席是不同身份。
    #[test]
    fn asset_digest_change_changes_sfp() {
        let mk = |digest: Option<&str>| {
            SceneFpBuilder::default()
                .spec_hash("c90869dcf6a04875")
                .expect("spec")
                .assets(vec![AssetRef {
                    id: "scene.ply".into(),
                    digest: digest.map(|d| d.to_string()),
                }])
                .expect("assets")
                .finish()
                .expect("finish")
        };
        let with = mk(Some(&"cd".repeat(32)));
        let other = mk(Some(&"ef".repeat(32)));
        let absent = mk(None);
        assert_ne!(with.sfp, other.sfp);
        assert_ne!(with.sfp, absent.sfp);
        assert!(absent
            .assets
            .as_ref()
            .expect("record")
            .iter()
            .all(|a| a.digest.is_none()));
    }

    /// RFC 验收④：缺省 = 显式默认 ⇒ 同一指纹（lighting 节不现身）。
    #[test]
    fn default_lighting_is_no_lighting() {
        let explicit = SceneFpBuilder::default()
            .spec_hash("c90869dcf6a04875")
            .expect("spec")
            .lighting(LightingFp::DEFAULT)
            .expect("default lighting")
            .finish()
            .expect("finish");
        let omitted = SceneFpBuilder::default()
            .spec_hash("c90869dcf6a04875")
            .expect("spec")
            .finish()
            .expect("finish");
        assert_eq!(explicit.sfp, omitted.sfp);
        assert!(explicit.lighting.is_none());
        assert!(!explicit.sections.contains_key("lighting"));
    }

    /// 节次序固定：按不同顺序喂节，指纹一致（全记录字段顺序除外）。
    #[test]
    fn section_order_is_canonical() {
        let a = full_builder().finish().expect("a");
        let b = SceneFpBuilder::default()
            .world(&json!({"room": {"bounds_um": [0, 0, 0, 6000, 2800, 5000], "doors": 2}}))
            .expect("world")
            // 同内容、反序喂入（assets 编码前按 id 排序，节次序固定）：
            .assets(vec![
                AssetRef {
                    id: "wall_tex.png".into(),
                    digest: None,
                },
                AssetRef {
                    id: "scene.ply".into(),
                    digest: Some("ab".repeat(32)),
                },
            ])
            .expect("assets")
            .lighting(full_lighting())
            .expect("lighting")
            .spec_hash("c90869dcf6a04875")
            .expect("spec")
            .finish()
            .expect("b");
        assert_eq!(a.sfp, b.sfp);
    }

    fn full_lighting() -> LightingFp {
        LightingFp {
            clear: [0.1, 0.2, 0.3, 1.0],
            light_dir: [-0.5, 0.5, -0.5],
            light_intensity: 1.7,
            sky: Some(SkyFp {
                sun_dir: [0.4, 0.8, 0.1],
                horizon_tint: [0.9, 0.7, 0.5],
                zenith_tint: [0.2, 0.4, 0.9],
                ground_tint: [0.5, 0.4, 0.3],
                sun_radiance: 8.0,
                sun_disc_deg: 0.53,
                overcast: 0.2,
            }),
        }
    }

    /// 门（决议 1）：world 里的 NaN/Inf 被拒；空对象 ⇒ 节不现身。
    #[test]
    fn world_gate_empty_and_null_semantics() {
        assert_eq!(
            json!({"x": f64::NAN}),
            json!({"x": null}),
            "json! 宏把 NaN/Inf 转 null（产生端约定见 canonical_world 文档）"
        );
        assert!(SceneFpBuilder::default().world(&json!({"x": null})).is_ok());
        let empty = SceneFpBuilder::default()
            .spec_hash("c90869dcf6a04875")
            .expect("spec")
            .world(&json!({}))
            .expect("empty world is ok")
            .finish()
            .expect("finish");
        assert!(!empty.sections.contains_key("world"));
        assert!(
            SceneFpBuilder::default().finish().is_err(),
            "空场景没有身份"
        );
    }

    /// 折叠家族钉子：与具身 spec_hash 同款 mix 的回归钉（换哈希函数必须
    /// 在此显式失败；具身侧由其金标 c90869dcf6a04875 钉住）。
    #[test]
    fn fold_family_pin() {
        assert_eq!(fold_hex(b"oriera"), "f0e49dc1dca1937f");
    }
}
