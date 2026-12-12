//! L2 种子化随机源（#84）：一帧一条有序随机流，同 seed 同序。
//!
//! 引擎里所有**语义相关**的随机都必须从这里取：`Scheduler::with_rng(seed)`
//! 在构造时钉住种子，每帧通过 [`FrameCtx::rng`](crate::FrameCtx) 把同一条
//! 流交给按注册顺序执行的系统。这样「同 seed + 同命令流 + 固定 dt」才真的
//! 意味着同一个世界；直调系统随机（`rand`/`thread_rng`/`Math.random`）会让
//! 回放对不上账，CI 里有静态检查兜底。
//!
//! 算法是 SplitMix64：一个 `u64` 状态，`next_u64` 一步，无分配、无平台
//! 依赖、wasm 可用。不是密码学 RNG，也不打算是——它只需要**可复现**。
//!
//! 边界：`from_entropy` 的默认种子只用来让未注入 seed 的应用每次启动不同，
//! 不承诺跨进程稳定；要复现就必须显式 `with_rng`。抽取顺序即系统注册顺序，
//! 中途增删系统会改变后续随机数——这跟固定 dt 下改系统顺序会改世界是同一
//! 条规则，文档里写清楚，不假装宽容。

use std::cell::Cell;
use std::fmt;

use oriera_common::Timestamp;

const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;

/// SplitMix64 的 one-shot 混合函数（也用于派生独立流）。
const fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

thread_local! {
    /// Distinguishes two `from_entropy` calls in the same process (same
    /// nanosecond, same stack address) without pulling in atomics — the
    /// core crate must stay usable on wasm32 without atomics.
    static ENTROPY_COUNTER: Cell<u64> = const { Cell::new(0) };
}

/// A seed-isolated random stream. Cheap to construct, single-threaded,
/// all draws go through `&self` so a frame can hand the same stream to
/// every system by shared reference.
pub struct SeedRng {
    state: Cell<u64>,
    seed: u64,
    draws: Cell<u64>,
}

impl SeedRng {
    /// Deterministic stream: same seed, same sequence, on every platform.
    pub const fn from_seed(seed: u64) -> Self {
        Self {
            state: Cell::new(seed),
            seed,
            draws: Cell::new(0),
        }
    }

    /// Non-deterministic default seed (time ⊕ address ⊕ per-process
    /// counter). Only for apps that never asked for replay; a run that
    /// must be reproducible has to call `with_rng`.
    pub fn from_entropy() -> Self {
        let local = 0u8;
        let addr = &local as *const u8 as u64;
        let counter = ENTROPY_COUNTER.with(|c| {
            let v = c.get().wrapping_add(1);
            c.set(v);
            v
        });
        Self::from_seed(Timestamp::now().0 ^ addr.rotate_left(17) ^ mix(counter))
    }

    /// The seed this stream was built from (echoed into ledgers).
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// How many values have been drawn. Replay comparisons should match.
    pub fn draws(&self) -> u64 {
        self.draws.get()
    }

    /// Next raw 64-bit value.
    pub fn next_u64(&self) -> u64 {
        let next = self.state.get().wrapping_add(GOLDEN);
        self.state.set(next);
        self.draws.set(self.draws.get() + 1);
        mix(next)
    }

    /// Uniform float in `[0, 1)` — top 24 bits, exactly representable in
    /// `f32` (no rounding into 1.0).
    pub fn next_f32(&self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u32 << 24) as f32
    }

    /// Uniform integer in `0..n` (Lemire multiply-high; `n == 0` → 0).
    /// A tiny bias remains for non-power-of-two `n`; it is deterministic
    /// and identical on every platform, which is what replay needs.
    pub fn below(&self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        ((self.next_u64() as u128 * n as u128) >> 64) as u32
    }

    /// Derive an independent stream (e.g. one per NPC) without advancing
    /// this one. Same parent seed + same `stream` → same child sequence.
    pub fn fork(&self, stream: u64) -> Self {
        Self::from_seed(mix(self.seed ^ stream.wrapping_mul(GOLDEN)))
    }
}

impl fmt::Debug for SeedRng {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SeedRng")
            .field("seed", &self.seed)
            .field("draws", &self.draws.get())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_sequence_and_draw_count() {
        let a = SeedRng::from_seed(0xCAFE);
        let b = SeedRng::from_seed(0xCAFE);
        for _ in 0..64 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        assert_eq!(a.draws(), 64);
        assert_eq!(b.draws(), 64);
        assert_eq!(a.seed(), 0xCAFE);
    }

    #[test]
    fn different_seeds_diverge_immediately() {
        let a = SeedRng::from_seed(1);
        let b = SeedRng::from_seed(2);
        assert_ne!(a.next_u64(), b.next_u64());
    }

    #[test]
    fn seed_zero_is_not_degenerate() {
        let r = SeedRng::from_seed(0);
        let xs: Vec<u64> = (0..8).map(|_| r.next_u64()).collect();
        assert!(xs.windows(2).all(|w| w[0] != w[1]));
        assert!(xs.iter().any(|&x| x != 0));
    }

    #[test]
    fn unit_floats_stay_in_range() {
        let r = SeedRng::from_seed(7);
        for _ in 0..10_000 {
            let x = r.next_f32();
            assert!((0.0..1.0).contains(&x), "{x}");
        }
    }

    #[test]
    fn below_covers_the_asked_range() {
        let r = SeedRng::from_seed(11);
        let mut seen = [false; 6];
        for _ in 0..600 {
            let v = r.below(6);
            assert!(v < 6);
            seen[v as usize] = true;
        }
        assert!(seen.iter().all(|&s| s), "all six buckets must appear");
        assert_eq!(r.below(0), 0);
    }

    #[test]
    fn fork_is_independent_and_does_not_advance_the_parent() {
        let parent = SeedRng::from_seed(42);
        let npc_a = parent.fork(1);
        let npc_a2 = parent.fork(1);
        let npc_b = parent.fork(2);
        assert_eq!(parent.draws(), 0, "fork must not consume the parent");
        for _ in 0..16 {
            assert_eq!(npc_a.next_u64(), npc_a2.next_u64());
        }
        assert_ne!(SeedRng::from_seed(42).fork(1).next_u64(), npc_b.next_u64());
    }

    #[test]
    fn entropy_seeds_do_not_collide_in_process() {
        let a = SeedRng::from_entropy();
        let b = SeedRng::from_entropy();
        assert_ne!(a.seed(), b.seed());
    }
}
