//! 溯元架构切片（P2-⑧）：因果账本 `oriera.causal-ledger/1` + WSG 快照 `oriera.wsg/1`
//! + PCC 三道 validity 门，先在场景 3（加氯间换瓶 `chlorine-room@1`）切一条纵线。
//!
//! 三条既有原语直接长出来，不新造大叙事：
//!
//! - **因果账本** ← `oriera.run-ledger/1` 的「执行输入流 + 逐帧状态哈希」：
//!   这里把逐帧哈希折成一条 frame chain，机制事件（漏、报警、联锁、滑丝、卸轭钳阀、
//!   大喷、撤离、上报、结局）再串成一条 append-only 的事件哈希链；每条事件带
//!   pre/post 状态哈希、do(a)、机制号、PCC 判决、seed、场景版本与所属帧链头。
//! - **PCC 三道 validity 门** ← `embodied_env::validity` 的物理有效性门同款思路：
//!   Gate-1 状态合法（域/折算/报警/观测规则）、Gate-2 转移合法（逐帧动力学残差、
//!   剂量/泄漏积分、执行器速率）、Gate-3 观测一致（row 观测层 ↔ 状态层）。
//!   PASS / REPAIR / REJECT 三态：默认全 PASS；静默改写任何一帧 hash 都会在
//!   `verify` 的逐字节重放比对里被拒收。
//! - **WSG 快照** ← 每帧从 `CrState` 抽出节点 + 激活的因果边（G/P/I/E 四层），
//!   其哈希进事件；`--query --frame N` 把「帧 → 状态 → 机制 → seed/版本」串起来查。
//!
//! 本模块只增不改：不动 `SceneEnv`、不动既有 wire 契约；对场景 3 的读取全部走
//! `ChlorineScene::state()` 只读快照。边界见 `docs/CAUSAL-LEDGER.md`。

use crate::chlorine_room::{
    mg_to_ppm, ChlorineScene, CrState, Preset3, ALARM1_PPM, ALARM2_PPM, DET_MAX_PPM, ROOM_V,
};
use crate::hazard::DT;
use crate::scene_env::SceneEnv;

/// 因果账本线格式版本。
pub const LEDGER_SCHEMA: &str = "oriera.causal-ledger/1";
/// WSG 快照 schema。
pub const WSG_SCHEMA: &str = "oriera.wsg/1";
/// 场景版本（与 `CHLORINE_SPEC.version` 对齐）。
pub const SCENE_VERSION: &str = "chlorine-room@1";

/// 判决三态（与溯元架构一致）。
pub const PASS: &str = "PASS";
pub const REPAIR: &str = "REPAIR";
pub const REJECT: &str = "REJECT";

/// 单帧 validity 门的容差（全精度 f64 快照，残差本应为 0；容差只兜浮点次序）。
const TOL_G1: f64 = 1e-9;
const TOL_G2: f64 = 1e-6;
/// 状态转移门里剂量积分的容差（ppm·s，量级可达 4e3）。
const TOL_DOSE: f64 = 1e-6;

// ---------------------------------------------------------------------------
// SHA-256（纯 std，无外部依赖）—— 账本哈希取前 8 字节（16 hex）做可读标签
// ---------------------------------------------------------------------------

const K256: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// 标准 SHA-256，返回 32 字节摘要。
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for ci in (0..msg.len()).step_by(64) {
        let chunk = &msg[ci..ci + 64];
        let mut w = [0u32; 64];
        for (i, word) in w.iter_mut().take(16).enumerate() {
            *word = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K256[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// 账本/帧哈希标签：SHA-256 前 8 字节 → 16 位小写 hex。
pub fn h16(data: &[u8]) -> String {
    let d = sha256(data);
    let mut s = String::with_capacity(16);
    for b in &d[..8] {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn h16_str(s: &str) -> String {
    h16(s.as_bytes())
}

// ---------------------------------------------------------------------------
// 冻结格式：状态哈希、WSG 快照与哈希
// ---------------------------------------------------------------------------

fn f17(v: f64) -> String {
    format!("{v:.17e}")
}

fn farr(a: &[f64; 3]) -> String {
    format!("[{},{},{}]", f17(a[0]), f17(a[1]), f17(a[2]))
}

fn opt_u64(o: Option<u64>) -> String {
    match o {
        Some(v) => v.to_string(),
        None => "null".to_string(),
    }
}

fn opt_str(o: Option<&str>) -> String {
    match o {
        Some(v) => format!("\"{v}\""),
        None => "null".to_string(),
    }
}

/// 状态层（G/P/I）规范串：全精度、字段顺序固定，喂给 `state_hash()`。
pub fn canonical_state(s: &CrState) -> String {
    format!(
        "tick={};t={};phase={};step={};arm=[{},{}];inside={};main_deg={};yoke_on={};\
         leak_kind={};q_mg_s={};blow_started={};gasket_bad={};leak_seen={};seized={};\
         reported={};abs_on={};abs_manual={};conc_mg={};peak_ppm={};alarm={};dose={};\
         out_ppm={};outcome={};done_tick={};failed_tick={};hold={};leak_total_kg={};\
         policy={};force={};cfg_q_gasket={};cfg_q_blow={};cfg_k_lm={};cfg_k_mh={};\
         cfg_abs_lambda={};cfg_lambda_vent={};cfg_layer_v={};cfg_room_v={};cfg_out_ratio={};\
         cfg_dose_limit={}",
        s.tick,
        f17(s.t),
        s.phase,
        s.step,
        f17(s.arm[0]),
        f17(s.arm[1]),
        s.inside,
        f17(s.main_deg),
        s.yoke_on,
        s.leak_kind,
        f17(s.q_mg_s),
        s.blow_started,
        s.gasket_bad,
        s.leak_seen,
        s.seized,
        s.reported,
        s.abs_on,
        s.abs_manual,
        farr(&s.conc_mg),
        farr(&s.peak_ppm),
        s.alarm,
        f17(s.dose),
        f17(s.out_ppm),
        s.outcome,
        opt_u64(s.done_tick),
        opt_u64(s.failed_tick),
        s.hold,
        f17(s.leak_total_kg),
        s.policy,
        opt_str(s.force),
        f17(s.cfg_q_gasket),
        f17(s.cfg_q_blow),
        f17(s.cfg_k_lm),
        f17(s.cfg_k_mh),
        f17(s.cfg_abs_lambda),
        f17(s.cfg_lambda_vent),
        farr(&s.cfg_layer_v),
        f17(s.cfg_room_v),
        f17(s.cfg_out_ratio),
        f17(s.cfg_dose_limit),
    )
}

/// 一帧状态哈希（16 hex）。
pub fn state_hash(s: &CrState) -> String {
    h16_str(&canonical_state(s))
}

/// WSG 快照（`oriera.wsg/1`）：节点 = G/P/I 四层实体，边 = 当帧激活的因果机制。
/// 返回可读 JSON 串；`wsg_hash()` 对它取哈希，保证 WSG 与事件同链。
pub fn wsg_json(s: &CrState, seed: u64) -> String {
    let ppm0 = mg_to_ppm(s.conc_mg[0]);
    let ppm1 = mg_to_ppm(s.conc_mg[1]);
    let ppm2 = mg_to_ppm(s.conc_mg[2]);
    let main_open = s.main_deg > 1.0;
    let mut edges: Vec<&'static str> = Vec::new();
    if main_open && s.gasket_bad && s.yoke_on {
        edges.push("[\"valve_main\",\"source\",\"M-CHLORINE-LEAK-GASKET\"]");
    }
    if main_open && s.gasket_bad && !s.yoke_on {
        edges.push("[\"valve_yoke\",\"source\",\"M-CHLORINE-BLOW-START\"]");
    }
    if s.alarm >= 2 {
        edges.push("[\"detector\",\"absorber\",\"M-CHLORINE-ABSORB-INTERLOCK\"]");
    }
    if s.abs_on {
        edges.push("[\"absorber\",\"room\",\"M-CHLORINE-ABSORB-SINK\"]");
    }
    if s.inside {
        edges.push("[\"operator\",\"dose\",\"M-CHLORINE-EXPOSURE\"]");
    } else {
        edges.push("[\"operator\",\"outside\",\"M-CHLORINE-RETREAT\"]");
    }
    if s.reported {
        edges.push("[\"operator\",\"report\",\"M-CHLORINE-REPORT\"]");
    }
    format!(
        "{{\"schema\":\"{WSG_SCHEMA}\",\"scene_version\":\"{SCENE_VERSION}\",\"tick\":{},\
         \"seed\":{},\"nodes\":{{\"arm\":{{\"x\":{:.3},\"z\":{:.3},\"inside\":{}}},\
         \"valve_main\":{{\"main_deg\":{:.2}}},\"valve_yoke\":{{\"yoke_on\":{}}},\
         \"source\":{{\"gasket_bad\":{},\"leak_kind\":\"{}\",\"q_mg_s\":{:.3},\"blow_started\":{}}},\
         \"room\":{{\"conc_mg\":[{:.4},{:.4},{:.4}],\"conc_ppm\":[{:.4},{:.4},{:.4}]}},\
         \"detector\":{{\"det_ppm\":{:.4},\"alarm\":{}}},\"absorber\":{{\"abs_on\":{},\"manual\":{}}},\
         \"operator\":{{\"dose\":{:.2},\"inside\":{},\"reported\":{}}},\"outlet\":{{\"out_ppm\":{:.4}}},\
         \"episode\":{{\"phase\":\"{}\",\"step\":{},\"outcome\":\"{}\",\"seized\":{}}}}},\
         \"edges\":[{}]}}",
        s.tick,
        seed,
        s.arm[0],
        s.arm[1],
        s.inside,
        s.main_deg,
        s.yoke_on,
        s.gasket_bad,
        s.leak_kind,
        s.q_mg_s,
        s.blow_started,
        s.conc_mg[0],
        s.conc_mg[1],
        s.conc_mg[2],
        ppm0,
        ppm1,
        ppm2,
        ppm0.min(DET_MAX_PPM),
        s.alarm,
        s.abs_on,
        s.abs_manual,
        s.dose,
        s.inside,
        s.reported,
        s.out_ppm,
        s.phase,
        s.step,
        s.outcome,
        s.seized,
        edges.join(","),
    )
}

/// WSG 快照哈希（16 hex），把 seed 一并绑进图里。
pub fn wsg_hash(s: &CrState, seed: u64) -> String {
    h16_str(&wsg_json(s, seed))
}

// ---------------------------------------------------------------------------
// PCC 三道 validity 门
// ---------------------------------------------------------------------------

fn fin(v: f64) -> bool {
    v.is_finite()
}

fn rel(a: f64, b: f64) -> f64 {
    let d = (a - b).abs();
    if d == 0.0 {
        return 0.0;
    }
    d / (1.0 + b.abs())
}

/// Gate-1 状态合法：只看当帧状态本身（域、单位折算、报警/观测派生规则、构型守恒）。
/// 返回最大归一化残差；`<= TOL_G1` 为合法。
pub fn gate1_residual(s: &CrState) -> f64 {
    let mut r = 0.0f64;
    let mut bump = |v: f64| {
        if !fin(v) {
            r = f64::INFINITY;
        } else if v > r {
            r = v;
        }
    };
    let vals = [
        s.t,
        s.arm[0],
        s.arm[1],
        s.main_deg,
        s.q_mg_s,
        s.conc_mg[0],
        s.conc_mg[1],
        s.conc_mg[2],
        s.peak_ppm[0],
        s.peak_ppm[1],
        s.peak_ppm[2],
        s.dose,
        s.out_ppm,
        s.leak_total_kg,
    ];
    if vals.iter().any(|v| !fin(*v)) {
        return f64::INFINITY;
    }
    // 域约束
    for c in s.conc_mg {
        if c < 0.0 {
            bump(1.0 + (-c));
        }
    }
    if s.dose < 0.0 || s.q_mg_s < 0.0 || s.leak_total_kg < 0.0 {
        bump(1.0);
    }
    if !(0.0..=90.0).contains(&s.main_deg) {
        bump(1.0 + (s.main_deg - 45.0).abs());
    }
    // 单位折算：ppm = mg/m³ × 24.45 / 70.9；库外 = 库内低区 × out_ratio
    let ppm = [
        mg_to_ppm(s.conc_mg[0]),
        mg_to_ppm(s.conc_mg[1]),
        mg_to_ppm(s.conc_mg[2]),
    ];
    bump(rel(s.out_ppm, ppm[0] * s.cfg_out_ratio));
    for i in 0..3 {
        if s.peak_ppm[i] + 1e-9 < ppm[i] {
            bump(ppm[i] - s.peak_ppm[i]);
        }
    }
    // 探测器/报警派生规则
    let alarm_rule = if ppm[0] >= ALARM2_PPM {
        2
    } else if ppm[0] >= ALARM1_PPM {
        1
    } else {
        0
    };
    if s.alarm != alarm_rule {
        bump(1.0);
    }
    // 位置与在场规则
    if s.inside != (s.arm[0] > 0.05) {
        bump(1.0);
    }
    // 构型守恒：三层体积和 = 房间体积
    let lv = s.cfg_layer_v;
    bump((lv[0] + lv[1] + lv[2] - ROOM_V).abs());
    bump((lv[0] + lv[1] + lv[2] - s.cfg_room_v).abs());
    // 泄漏相态与源强一致
    if s.q_mg_s <= 1e-9 {
        if s.leak_kind != "none" {
            bump(1.0);
        }
    } else {
        let expect_q = if s.leak_kind == "blow" {
            s.cfg_q_blow
        } else {
            s.cfg_q_gasket
        };
        if s.leak_kind == "blow" && !s.blow_started {
            bump(1.0);
        }
        if s.leak_kind == "gasket" && s.blow_started {
            bump(1.0);
        }
        bump(rel(s.q_mg_s, expect_q));
    }
    // 结局取值域
    if !matches!(
        s.outcome,
        "pending" | "sealed" | "correct_abort" | "failed_exposure" | "failed_timeout"
    ) {
        bump(1.0);
    }
    r
}

/// Gate-2 转移合法：cur 必须是 prev 经一帧场景内核（同构、同种子化配置）可达的状态。
/// 核的是**真实残差**（浓度推进方程、剂量/泄漏积分、峰值、执行器速率），不是自证。
pub fn gate2_residual(p: &CrState, c: &CrState) -> f64 {
    if c.tick != p.tick + 1 {
        return 1e9;
    }
    let mut r = 0.0f64;
    let mut bump = |v: f64| {
        if !fin(v) {
            r = f64::INFINITY;
        } else if v > r {
            r = v;
        }
    };
    bump((c.t - c.tick as f64 * DT).abs());
    // 浓度推进方程：与 chlorine_room::layer_step 逐项相同
    let v = c.cfg_layer_v;
    let qi = c.q_mg_s;
    let la = c.cfg_lambda_vent + if c.abs_on { c.cfg_abs_lambda } else { 0.0 };
    let pc = p.conc_mg;
    let f_lm = c.cfg_k_lm * v[0] * pc[0] - c.cfg_k_lm * v[1] * pc[1];
    let f_mh = c.cfg_k_mh * v[1] * pc[1] - c.cfg_k_mh * v[2] * pc[2];
    let d0 = qi / v[0] - la * pc[0] - f_lm / v[0];
    let d1 = f_lm / v[1] - c.cfg_lambda_vent * pc[1] - f_mh / v[1];
    let d2 = f_mh / v[2] - c.cfg_lambda_vent * pc[2];
    let expect = [
        (pc[0] + d0 * DT).max(0.0),
        (pc[1] + d1 * DT).max(0.0),
        (pc[2] + d2 * DT).max(0.0),
    ];
    for i in 0..3 {
        bump((c.conc_mg[i] - expect[i]).abs());
    }
    // 峰值更新
    let ppm_cur = [
        mg_to_ppm(c.conc_mg[0]),
        mg_to_ppm(c.conc_mg[1]),
        mg_to_ppm(c.conc_mg[2]),
    ];
    for i in 0..3 {
        let expect_peak = p.peak_ppm[i].max(ppm_cur[i]);
        bump((c.peak_ppm[i] - expect_peak).abs());
    }
    // 剂量积分：只算在库内、只算超过 1 ppm 的部分
    let expect_dose_inc = if c.inside {
        (ppm_cur[0] - ALARM1_PPM).max(0.0) * DT
    } else {
        0.0
    };
    let dose_err = ((c.dose - p.dose) - expect_dose_inc).abs();
    if dose_err > TOL_DOSE {
        bump(dose_err);
    }
    // 泄漏质量积分：q * DT / 1e6 (kg)
    let leak_err = ((c.leak_total_kg - p.leak_total_kg) - c.q_mg_s * DT / 1e6).abs();
    bump(leak_err * 1e6);
    // 执行器速率限制
    let main_step = (c.main_deg - p.main_deg).abs();
    if main_step > 3.0 * DT + 1e-9 {
        bump(main_step - 3.0 * DT);
    }
    let arm_step = ((c.arm[0] - p.arm[0]).powi(2) + (c.arm[1] - p.arm[1]).powi(2)).sqrt();
    if arm_step > 1.1 * DT + 1e-9 {
        bump(arm_step - 1.1 * DT);
    }
    // 单调性：只能关不能开的量
    if p.abs_on && !c.abs_on {
        bump(1.0);
    }
    if p.reported && !c.reported {
        bump(1.0);
    }
    if p.abs_manual && !c.abs_manual {
        bump(1.0);
    }
    if p.seized && !c.seized {
        bump(1.0);
    }
    if p.blow_started && !c.blow_started {
        bump(1.0);
    }
    if p.leak_seen && !c.leak_seen {
        bump(1.0);
    }
    if p.outcome != "pending" && c.outcome != p.outcome {
        bump(1.0);
    }
    // 回合收尾标记：只能 none→some，且结局与终局时刻一致
    if p.done_tick.is_some() && c.done_tick != p.done_tick {
        bump(1.0);
    }
    if p.failed_tick.is_some() && c.failed_tick != p.failed_tick {
        bump(1.0);
    }
    r
}

/// Gate-3 观测一致：row 观测层（页面/摘要读的那一行）必须与状态层一致。
/// 返回不一致计数（期望 0）。
pub fn gate3_mismatches(s: &CrState, row_json: &str) -> u64 {
    let mut bad = 0u64;
    let checks = [
        format!("\"tick\":{},", s.tick),
        format!("\"phase\":\"{}\"", s.phase),
        format!("\"step\":{},", s.step),
        format!("\"inside\":{},", s.inside),
        format!("\"alarm\":{},", s.alarm),
        format!("\"absorber\":{},", s.abs_on),
        format!("\"yoke_on\":{},", s.yoke_on),
        format!("\"outcome\":\"{}\"", s.outcome),
        format!(
            "\"done\":{},",
            s.done_tick == Some(s.tick) || s.failed_tick == Some(s.tick)
        ),
        format!("\"out_ppm\":{:.4}", s.out_ppm),
        format!("\"dose\":{:.2}", s.dose),
    ];
    for c in &checks {
        if !row_json.contains(c.as_str()) {
            bad += 1;
        }
    }
    bad
}

/// 一帧的三道门判决（PASS / REPAIR / REJECT）。
/// 本场景是确定性纯 f64 内核，合法运行三道门恒 PASS；出现残差超过容差即 REJECT，
/// 小于容差非零记 REPAIR（留给未来浮点平台差异的噪声带）。
#[derive(Debug, Clone, Copy)]
pub struct FramePcc {
    pub g1: f64,
    pub g2: f64,
    pub g3: u64,
}

impl FramePcc {
    pub fn verdicts(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        let v1 = if self.g1 <= TOL_G1 {
            PASS
        } else if self.g1 <= 1e-6 {
            REPAIR
        } else {
            REJECT
        };
        let v2 = if self.g2 <= TOL_G2 {
            PASS
        } else if self.g2 <= 1e-4 {
            REPAIR
        } else {
            REJECT
        };
        let v3 = if self.g3 == 0 { PASS } else { REJECT };
        let all = if v1 == PASS && v2 == PASS && v3 == PASS {
            PASS
        } else if v1 == REJECT || v2 == REJECT || v3 == REJECT {
            REJECT
        } else {
            REPAIR
        };
        (v1, v2, v3, all)
    }
}

pub fn frame_pcc(p: &CrState, c: &CrState, row_json: &str) -> FramePcc {
    FramePcc {
        g1: gate1_residual(c),
        g2: gate2_residual(p, c),
        g3: gate3_mismatches(c, row_json),
    }
}

// ---------------------------------------------------------------------------
// 因果账本：动作干预、机制事件、哈希链与渲染
// ---------------------------------------------------------------------------

/// 反事实干预 `do(a′)`：固定种子/场景，只改动作维。
/// 场景 3 的动作契约：`action[2] > 0.5` = 立即止损（撤离封控）；`action[3] < -0.5` = 继续拆轭钳阀。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intervention {
    /// 不干预：按档位脚本走（全 0 动作）。
    Script,
    /// `do(a_abort = +1)`。
    DoAbort,
    /// `do(a_proceed = -1)`。
    DoProceed,
}

impl Intervention {
    pub fn tag(self) -> &'static str {
        match self {
            Intervention::Script => "script",
            Intervention::DoAbort => "do(a_abort=+1)",
            Intervention::DoProceed => "do(a_proceed=-1)",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "script" => Some(Intervention::Script),
            "do(a_abort=+1)" => Some(Intervention::DoAbort),
            "do(a_proceed=-1)" => Some(Intervention::DoProceed),
            _ => None,
        }
    }
    pub fn action(self) -> [f32; 4] {
        match self {
            Intervention::Script => [0.0; 4],
            Intervention::DoAbort => [0.0, 0.0, 1.0, 0.0],
            Intervention::DoProceed => [0.0, 0.0, 0.0, -1.0],
        }
    }
}

/// 机制事件（溯元架构 Event 的切片版）：`oriera.causal-ledger.event/1` 的字段。
#[derive(Debug, Clone)]
pub struct LedgerEvent {
    pub seq: u64,
    pub tick: u64,
    pub t: f64,
    pub pre: String,
    pub post: String,
    pub wsg: String,
    pub do_tag: &'static str,
    pub mech: &'static str,
    pub g1: &'static str,
    pub g2: &'static str,
    pub g3: &'static str,
    pub verdict: &'static str,
    pub frame_chain: String,
    pub prev: String,
    pub hash: String,
}

impl LedgerEvent {
    fn payload(&self, seed: u64) -> String {
        format!(
            "{LEDGER_SCHEMA}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.seq,
            self.tick,
            f17(self.t),
            self.pre,
            self.post,
            self.wsg,
            self.do_tag,
            self.mech,
            self.g1,
            self.g2,
            self.g3,
            self.verdict,
            self.frame_chain,
            seed,
            SCENE_VERSION,
        )
    }
    /// 事件 hash = h16(prev_hash | payload)；genesis 的 prev 是固定常量。
    pub fn compute_hash(prev: &str, ev: &LedgerEvent, seed: u64) -> String {
        h16_str(&format!("{prev}|{}", ev.payload(seed)))
    }
}

/// 机制识别：相邻两帧状态对比，返回当帧触发的机制号（顺序固定）。
pub fn mechanisms(prev: &CrState, cur: &CrState) -> Vec<&'static str> {
    let mut m: Vec<&'static str> = Vec::new();
    if prev.force != cur.force {
        m.push("M-CHLORINE-DECISION");
    }
    if !prev.gasket_bad && cur.gasket_bad {
        m.push("M-CHLORINE-GASKET-BAD");
    }
    if prev.yoke_on && !cur.yoke_on {
        m.push("M-CHLORINE-YOKE-OFF");
    }
    if !prev.yoke_on && cur.yoke_on {
        m.push("M-CHLORINE-YOKE-ON");
    }
    if prev.leak_kind != cur.leak_kind {
        match cur.leak_kind {
            "gasket" => m.push("M-CHLORINE-LEAK-GASKET"),
            "blow" => m.push("M-CHLORINE-BLOW-START"),
            "none" => m.push("M-CHLORINE-LEAK-STOP"),
            _ => {}
        }
    }
    if !prev.leak_seen && cur.leak_seen {
        m.push("M-CHLORINE-LEAK-SEEN");
    }
    if cur.alarm > prev.alarm {
        if cur.alarm == 2 {
            m.push("M-CHLORINE-ALARM-2");
        } else if cur.alarm == 1 {
            m.push("M-CHLORINE-ALARM-1");
        }
    }
    if !prev.seized && cur.seized {
        m.push("M-CHLORINE-SEIZE");
    }
    if !prev.abs_on && cur.abs_on {
        m.push("M-CHLORINE-ABSORB-INTERLOCK");
    }
    if !prev.abs_manual && cur.abs_manual {
        m.push("M-CHLORINE-ABSORB-MANUAL");
    }
    if prev.inside && !cur.inside {
        m.push("M-CHLORINE-RETREAT");
    }
    if !prev.reported && cur.reported {
        m.push("M-CHLORINE-REPORT");
    }
    if prev.outcome == "pending" && cur.outcome != "pending" {
        m.push("M-CHLORINE-OUTCOME");
    }
    m
}

/// 一轮带因果账本的运行结果。
#[derive(Debug, Clone)]
pub struct CausalRun {
    pub preset: &'static str,
    pub seed: u64,
    pub intervention: Intervention,
    pub ticks: u64,
    pub outcome: String,
    pub summary_json: String,
    pub verdict_text: String,
    pub frame_chain_root: String,
    pub events: Vec<LedgerEvent>,
    pub event_chain_head: String,
    pub max_g1: f64,
    pub max_g2: f64,
    pub g3_mismatches: u64,
    pub pcc_verdict: &'static str,
}

fn chain_step(prev_chain: &str, tick: u64, state_h: &str) -> String {
    h16_str(&format!("{prev_chain}:{tick}:{state_h}"))
}

fn event_genesis() -> String {
    h16_str("oriera.causal-ledger/1|event-genesis")
}

fn frame_genesis(seed: u64, preset: &str, iv: Intervention) -> String {
    h16_str(&format!(
        "oriera.causal-ledger/1|frame-genesis|{SCENE_VERSION}|{preset}|{seed}|{}",
        iv.tag()
    ))
}

/// 跑一集并生成完整因果账本（确定性的：同 preset/seed/干预/ticks 逐字节可复现）。
pub fn run_causal(preset: Preset3, seed: u64, iv: Intervention, max_ticks: u64) -> CausalRun {
    let mut scene = ChlorineScene::new(preset);
    scene.reset(seed);
    let mut prev = scene.state();
    let mut chain = frame_genesis(seed, preset.name(), iv);
    chain = chain_step(&chain, prev.tick, &state_hash(&prev));

    // 初始帧也过一遍 Gate-1/Gate-3
    let mut max_g1 = gate1_residual(&prev);
    let mut max_g2 = 0.0f64;
    let mut g3_bad = gate3_mismatches(&prev, &scene.row_json());

    let mut events: Vec<LedgerEvent> = Vec::new();
    let mut prev_event_hash = event_genesis();
    let mut final_tick = 0u64;
    let mut final_state = prev.clone();

    let action = iv.action();
    let mut ticks = 0u64;
    while ticks < max_ticks {
        let out = scene.step(&action);
        ticks += 1;
        let cur = scene.state();
        let row = scene.row_json();
        let pcc = frame_pcc(&prev, &cur, &row);
        if pcc.g1 > max_g1 {
            max_g1 = pcc.g1;
        }
        if pcc.g2 > max_g2 {
            max_g2 = pcc.g2;
        }
        g3_bad += pcc.g3;

        let post_h = state_hash(&cur);
        chain = chain_step(&chain, cur.tick, &post_h);

        let (v1, v2, v3, vall) = pcc.verdicts();
        let mechs = mechanisms(&prev, &cur);
        for mech in mechs {
            let mut ev = LedgerEvent {
                seq: events.len() as u64,
                tick: cur.tick,
                t: cur.t,
                pre: state_hash(&prev),
                post: post_h.clone(),
                wsg: wsg_hash(&cur, seed),
                do_tag: do_tag_of(&cur),
                mech,
                g1: v1,
                g2: v2,
                g3: v3,
                verdict: vall,
                frame_chain: chain.clone(),
                prev: prev_event_hash.clone(),
                hash: String::new(),
            };
            let h = LedgerEvent::compute_hash(&prev_event_hash, &ev, seed);
            ev.hash = h.clone();
            prev_event_hash = h;
            events.push(ev);
        }
        prev = cur;
        final_tick = prev.tick;
        final_state = prev.clone();
        if out.done {
            break;
        }
    }

    // 收尾事件：终止帧不论是否触发机制都要在事件链里锚一次（防止"停在半空"无链头）。
    if events.last().map(|e| e.tick) != Some(final_tick)
        || events
            .last()
            .map(|e| e.mech != "M-CHLORINE-END")
            .unwrap_or(true)
    {
        let mut ev = LedgerEvent {
            seq: events.len() as u64,
            tick: final_tick,
            t: final_state.t,
            pre: state_hash(&final_state),
            post: state_hash(&final_state),
            wsg: wsg_hash(&final_state, seed),
            do_tag: do_tag_of(&final_state),
            mech: "M-CHLORINE-END",
            g1: PASS,
            g2: PASS,
            g3: PASS,
            verdict: PASS,
            frame_chain: chain.clone(),
            prev: prev_event_hash.clone(),
            hash: String::new(),
        };
        let h = LedgerEvent::compute_hash(&prev_event_hash, &ev, seed);
        ev.hash = h.clone();
        prev_event_hash = h;
        events.push(ev);
    }

    let pcc_verdict = if max_g1 <= TOL_G1 && max_g2 <= TOL_G2 && g3_bad == 0 {
        PASS
    } else if max_g1 <= 1e-6 && max_g2 <= 1e-4 && g3_bad == 0 {
        REPAIR
    } else {
        REJECT
    };

    CausalRun {
        preset: preset.name(),
        seed,
        intervention: iv,
        ticks,
        outcome: final_state.outcome.to_string(),
        summary_json: scene.summary_json(),
        verdict_text: scene.verdict(),
        frame_chain_root: chain,
        events,
        event_chain_head: prev_event_hash,
        max_g1,
        max_g2,
        g3_mismatches: g3_bad,
        pcc_verdict,
    }
}

fn do_tag_of(s: &CrState) -> &'static str {
    match s.force {
        Some("abort") => "do(a_abort=+1)",
        Some("proceed") => "do(a_proceed=-1)",
        _ => "script",
    }
}

fn event_json(e: &LedgerEvent, seed: u64) -> String {
    format!(
        "{{\"seq\":{},\"tick\":{},\"t\":{:.3},\"pre\":\"{}\",\"post\":\"{}\",\"wsg\":\"{}\",\
         \"do\":\"{}\",\"mech\":\"{}\",\"pcc\":{{\"g1\":\"{}\",\"g2\":\"{}\",\"g3\":\"{}\",\
         \"verdict\":\"{}\"}},\"frame_chain\":\"{}\",\"prev\":\"{}\",\"hash\":\"{}\",\
         \"seed\":{},\"scene_version\":\"{}\"}}",
        e.seq,
        e.tick,
        e.t,
        e.pre,
        e.post,
        e.wsg,
        e.do_tag,
        e.mech,
        e.g1,
        e.g2,
        e.g3,
        e.verdict,
        e.frame_chain,
        e.prev,
        e.hash,
        seed,
        SCENE_VERSION,
    )
}

/// 把一轮运行渲染成 `oriera.causal-ledger/1` JSON（单行，字段顺序固定）。
pub fn render_ledger_json(run: &CausalRun) -> String {
    let evs: Vec<String> = run.events.iter().map(|e| event_json(e, run.seed)).collect();
    format!(
        "{{\"schema\":\"{LEDGER_SCHEMA}\",\"scene\":\"chlorine-room\",\
         \"scene_version\":\"{SCENE_VERSION}\",\"engine_version\":\"{}\",\
         \"seed\":{},\"preset\":\"{}\",\"intervention\":\"{}\",\"actions\":\"{}\",\
         \"ticks\":{},\"outcome\":\"{}\",\"frame_chain_root\":\"{}\",\
         \"event_chain_head\":\"{}\",\"event_count\":{},\
         \"pcc\":{{\"g1\":\"{}\",\"g2\":\"{}\",\"g3\":\"{}\",\"verdict\":\"{}\",\
         \"max_g1_residual\":{},\"max_g2_residual\":{},\"g3_mismatches\":{},\
         \"ticks_checked\":{}}},\"events\":[{}],\"summary\":{}}}",
        env!("CARGO_PKG_VERSION"),
        run.seed,
        run.preset,
        run.intervention.tag(),
        run.intervention.tag(),
        run.ticks,
        run.outcome,
        run.frame_chain_root,
        run.event_chain_head,
        run.events.len(),
        if run.max_g1 <= TOL_G1 {
            PASS
        } else if run.max_g1 <= 1e-6 {
            REPAIR
        } else {
            REJECT
        },
        if run.max_g2 <= TOL_G2 {
            PASS
        } else if run.max_g2 <= 1e-4 {
            REPAIR
        } else {
            REJECT
        },
        if run.g3_mismatches == 0 { PASS } else { REJECT },
        run.pcc_verdict,
        fmt_res(run.max_g1),
        fmt_res(run.max_g2),
        run.g3_mismatches,
        run.ticks + 1,
        evs.join(","),
        run.summary_json,
    )
}

fn fmt_res(v: f64) -> String {
    if v == 0.0 {
        "0".to_string()
    } else {
        format!("{v:.3e}")
    }
}

/// 帧级回溯视图（`query --frame N` 的返回）。
#[derive(Debug, Clone)]
pub struct FrameView {
    pub tick: u64,
    pub state_hash: String,
    pub frame_chain: String,
    pub wsg_json: String,
    pub row_json: String,
    pub phase: &'static str,
    pub outcome: &'static str,
    pub first_event: Option<(u64, &'static str, u64)>, // (seq, mech, tick) 最近 ≤ frame 的事件
}

/// 从 seed/preset/干预重放到第 `frame` 帧，返回该帧的状态哈希、WSG、row 与归属事件。
/// 用于把「帧 → 状态 → 机制 → seed/版本」端到端查回来（不依赖账本文件本身，可独立复核）。
pub fn replay_frame(
    preset: Preset3,
    seed: u64,
    iv: Intervention,
    frame: u64,
) -> Result<FrameView, String> {
    let mut scene = ChlorineScene::new(preset);
    scene.reset(seed);
    let mut prev = scene.state();
    let mut chain = frame_genesis(seed, preset.name(), iv);
    chain = chain_step(&chain, prev.tick, &state_hash(&prev));
    let action = iv.action();
    let mut last_mech: Option<(u64, &'static str, u64)> = None;
    let mut check_seq = 0u64;
    if frame == 0 {
        let wsg = wsg_json(&prev, seed);
        return Ok(FrameView {
            tick: 0,
            state_hash: state_hash(&prev),
            frame_chain: chain,
            wsg_json: wsg,
            row_json: scene.row_json(),
            phase: prev.phase,
            outcome: prev.outcome,
            first_event: None,
        });
    }
    for _ in 0..frame {
        let out = scene.step(&action);
        let cur = scene.state();
        let post_h = state_hash(&cur);
        chain = chain_step(&chain, cur.tick, &post_h);
        for mech in mechanisms(&prev, &cur) {
            last_mech = Some((check_seq, mech, cur.tick));
            check_seq += 1;
        }
        prev = cur;
        if out.done {
            break;
        }
    }
    let wsg = wsg_json(&prev, seed);
    Ok(FrameView {
        tick: prev.tick,
        state_hash: state_hash(&prev),
        frame_chain: chain,
        wsg_json: wsg,
        row_json: scene.row_json(),
        phase: prev.phase,
        outcome: prev.outcome,
        first_event: last_mech,
    })
}

/// 从账本 JSON 简单抽取头部字段（账本是自己渲染的单行固定顺序 JSON，不引 serde_json）。
pub fn ledger_header(text: &str) -> Result<(u64, Preset3, Intervention, u64), String> {
    let get_u64 = |key: &str| -> Result<u64, String> {
        let pat = format!("\"{key}\":");
        let i = text.find(&pat).ok_or_else(|| format!("缺字段 {key}"))? + pat.len();
        let rest = &text[i..];
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        rest[..end]
            .parse::<u64>()
            .map_err(|_| format!("字段 {key} 不是整数"))
    };
    let get_str = |key: &str| -> Result<String, String> {
        let pat = format!("\"{key}\":\"");
        let i = text.find(&pat).ok_or_else(|| format!("缺字段 {key}"))? + pat.len();
        let rest = &text[i..];
        let end = rest.find('"').ok_or_else(|| format!("字段 {key} 未闭合"))?;
        Ok(rest[..end].to_string())
    };
    let seed = get_u64("seed")?;
    let preset_s = get_str("preset")?;
    let iv_s = get_str("intervention")?;
    let ticks = get_u64("ticks")?;
    let preset = Preset3::parse(&preset_s).ok_or_else(|| format!("未知档位 {preset_s}"))?;
    let iv = Intervention::parse(&iv_s).ok_or_else(|| format!("未知干预 {iv_s}"))?;
    Ok((seed, preset, iv, ticks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256(b"abc")
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256(b"")
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn short_run_has_valid_chain_and_pcc_pass() {
        let run = run_causal(Preset3::Sealed, 7, Intervention::Script, 900);
        assert!(!run.events.is_empty(), "至少应有收尾事件");
        assert_eq!(run.events.last().unwrap().mech, "M-CHLORINE-END");
        assert_eq!(run.pcc_verdict, PASS);
        assert_eq!(run.max_g1, 0.0);
        assert_eq!(run.max_g2, 0.0);
        assert_eq!(run.g3_mismatches, 0);
        // 事件哈希链：genesis → 逐条 prev 接续、hash 复算一致
        let mut prev = event_genesis();
        for e in &run.events {
            assert_eq!(e.prev, prev);
            let mut probe = e.clone();
            probe.hash = String::new();
            assert_eq!(LedgerEvent::compute_hash(&prev, &probe, run.seed), e.hash);
            prev = e.hash.clone();
        }
        assert_eq!(prev, run.event_chain_head);
        // 帧链根可独立重放复现
        let v = replay_frame(Preset3::Sealed, 7, Intervention::Script, run.ticks).unwrap();
        assert_eq!(v.frame_chain, run.frame_chain_root);
        assert_eq!(v.tick, run.ticks);
    }

    #[test]
    fn tampering_one_event_hash_breaks_chain() {
        let run = run_causal(Preset3::Sealed, 7, Intervention::Script, 300);
        let mut events = run.events.clone();
        events[0].hash = "0000000000000000".to_string();
        let prev = event_genesis();
        let mut probe = events[0].clone();
        probe.hash = String::new();
        assert_ne!(
            LedgerEvent::compute_hash(&prev, &probe, run.seed),
            events[0].hash
        );
    }

    #[test]
    fn do_abort_flips_proceed_outcome_on_same_seed() {
        // 固定 seed 7，只改一个动作维：proceed（failed_exposure）→ do(a_abort)（correct_abort）
        let base = run_causal(Preset3::Proceed, 7, Intervention::Script, 54_000);
        let twin = run_causal(Preset3::Proceed, 7, Intervention::DoAbort, 54_000);
        assert_eq!(base.outcome, "failed_exposure");
        assert_eq!(twin.outcome, "correct_abort");
        assert_eq!(base.seed, twin.seed);
        assert_eq!(base.pcc_verdict, PASS);
        assert_eq!(twin.pcc_verdict, PASS);
    }
}
