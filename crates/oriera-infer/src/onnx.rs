//! ONNX Runtime 真执行器（feature `onnx`，P2-⑨ 闭环回灌）。
//!
//! 在此之前 `oriera-infer` 只有模型边界（[`ModelProvider`](crate::ModelProvider)）
//! 与健康检查/熔断（[`ProviderHealth`](crate::ProviderHealth)），没有任何
//! "把一张张量喂进模型、拿回动作"的执行路径。这里补上真执行：
//!
//! - [`OnnxPolicy`] 加载一个**单输入 → 单输出**的 f32 ONNX 模型（导出契约：
//!   `obs [1, in_dim]` → `act [1, out_dim]`），`act(&obs)` 同步执行一步策略；
//! - 走 `ort` 的 `load-dynamic`：不链接 ONNX Runtime，运行时由
//!   `ORT_DYLIB_PATH` 指向已安装的 `libonnxruntime`（或系统库）；
//! - `intra/inter threads = 1`：CPU 单线程、确定性执行，同一输入逐位相等，
//!   与 `course@v1` 12 seed 的回归闸门口径对齐；
//! - feature 默认关闭：wasm 预算与默认构建零变化。
//!
//! 谁在用：`oriera-agent` 的 `embodied_sim_onnx_policy` 评测例（把训练脚本
//! 导出的 `bc.onnx` 接回固定 12 seed 协议），见 `docs/TRAINING-PLAN.md`。

use ort::environment::{init as init_env, Environment};
use ort::session::Session;
use ort::value::Tensor;
use std::path::Path;
use std::sync::OnceLock;

/// ORT（rc.15 起）要求进程内同一时刻只有一个 `Environment`；多个
/// [`OnnxPolicy`] 共享它（`Environment` 是 Arc 句柄，clone 很便宜）。
fn shared_env() -> Result<Environment, String> {
    static ENV: OnceLock<Environment> = OnceLock::new();
    if let Some(env) = ENV.get() {
        return Ok(env.clone());
    }
    let built = init_env()
        .with_name("oriera-infer")
        .with_telemetry(false)
        .build()
        .map_err(|e| format!("onnx: environment: {e}"))?;
    let _ = ENV.set(built);
    Ok(ENV.get().expect("ORT environment just set").clone())
}

/// 单输入单输出 ONNX 策略执行器（`[1, in_dim] -> [1, out_dim]`，f32）。
#[derive(Debug)]
pub struct OnnxPolicy {
    // Environment 持有 ORT 运行时句柄（Session 以弱引用挂到它上面），必须随策略存活。
    _env: Environment,
    session: Session,
    input_name: String,
    output_name: String,
    input_dim: usize,
    output_dim: usize,
    calls: u64,
}

impl OnnxPolicy {
    /// 从 `.onnx` 文件加载。首次调用会初始化 ONNX Runtime 环境；动态库
    /// 位置由 `ORT_DYLIB_PATH` 决定（`load-dynamic`）。
    ///
    /// `input_dim` / `output_dim` 是策略契约（pick_place BC 为 21 → 5），
    /// 加载时不猜形状，`act` 时按契约校验实际输出长度。
    pub fn from_file(
        path: impl AsRef<Path>,
        input_dim: usize,
        output_dim: usize,
    ) -> Result<Self, String> {
        let path = path.as_ref();
        // 进程级共享 Environment（存活于静态 OnceLock；策略再持一份 Arc）。
        let env = shared_env()?;
        let mut builder = Session::builder(&env)
            .map_err(|e| format!("onnx: session builder: {e}"))?
            .with_intra_threads(1)
            .map_err(|e| format!("onnx: intra threads: {e}"))?
            .with_inter_threads(1)
            .map_err(|e| format!("onnx: inter threads: {e}"))?;
        let session = builder
            .commit_from_file(path)
            .map_err(|e| format!("onnx: load {}: {e}", path.display()))?;
        let input_name = session
            .inputs()
            .first()
            .ok_or_else(|| "onnx: model has no inputs".to_string())?
            .name()
            .to_string();
        let output_name = session
            .outputs()
            .first()
            .ok_or_else(|| "onnx: model has no outputs".to_string())?
            .name()
            .to_string();
        if session.inputs().len() != 1 || session.outputs().len() != 1 {
            return Err(format!(
                "onnx: expected 1 input / 1 output, got {} / {}",
                session.inputs().len(),
                session.outputs().len()
            ));
        }
        Ok(Self {
            _env: env,
            session,
            input_name,
            output_name,
            input_dim,
            output_dim,
            calls: 0,
        })
    }

    /// 执行一步策略：`obs` 长度必须等于 `input_dim`，返回长度 `output_dim`。
    pub fn act(&mut self, obs: &[f32]) -> Result<Vec<f32>, String> {
        if obs.len() != self.input_dim {
            return Err(format!(
                "onnx: obs dim {} != expected {}",
                obs.len(),
                self.input_dim
            ));
        }
        let tensor =
            Tensor::from_array(([1usize, self.input_dim], obs.to_vec().into_boxed_slice()))
                .map_err(|e| format!("onnx: input tensor: {e}"))?;
        let outputs = self
            .session
            .run(ort::inputs![tensor])
            .map_err(|e| format!("onnx: run: {e}"))?;
        let value = outputs
            .get(self.output_name.as_str())
            .ok_or_else(|| format!("onnx: output `{}` missing", self.output_name))?;
        let (shape, data) = value
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("onnx: extract output: {e}"))?;
        if data.len() != self.output_dim {
            return Err(format!(
                "onnx: output dim {} != expected {} (shape {:?})",
                data.len(),
                self.output_dim,
                shape
            ));
        }
        self.calls += 1;
        Ok(data.to_vec())
    }

    pub fn input_dim(&self) -> usize {
        self.input_dim
    }
    pub fn output_dim(&self) -> usize {
        self.output_dim
    }
    pub fn input_name(&self) -> &str {
        &self.input_name
    }
    pub fn output_name(&self) -> &str {
        &self.output_name
    }
    /// 成功执行过的推理步数（健康/吞吐观测用）。
    pub fn calls(&self) -> u64 {
        self.calls
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tiny_linear_2_1.onnx")
    }

    #[test]
    fn runs_fixture_and_rejects_bad_dims() {
        // fixture：y = 2*x0 - 3*x1 + 1（PyTorch 导出，opset 17）
        let mut p = OnnxPolicy::from_file(fixture(), 2, 1).expect("load fixture onnx");
        assert_eq!(p.input_name(), "obs");
        assert_eq!(p.output_name(), "act");
        let y = p.act(&[1.0, 1.0]).expect("run");
        assert!((y[0] - 0.0).abs() < 1e-5, "y={}", y[0]);
        let y = p.act(&[0.0, 0.0]).expect("run");
        assert!((y[0] - 1.0).abs() < 1e-5, "y={}", y[0]);
        let y = p.act(&[2.0, -1.0]).expect("run");
        assert!((y[0] - 8.0).abs() < 1e-5, "y={}", y[0]);
        assert_eq!(p.calls(), 3);
        // 确定性：同一输入逐位相等
        let a = p.act(&[0.25, 0.75]).unwrap();
        let b = p.act(&[0.25, 0.75]).unwrap();
        assert_eq!(a, b);
        // 维度不符 → Err，不 panic
        assert!(p.act(&[0.0]).is_err());
        let mut bad = OnnxPolicy::from_file(fixture(), 2, 5).expect("load");
        assert!(
            bad.act(&[0.0, 0.0]).is_err(),
            "output dim mismatch must error"
        );
    }
}
