//! Golden 金标确定性采集器：`embodied_sim_collect` 的 det 变体。
//!
//! 与原采集器**同一份源码**（`include!`），协议/参数/产物完全一致；区别只有
//! 数值库：在本二进制内以同名 C 符号覆盖 glibc 的超越函数、转发到 libm 纯
//! Rust 实现（同 P2-⑭ `embodied_contact_collect_det` 的做法）。
//!
//! A2 决策（2026-12-29）：**不开** `rigid3d-det`（enhanced-determinism）。
//! 完整 det 路径 scalar-math 改求解器数值路径，成功率 10/12 被 course@v1
//! Hard90 闸拒绝出数据，绕法 `--gate report` 又改 protocol hash 与既有
//! 口径脱钩；libm 覆盖 alone 实测 11/12、protocol 不变。x86_64 generic
//! 目标 SIMD 宽度固定、Rust 无 fast-math 不做 FMA 收缩，跨主机变量只剩
//! glibc 数学分派，符号覆盖即可消除（最终以 CI dispatch 转绿为准）。
//!
//! 为什么需要：golden-nightly 的 `--strict` gate 是「金标锚 = 原生采集
//! 12/12 逐位相等」。原采集器 IK 热路径与 rapier 求解器内部走 glibc libm，
//! 按 CPU/glibc 版本分派实现，1 ulp 差异让逐位指纹跨主机全漂（2026-12-29
//! CI #658 实证：锚 11/12、CI 原生 12/12、金标=原生 0/12）。金标锚因此
//! 必须由本 det 变体采集，锚才不绑生成主机的浮点环境。
//!
//! 原 `embodied_sim_collect` 保持冻结：其他用途（pd-identify 证据、
//! LeRobot 导出、训练数据）行为语义不变。
//!
//! Run（金标采集，与 CI golden-nightly / scripts/reanchor_golden.py 一致）:
//!   cargo run -q --release -p oriera-agent --example embodied_sim_collect_det \
//!     --features rigid3d,cam,spec,urdf,golden-det -- \
//!     --task pick_place --episodes 12 --seed0 1000 \
//!     --fingerprints <FILE> --out <DIR>

include!("embodied_sim_collect.rs");

// rapier3d 关节求解器内部仍直接调用 f32::sin_cos/exp/pow 等（走 glibc libm，
// 按 CPU 分派产生 1 ulp 跨主机差；enhanced-determinism 未覆盖这些直接调用）。
// 在本可执行文件内定义同名 C 符号并转发到 libm，链接时优先绑定到本二进制，
// 使整条采集/物理求解路径的超越函数与主机 CPU 无关。只影响本 example 的二进制。
#[no_mangle]
pub extern "C" fn sinf(x: f32) -> f32 {
    libm::sinf(x)
}

#[no_mangle]
pub extern "C" fn cosf(x: f32) -> f32 {
    libm::cosf(x)
}

#[no_mangle]
pub unsafe extern "C" fn sincosf(x: f32, s: *mut f32, c: *mut f32) {
    let (sin, cos) = libm::sincosf(x);
    *s = sin;
    *c = cos;
}

#[no_mangle]
pub extern "C" fn acosf(x: f32) -> f32 {
    libm::acosf(x)
}

#[no_mangle]
pub extern "C" fn asinf(x: f32) -> f32 {
    libm::asinf(x)
}

#[no_mangle]
pub extern "C" fn atan2f(y: f32, x: f32) -> f32 {
    libm::atan2f(y, x)
}

#[no_mangle]
pub extern "C" fn powf(x: f32, y: f32) -> f32 {
    libm::powf(x, y)
}

#[no_mangle]
pub extern "C" fn expf(x: f32) -> f32 {
    libm::expf(x)
}

#[no_mangle]
pub extern "C" fn log2f(x: f32) -> f32 {
    libm::log2f(x)
}

// validity 路径的 f32::hypot 也走 glibc（objdump 实证 UND hypotf），一并固定。
#[no_mangle]
pub extern "C" fn hypotf(x: f32, y: f32) -> f32 {
    libm::hypotf(x, y)
}
