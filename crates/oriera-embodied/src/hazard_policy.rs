//! 残差策略：动作 = 脚本输出 + 小网络输出（缩放后裁剪）。
//!
//! 网络是手写前馈：`40 → 24 → 4`，tanh 两处，**1084 个参数**（≤ 2000）。
//! 输入就是 [`crate::hazard::HazardEnv::observe`] 的定长 obs，不接视觉。
//! 训练用 ARS（无梯度、可并行、确定性），权重导出成 JSON 供页面/CLI 回放。

use crate::hazard::{OBS_DIM, RESIDUAL_DIM};

/// 隐层宽度。
pub const HIDDEN: usize = 24;

#[derive(Clone, Debug)]
pub struct ResidualPolicy {
    pub w1: Vec<f32>, // HIDDEN × OBS_DIM
    pub b1: Vec<f32>, // HIDDEN
    pub w2: Vec<f32>, // RESIDUAL_DIM × HIDDEN
    pub b2: Vec<f32>, // RESIDUAL_DIM
    /// 输出缩放：网络出 tanh ∈ [-1,1]，乘这个数就是「残留动作比例」。
    pub scale: f32,
}

impl Default for ResidualPolicy {
    fn default() -> Self {
        Self::zeros()
    }
}

impl ResidualPolicy {
    /// 全零 = 纯脚本（训练起点，也是「脚本基线」）。
    pub fn zeros() -> Self {
        ResidualPolicy {
            w1: vec![0.0; HIDDEN * OBS_DIM],
            b1: vec![0.0; HIDDEN],
            w2: vec![0.0; RESIDUAL_DIM * HIDDEN],
            b2: vec![0.0; RESIDUAL_DIM],
            scale: 1.0,
        }
    }

    pub fn param_count() -> usize {
        HIDDEN * OBS_DIM + HIDDEN + RESIDUAL_DIM * HIDDEN + RESIDUAL_DIM
    }

    /// 展平成一条参数向量（ARS 在这里加减扰动）。
    pub fn params(&self) -> Vec<f32> {
        let mut v = Vec::with_capacity(Self::param_count());
        v.extend_from_slice(&self.w1);
        v.extend_from_slice(&self.b1);
        v.extend_from_slice(&self.w2);
        v.extend_from_slice(&self.b2);
        v
    }

    pub fn set_params(&mut self, p: &[f32]) {
        debug_assert_eq!(p.len(), Self::param_count());
        let (n1, n2, n3, n4) = (
            HIDDEN * OBS_DIM,
            HIDDEN,
            RESIDUAL_DIM * HIDDEN,
            RESIDUAL_DIM,
        );
        self.w1.copy_from_slice(&p[0..n1]);
        self.b1.copy_from_slice(&p[n1..n1 + n2]);
        self.w2.copy_from_slice(&p[n1 + n2..n1 + n2 + n3]);
        self.b2.copy_from_slice(&p[n1 + n2 + n3..n1 + n2 + n3 + n4]);
    }

    /// 前向：返回每个残留动作分量的系数 ∈ [-scale, scale]。
    pub fn act(&self, obs: &[f32; OBS_DIM]) -> [f32; RESIDUAL_DIM] {
        let mut h = [0.0f32; HIDDEN];
        for (j, hj) in h.iter_mut().enumerate() {
            let mut acc = self.b1[j];
            let row = &self.w1[j * OBS_DIM..(j + 1) * OBS_DIM];
            for (k, w) in row.iter().enumerate() {
                acc += w * obs[k];
            }
            *hj = acc.tanh();
        }
        let mut out = [0.0f32; RESIDUAL_DIM];
        for (i, oi) in out.iter_mut().enumerate() {
            let mut acc = self.b2[i];
            let row = &self.w2[i * HIDDEN..(i + 1) * HIDDEN];
            for (j, w) in row.iter().enumerate() {
                acc += w * h[j];
            }
            *oi = acc.tanh() * self.scale;
        }
        out
    }

    /// 导出 JSON（固定格式、固定精度：同权重同字节）。
    pub fn to_json(&self) -> String {
        fn arr(v: &[f32]) -> String {
            let mut s = String::with_capacity(v.len() * 12);
            s.push('[');
            for (i, x) in v.iter().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                s.push_str(&format!("{:.6}", x));
            }
            s.push(']');
            s
        }
        format!(
            "{{\"obs_dim\":{},\"hidden\":{},\"out_dim\":{},\"scale\":{:.6},\n \"w1\":{},\n \"b1\":{},\n \"w2\":{},\n \"b2\":{}}}\n",
            OBS_DIM,
            HIDDEN,
            RESIDUAL_DIM,
            self.scale,
            arr(&self.w1),
            arr(&self.b1),
            arr(&self.w2),
            arr(&self.b2)
        )
    }

    /// 读回 JSON（只认自己写出来的这份格式，够用且零依赖）。
    pub fn from_json(s: &str) -> Option<Self> {
        fn arr(s: &str, key: &str) -> Option<Vec<f32>> {
            let i = s.find(&format!("\"{key}\""))?;
            let start = s[i..].find('[')? + i + 1;
            let end = s[start..].find(']')? + start;
            s[start..end]
                .split(',')
                .map(|t| t.trim().parse::<f32>().ok())
                .collect()
        }
        fn scalar(s: &str, key: &str) -> Option<f32> {
            let i = s.find(&format!("\"{key}\""))?;
            let rest = &s[i + key.len() + 2..];
            let start = rest.find(':')? + 1;
            let tail = &rest[start..];
            let end = tail.find([',', '}']).unwrap_or(tail.len());
            tail[..end].trim().parse::<f32>().ok()
        }
        let mut p = ResidualPolicy {
            w1: arr(s, "w1")?,
            b1: arr(s, "b1")?,
            w2: arr(s, "w2")?,
            b2: arr(s, "b2")?,
            scale: scalar(s, "scale").unwrap_or(1.0),
        };
        if p.w1.len() != HIDDEN * OBS_DIM
            || p.b1.len() != HIDDEN
            || p.w2.len() != RESIDUAL_DIM * HIDDEN
            || p.b2.len() != RESIDUAL_DIM
        {
            return None;
        }
        p.scale = p.scale.clamp(0.0, 1.0);
        Some(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn param_count_is_under_budget() {
        assert_eq!(ResidualPolicy::param_count(), 1084);
        assert!(ResidualPolicy::param_count() <= 2000);
    }

    #[test]
    fn zero_policy_is_a_no_op() {
        let p = ResidualPolicy::zeros();
        let obs = [0.37f32; OBS_DIM];
        assert_eq!(p.act(&obs), [0.0f32; RESIDUAL_DIM]);
    }

    #[test]
    fn json_roundtrip_is_byte_stable() {
        let mut p = ResidualPolicy::zeros();
        for (i, w) in p.w1.iter_mut().enumerate() {
            *w = ((i as f32) * 0.013).sin() * 0.5;
        }
        for (i, b) in p.b1.iter_mut().enumerate() {
            *b = (i as f32) * 0.01;
        }
        let j1 = p.to_json();
        let back = ResidualPolicy::from_json(&j1).expect("能读回");
        assert_eq!(back.to_json(), j1, "导出→读入→再导出必须逐字节一致");
        let obs = [0.1f32; OBS_DIM];
        assert_eq!(back.act(&obs), p.act(&obs));
    }
}
