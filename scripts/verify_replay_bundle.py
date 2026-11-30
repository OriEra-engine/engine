#!/usr/bin/env python3
"""独立验证 oriera.replay-bundle/1（#156）——零第三方依赖。

用法:
    python scripts/verify_replay_bundle.py --bundle out/replay.json
    python scripts/verify_replay_bundle.py --bundle out/replay.json \
        --require-calls 10 --require-strict --require-system director
    cargo run -q -p oriera-agent --example replay_bundle -- --json | \
        python scripts/verify_replay_bundle.py --bundle -

它做什么（离线，不需要引擎进程、不需要厂商 key）:
  1. 用包里的 messages/provider/seed 重算每条调用的 prompt 指纹；
  2. 用 reply 重算 response 指纹；
  3. 重算 trail 摘要（状态检查点 + 调用链）与整包摘要；
  4. 用每条 entry 的 chain 定位第一个断点（state[i] / call[i]）；
  5. 检查 seq 连续、state tick 递增、summary 与正文一致；
  6. `--expect-engine-version` 与包内版本不同时显式 WARN，不误判为失败。

它不做什么: 不重问模型。响应一致性是 provider 的属性
（DeterminismLevel），离线验证器只能证明「包内证据自洽、未被改动」，
不能证明「同一个 prompt 再问一次还会这么答」。这一条要写进审计
报告，别把 tamper-evidence 说成 reproducibility。

退出码: 0 = 全部通过；1 = 有任一失败；2 = 文件/参数错误。

线格式（与 crates/oriera-infer/src/replay.rs 逐字节一致；改两边一起改，
并升 format 号）:
  FNV_SEED = 0x00006f7269657261, FNV_PRIME = 0x100000001b3（64 位回绕）
  mix_u64(h,v)  = fnv1a(h, v.to_bytes(8,'little'))
  mix_str(h,s)  = mix_u64(h, len(utf8)) then fnv1a(h, utf8)
  mix_opt(h,s)  = mix_u64(h, 0/1) [then mix_str]
  trail 摘要    = fnv1a(FNV_SEED, b"oriera.replay-trail/1")
                  mix_u64(len(states)); 每项 mix_u64(tick), mix_u64(state)
                  mix_u64(len(calls));   每条按 fold_call 顺序折叠
  fold_call     = seq,tick,system,level,provider,seed,
                  len(messages), 每条(role_code,content,opt tool_call_id,
                  opt tool_calls), reply, prompt, response
  整包摘要      = fnv1a(FNV_SEED, b"oriera.replay-bundle/1")
                  version, task, run.provider, run.seed, trail_digest
  chain 字段    = 上述折叠在每条 state/call 之后的中间值（便于定位断点；
                  不进摘要，否则循环）
"""

import argparse
import json
import sys

FNV_SEED = 0x00006F7269657261
FNV_PRIME = 0x100000001B3
FNV_MASK = 0xFFFFFFFFFFFFFFFF
FORMAT = "oriera.replay-bundle/1"
ROLE_CODE = {"system": 0, "user": 1, "assistant": 2, "tool": 3}
LEVELS = {"strict", "pinned", "recorded"}


def fnv1a(h, data):
    for b in data:
        h ^= b
        h = (h * FNV_PRIME) & FNV_MASK
    return h


def mix_u64(h, v):
    return fnv1a(h, int(v).to_bytes(8, "little", signed=False))


def mix_str(h, s):
    data = s.encode("utf-8")
    return fnv1a(mix_u64(h, len(data)), data)


def mix_opt_str(h, s):
    if s is None:
        return mix_u64(h, 0)
    return mix_str(mix_u64(h, 1), s)


def mix_seed(h, seed):
    if seed is None:
        return mix_u64(h, 0)
    return mix_u64(mix_u64(h, 1), seed)


def role_code_of(name):
    if name not in ROLE_CODE:
        raise ValueError(f"unknown message role: {name!r}")
    return ROLE_CODE[name]


def prompt_fingerprint(provider, seed, messages):
    h = fnv1a(FNV_SEED, provider.encode("utf-8"))
    h = fnv1a(h, (seed if seed is not None else 0).to_bytes(8, "little"))
    for m in messages:
        h = fnv1a(h, bytes([role_code_of(m["role"])]))
        h = fnv1a(h, m["content"].encode("utf-8"))
    return h


def response_fingerprint(reply):
    return fnv1a(FNV_SEED ^ 0x8BACA9E9, reply.encode("utf-8"))


def fold_call(h, c):
    h = mix_u64(h, c["seq"])
    h = mix_u64(h, c["tick"])
    h = mix_str(h, c["system"])
    h = mix_str(h, c["level"])
    h = mix_str(h, c["provider"])
    h = mix_seed(h, c.get("seed"))
    h = mix_u64(h, len(c["messages"]))
    for m in c["messages"]:
        h = mix_u64(h, role_code_of(m["role"]))
        h = mix_str(h, m["content"])
        h = mix_opt_str(h, m.get("tool_call_id"))
        h = mix_opt_str(h, m.get("tool_calls"))
    h = mix_str(h, c["reply"])
    h = mix_u64(h, int(c["prompt"], 16))
    h = mix_u64(h, int(c["response"], 16))
    return h


def fold_trail(bundle):
    """Return (trail_digest, per-state chains, per-call chains).

    Chains are the running fold values; bundles carry them so a tampered
    checkpoint can be named (`state[i]`) instead of only "digest differs".
    """
    h = fnv1a(FNV_SEED, b"oriera.replay-trail/1")
    states = bundle["states"]
    state_chains = []
    h = mix_u64(h, len(states))
    for s in states:
        h = mix_u64(h, s["tick"])
        h = mix_u64(h, int(s["state"], 16))
        state_chains.append(h)
    calls = bundle["calls"]
    call_chains = []
    h = mix_u64(h, len(calls))
    for c in calls:
        h = fold_call(h, c)
        call_chains.append(h)
    return h, state_chains, call_chains


def bundle_digest(bundle, trail_d):
    h = fnv1a(FNV_SEED, FORMAT.encode("utf-8"))
    h = mix_str(h, bundle["engine"]["version"])
    h = mix_str(h, bundle["run"]["task"])
    h = mix_str(h, bundle["run"]["provider"])
    h = mix_seed(h, bundle["run"].get("seed"))
    return mix_u64(h, trail_d)


def verify(bundle, require_calls, require_strict):
    fails = []

    def check(ok, msg):
        if not ok:
            fails.append(msg)

    check(bundle.get("format") == FORMAT, f"format != {FORMAT}")
    calls = bundle.get("calls")
    states = bundle.get("states")
    summary = bundle.get("summary")
    if not isinstance(calls, list) or not isinstance(states, list) or not isinstance(summary, dict):
        fails.append("missing calls/states/summary")
        return fails

    check(summary.get("calls") == len(calls), "summary.calls != len(calls)")
    check(summary.get("states") == len(states), "summary.states != len(states)")

    seqs = [c.get("seq") for c in calls]
    if not all(isinstance(s, int) for s in seqs):
        fails.append("seq missing or not an integer")
    else:
        expected = list(range(seqs[0], seqs[0] + len(seqs))) if seqs else []
        check(seqs == expected, f"seq not contiguous from {seqs[0] if seqs else '-'}")

    ticks = [s.get("tick") for s in states]
    if not all(isinstance(t, int) for t in ticks):
        fails.append("state tick missing or not an integer")
    else:
        check(
            all(b > a for a, b in zip(ticks, ticks[1:])),
            "state ticks not strictly increasing",
        )

    for i, c in enumerate(calls):
        for key in ("system", "level", "provider", "reply", "messages", "prompt", "response"):
            if key not in c:
                fails.append(f"call[{i}]: missing {key}")
                break
        else:
            check(c["level"] in LEVELS, f"call[{i}]: bad level {c['level']!r}")
            want_p = prompt_fingerprint(c["provider"], c.get("seed"), c["messages"])
            want_r = response_fingerprint(c["reply"])
            check(int(c["prompt"], 16) == want_p, f"call[{i}]: prompt fingerprint mismatch")
            check(int(c["response"], 16) == want_r, f"call[{i}]: response fingerprint mismatch")
            if require_strict:
                check(c["level"] == "strict", f"call[{i}]: level {c['level']} != strict")

    td, state_chains, call_chains = fold_trail(bundle)
    state_broken = None
    for i, (s, ch) in enumerate(zip(states, state_chains)):
        if "chain" in s and int(s["chain"], 16) != ch:
            state_broken = i
            fails.append(f"state[{i}]: chain mismatch")
            break  # later states shift with this one — first break is the signal
    if state_broken is None:
        for i, (c, ch) in enumerate(zip(calls, call_chains)):
            if "chain" in c and int(c["chain"], 16) != ch:
                fails.append(f"call[{i}]: chain mismatch")
                break
    check(int(summary.get("trail_digest", "0"), 16) == td, "trail digest mismatch")
    bd = bundle_digest(bundle, td)
    check(int(summary.get("bundle_digest", "0"), 16) == bd, "bundle digest mismatch")
    check(len(calls) >= require_calls, f"only {len(calls)} calls (< {require_calls})")
    return fails


def main():
    ap = argparse.ArgumentParser(description="verify an oriera.replay-bundle/1 offline")
    ap.add_argument("--bundle", required=True)
    ap.add_argument("--require-calls", type=int, default=1)
    ap.add_argument("--require-strict", action="store_true")
    ap.add_argument(
        "--require-system",
        action="append",
        default=[],
        help="require at least one call from this L9 system (repeatable)",
    )
    ap.add_argument("--quiet", action="store_true")
    ap.add_argument(
        "--expect-engine-version",
        default=None,
        metavar="V",
        help="warn (not fail) when engine.version differs from V — cross-version "
        "bundles are still verifiable, they just came from another build",
    )
    args = ap.parse_args()

    try:
        if args.bundle == "-":
            bundle = json.load(sys.stdin)
        else:
            with open(args.bundle, "r", encoding="utf-8") as f:
                bundle = json.load(f)
    except (OSError, json.JSONDecodeError) as e:
        print(f"FAIL: cannot read {args.bundle}: {e}", file=sys.stderr)
        return 2

    fails = []
    if args.expect_engine_version:
        got = (bundle.get("engine") or {}).get("version")
        if got != args.expect_engine_version:
            print(
                f"WARN: bundle engine version {got!r} != expected "
                f"{args.expect_engine_version!r}; verifying anyway (cross-version "
                f"bundle, not a failure)",
                file=sys.stderr,
            )
    try:
        fails = verify(bundle, args.require_calls, args.require_strict)
    except (KeyError, TypeError, ValueError) as e:
        fails = [f"malformed bundle: {type(e).__name__}: {e}"]
    if args.require_system:
        systems = {c.get("system") for c in bundle.get("calls", [])}
        for s in args.require_system:
            if s not in systems:
                fails.append(f"no call from system {s!r} (have {sorted(x for x in systems if x)})")

    if fails:
        print(f"FAIL: {len(fails)} problem(s) in {args.bundle}")
        for f in fails[:20]:
            print(f"  - {f}")
        if len(fails) > 20:
            print(f"  ... and {len(fails) - 20} more")
        return 1

    if not args.quiet:
        print(
            f"PASS: {len(bundle['calls'])} calls, {len(bundle['states'])} state checkpoints, "
            f"trail={int(bundle['summary']['trail_digest'], 16):016x} "
            f"bundle={int(bundle['summary']['bundle_digest'], 16):016x}"
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
