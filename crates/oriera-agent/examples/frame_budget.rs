//! 帧预算探针：把「一帧到底花多少毫秒」测成可进 CI 的数字。
//!
//! 测的是**当前 CI 跑得动的 CPU 参考路径**——物理步进（L6）、俯视软光栅
//! 168×168（数据集相机）、RGB PNG 编码、以及一台 640×480 RGB+depth 的
//! 针孔相机（合成内参，非 spec 相机）。GPU（wgpu）渲染路径不在本探针内：
//! 它要真显卡，见 #152 / #91，别把这里的数字冒充 90fps 达标证明。
//!
//! 用法：
//! ```text
//! cargo run --release -p oriera-agent --example frame_budget \
//!   --features "rigid3d,cam,spec" -- --task pick_place --frames 200
//! ```
//! `--json` 出机器可读结果；`--enforce --budget-ms 11.11` 时，俯视路径的
//! 整帧 p95 超预算即非零退出（CI 回归闸）。
//!
//! 口径（写进 docs/PERF.md）：
//! - 每帧动作 = 全零（策略无关的固定负载）；
//! - `tick_total_top` = 物理步进 + 俯视光栅 + PNG 编码，即数据集写行的真实路径；
//! - `tick_total_pinhole` = 物理步进 + 场景装配 + 640×480 RGB+depth 渲染+编码
//!   （比数据集相机重得多，作为「软光栅还剩多少余量」的参考，不设闸）；
//! - p50/p95/max 用 nearest-rank，单位 ms，保留 4 位小数。

use oriera_agent::embodied_env::{EmbodiedEnv, TableTopEnv, TaskKind};
use oriera_agent::spec::SceneSpec;
use oriera_subsys::camera::{capture_pinhole_png, encode_png, CameraView, Distortion, PinholeCam};
use std::hint::black_box;
use std::time::Instant;

/// nearest-rank 分位（xs 会被排序）。
fn pct(xs: &mut [f64], p: f64) -> f64 {
    if xs.is_empty() {
        return f64::NAN;
    }
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let rank = ((p * xs.len() as f64).ceil() as usize).clamp(1, xs.len());
    xs[rank - 1]
}

struct Stage {
    name: &'static str,
    samples: Vec<f64>,
}

impl Stage {
    fn new(name: &'static str, cap: usize) -> Self {
        Self {
            name,
            samples: Vec::with_capacity(cap),
        }
    }
    fn push(&mut self, ms: f64) {
        self.samples.push(ms);
    }
    fn summary(&mut self) -> (f64, f64, f64) {
        let p50 = pct(&mut self.samples, 0.50);
        let p95 = pct(&mut self.samples, 0.95);
        let max = self.samples.last().copied().unwrap_or(f64::NAN);
        (p50, p95, max)
    }
}

fn ms_since(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1e3
}

fn main() {
    let mut task = TaskKind::PickPlace;
    let mut frames = 200usize;
    let mut warmup = 20usize;
    let mut budget_ms = 11.11f64; // 90 fps
    let mut json = false;
    let mut enforce = false;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--task" => {
                let v = it.next().expect("--task 需要一个值");
                task = TaskKind::parse(&v).unwrap_or_else(|| {
                    eprintln!("未知 task {v:?}（reach / pick_place / push / ...）");
                    std::process::exit(2)
                });
            }
            "--frames" => {
                frames = it
                    .next()
                    .expect("--frames 需要值")
                    .parse()
                    .expect("--frames 需要整数");
            }
            "--warmup" => {
                warmup = it
                    .next()
                    .expect("--warmup 需要值")
                    .parse()
                    .expect("--warmup 需要整数");
            }
            "--budget-ms" => {
                budget_ms = it
                    .next()
                    .expect("--budget-ms 需要值")
                    .parse()
                    .expect("--budget-ms 需要数");
            }
            "--json" => json = true,
            "--enforce" => enforce = true,
            "--help" | "-h" => {
                println!(
                    "frame_budget --task TASK [--frames N] [--warmup N] \
                     [--budget-ms MS] [--json] [--enforce]"
                );
                return;
            }
            other => {
                eprintln!("未知参数 {other:?}（--help 看用法）");
                std::process::exit(2);
            }
        }
    }
    if frames == 0 {
        eprintln!("--frames 至少 1");
        std::process::exit(2);
    }

    let spec = SceneSpec::preset(task);
    let spec_hash = spec.spec_hash_hex();
    let mut env: TableTopEnv = spec.to_env();
    let view = CameraView::default();
    env.set_camera(Some(view.clone()));
    let _ = env.reset(1000);
    let zeros = vec![0.0f32; env.action_layout().total];

    // 640×480 RGB+depth：fx=fy≈554 ≈ 60° 水平视场；零畸变。合成探针，
    // 不是任何 spec 相机——只为量软光栅在常见分辨率下的成本。
    let pin = PinholeCam::from_look(
        [0.32, 1.10, 0.0],
        [0.32, 0.50, 0.0],
        [0.0, 0.0, 1.0],
        640,
        480,
        554.0,
        554.0,
        320.0,
        240.0,
        Distortion {
            k1: 0.0,
            k2: 0.0,
            p1: 0.0,
            p2: 0.0,
        },
        true,
        true,
    )
    .expect("合成针孔相机参数应合法");

    let total = frames + warmup;
    let mut s_step = Stage::new("physics step (L6)", total);
    let mut s_top = Stage::new("top 168x168 raster", total);
    let mut s_png = Stage::new("top RGB PNG encode", total);
    let mut s_scene = Stage::new("scene_view assembly", total);
    let mut s_pin = Stage::new("pinhole 640x480 RGB+depth", total);
    let mut s_tick_top = Stage::new("tick_total_top", total);
    let mut s_tick_pin = Stage::new("tick_total_pinhole", total);

    for i in 0..total {
        let t = Instant::now();
        let out = env.step(&zeros);
        let d_step = ms_since(t);
        black_box(&out);

        let t = Instant::now();
        let rgb = env.render_top(&view);
        let d_top = ms_since(t);

        let t = Instant::now();
        let png = encode_png(&rgb, view.w, view.h).expect("PNG 编码不应失败");
        let d_png = ms_since(t);
        black_box(&png);

        let t = Instant::now();
        let scene = env.scene_view();
        let d_scene = ms_since(t);

        let t = Instant::now();
        let pair = capture_pinhole_png(&pin, &scene).expect("针孔捕获不应失败");
        let d_pin = ms_since(t);
        black_box(&pair);

        if i >= warmup {
            s_step.push(d_step);
            s_top.push(d_top);
            s_png.push(d_png);
            s_scene.push(d_scene);
            s_pin.push(d_pin);
            s_tick_top.push(d_step + d_top + d_png);
            s_tick_pin.push(d_step + d_scene + d_pin);
        }
    }

    let stages = [
        (&mut s_step, "physics step (L6, manifest 1.5ms p99)"),
        (&mut s_top, "top 168x168 raster"),
        (&mut s_png, "top RGB PNG encode"),
        (&mut s_scene, "scene_view assembly"),
        (&mut s_pin, "pinhole 640x480 RGB+depth"),
        (&mut s_tick_top, "tick_total_top"),
        (&mut s_tick_pin, "tick_total_pinhole"),
    ];
    let mut summaries: Vec<(&str, f64, f64, f64)> = Vec::with_capacity(stages.len());
    for (stage, label) in stages {
        let (p50, p95, max) = stage.summary();
        summaries.push((label, p50, p95, max));
        let _ = stage.name;
    }

    let tick_top_p95 = summaries
        .iter()
        .find(|(l, ..)| *l == "tick_total_top")
        .map(|(_, _, p95, _)| *p95)
        .unwrap_or(f64::NAN);
    let tick_pin_p95 = summaries
        .iter()
        .find(|(l, ..)| *l == "tick_total_pinhole")
        .map(|(_, _, p95, _)| *p95)
        .unwrap_or(f64::NAN);
    let under_budget = tick_top_p95 <= budget_ms;

    if json {
        let mut map = serde_json::Map::new();
        for (label, p50, p95, max) in &summaries {
            map.insert(
                (*label).to_string(),
                serde_json::json!({"p50_ms": p50, "p95_ms": p95, "max_ms": max}),
            );
        }
        let out = serde_json::json!({
            "schema": "oriera.frame-budget/1",
            "task": env.task_id(),
            "spec_hash": spec_hash,
            "frames": frames,
            "warmup": warmup,
            "budget_ms": budget_ms,
            "verdict": {
                "tick_total_top_p95_ms": tick_top_p95,
                "tick_total_pinhole_p95_ms": tick_pin_p95,
                "under_90fps_budget": under_budget,
            },
            "stages": map,
            "note": "CPU 参考路径；GPU(wgpu) 渲染不在本探针内",
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap());
    } else {
        println!(
            "frame_budget · {} · spec {} · {} 帧（warmup {}）· 单位 ms",
            env.task_id(),
            spec_hash,
            frames,
            warmup
        );
        println!();
        println!("{:<44} {:>9} {:>9} {:>9}", "stage", "p50", "p95", "max");
        for (label, p50, p95, max) in &summaries {
            println!("{label:<44} {p50:>9.4} {p95:>9.4} {max:>9.4}");
        }
        println!();
        println!(
            "预算：90fps = {budget_ms:.2} ms/帧 · 60fps = 16.67 ms/帧 · \
             L6 物理 manifest 1.5 ms p99"
        );
        println!(
            "俯视路径整帧 p95 = {tick_top_p95:.4} ms → {}",
            if under_budget {
                "在 90fps 预算内"
            } else {
                "超预算"
            }
        );
        println!("640×480 RGB+depth 整帧 p95 = {tick_pin_p95:.4} ms（软光栅参考，不设闸）");
        println!("注：GPU(wgpu) 渲染不在本探针内——这里的数字不能当 90fps 达标证明。");
    }

    if enforce && !under_budget {
        eprintln!("frame_budget：俯视路径整帧 p95 {tick_top_p95:.4} ms 超预算 {budget_ms:.2} ms");
        std::process::exit(1);
    }
}
