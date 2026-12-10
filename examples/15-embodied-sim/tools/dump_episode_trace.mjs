// dump_episode_trace.mjs — 单集逐 step 轨迹（wasm 侧），与原生 `--trace` 同形。
//
// 为什么要有：集级指纹只能回答"这一集不一样"，回答不了"从第几步开始、差在
// 哪个分量"。seed 66546 的翻面（原生 342 步落地 / wasm 跑满 700 步）就是靠
// 逐步轨迹才判清是"reset 后就有 1 ulp"还是"某一步突变"——见 docs/DETERMINISM.md。
//
// 与 `crates/oriera-agent/examples/embodied_sim_collect.rs --trace` 的契约
// （两边字段名、语义、行序必须一致，compare_traces.py 直接吃两份）：
//   第 1 行      step = -1（reset 之后、任何动作之前），action = null
//   其后每行     step = k，表示「动作 k 执行之后」的 obs 状态
//   数值精度     f32 一律按 JS Number 的十进制展开写盘（f32→Number 精确），
//                Python 侧解析后 round 回 f32，逐位可比。
//
// 用法：
//   node examples/15-embodied-sim/tools/dump_episode_trace.mjs \
//     --glue <含 oriera_wasm.js 的目录> --seed 66546 --out /tmp/wasm.jsonl
//
// glue 目录的生成（docs/DETERMINISM.md §2 有完整命令）：
//   cargo build --release --target wasm32-unknown-unknown -p oriera-wasm
//   tools/wbg-driver/target/release/wbg-driver target/wasm32-unknown-unknown/release/oriera_wasm.wasm <dir> --out-name oriera_wasm
import { readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL, fileURLToPath } from "node:url";
import path from "node:path";

const TOOL_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(TOOL_DIR, "..", "..", "..");

function arg(name, dflt) {
  const i = process.argv.indexOf(`--${name}`);
  return i >= 0 ? process.argv[i + 1] : dflt;
}

const GLUE = path.resolve(arg("glue", ""));
const SEED = parseInt(arg("seed", "66546"), 10);
const OUT = path.resolve(arg("out", `/tmp/wasm-trace-${SEED}.jsonl`));
const SPEC = path.resolve(
  arg("spec", path.join(REPO_ROOT, "crates/oriera-embodied/specs/tabletop-4dof-pick.json")),
);

if (!GLUE || GLUE === path.resolve("")) {
  console.error("用法: node dump_episode_trace.mjs --glue <dir> --seed <n> --out <file>");
  process.exit(2);
}

const mod = await import(pathToFileURL(path.join(GLUE, "oriera_wasm.js")).href);
await mod.default({ module_or_path: readFileSync(path.join(GLUE, "oriera_wasm_bg.wasm")) });

const specText = readFileSync(SPEC, "utf8");
const probe = mod.OrieraSim.from_spec_json(specText);
const specHash = probe.spec_hash();
const obsNames = JSON.parse(probe.layout()).obs;
const maxSteps = probe.max_steps();
probe.free();

// 与 env 同一公式：三点平方和开方（f32 输入，f64 现算——纯报告用，
// 两侧都由各自的 raw f32 现算，比较的是同一口径）。
const dist = (a, b) => Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);

const sim = mod.OrieraSim.from_spec_json(specText);
const rows = [];
let obs = Array.from(sim.reset(SEED));
const snap = () => ({
  cube: Array.from(sim.cube_pos()),
  ee: Array.from(sim.ee_pos()),
  goal: Array.from(sim.goal()),
  holding: sim.holding(),
});
rows.push({ ep: 1, seed: SEED, step: -1, obs, action: null, reward: 0, terminated: false, ...snap() });

let step = 0;
let terminated = false;
let rewardSum = 0;
while (step < maxSteps && !terminated) {
  const action = Array.from(sim.baseline_action(step));
  const r = sim.step(action);
  const reward = r.reward;
  terminated = r.terminated;
  obs = Array.from(r.obs);
  r.free();
  rewardSum += reward;
  const s = snap();
  rows.push({
    ep: 1, seed: SEED, step, obs, action, reward, terminated,
    ...s,
    d_obj_goal: dist(s.cube, s.goal),
    d_ee_obj: dist(s.ee, s.cube),
  });
  step += 1;
}

// 原生侧 d_obj_goal / d_ee_obj 由 Rust f32 算；这里由 f64 现算，二者在
// 1e-9 量级上可能不同 —— 比较时以 cube/ee/goal 原始 f32 为准（见 compare_traces.py）。
writeFileSync(OUT, rows.map((r) => JSON.stringify(r)).join("\n") + "\n");

const fp = sim.fingerprint();
const fpV2 = sim.fingerprint_v2();
const receipt = sim.randomization();
sim.free();

console.error(
  `# seed=${SEED} spec_hash=${specHash} obs=${obsNames.length} steps=${step} success=${terminated} ` +
    `reward_sum=${rewardSum.toFixed(4)} fp=${fp} fp_v2=${fpV2} → ${OUT}`,
);
console.error(`# randomization: ${receipt}`);
