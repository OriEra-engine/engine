#!/usr/bin/env python3
"""独立校验一份具身 episode 数据集 bundle——无引擎、无 Rust、无第三方库。

用法：

    python scripts/verify_episode_bundle.py \
        --bundle pick_place-v1.tar.gz --manifest pick_place-v1.bundle.json

校验项（任一失败即非零退出）：

1. 归档 sha256 与 `bundle.json` 记录一致；
2. 归档内每个文件的 sha256 与 `bundle.json` 一致，且没有多出/缺失文件；
3. `dataset_digest` 由归档内容重算一致——这是「世界本身」的指纹；
4. 引擎自带的 `lerobot-v21/MANIFEST.jsonl` 逐条重算一致（splitmix64 字节折叠，
   与 crates/oriera-embodied/src/lerobot.rs::content_hash 同函数）；
5. `meta/info.json` 与实际行数对账：total_episodes / total_frames / 每集行数；
6. 数据行自身合法：`observation.state` / `action` 维度与 info.features 一致、
   数值有限、frame_index 连续、episode_index 与文件名一致；
7. 来源对账：`meta/oriera_receipt.json` 的 spec_hash / engine 与
   `run_manifest.json`、`eval_report.json` 一致。

`--require-success-rate` 可把成功率做成硬闸（客户验收用）；不加则只报告。

python3.8+，只用标准库。
"""

import argparse
import fnmatch
import hashlib
import json
import math
import os
import sys
import tarfile

DATASET_DIR = "lerobot-v21"

M64_1 = 0xFF51AFD7ED558CCD
M64_2 = 0xC4CEB9FE1A85EC53
M64_MASK = (1 << 64) - 1
CONTENT_HASH_SEED = 0x00006F7269657261  # "oriera" 的字节折叠起点


def _mix64(h, x):
    h = (h ^ x) & M64_MASK
    h = (h * M64_1) & M64_MASK
    h ^= h >> 29
    h = (h * M64_2) & M64_MASK
    h ^= h >> 32
    return h & M64_MASK


def content_hash(data):
    """与引擎 MANIFEST.jsonl 完全一致的 64 位折叠（非密码学，仅查损）。"""
    h = CONTENT_HASH_SEED
    for i in range(0, len(data), 8):
        chunk = data[i : i + 8]
        h = _mix64(h, int.from_bytes(chunk + b"\0" * (8 - len(chunk)), "little"))
    return _mix64(h, len(data))


def digest_entries(entries):
    h = hashlib.sha256()
    for e in entries:
        h.update(f"{e['path']}\0{e['bytes']}\0{e['sha256']}\n".encode("utf-8"))
    return "sha256:" + h.hexdigest()


class Report:
    def __init__(self):
        self.checks = []

    def check(self, name, ok, detail=""):
        self.checks.append({"check": name, "ok": bool(ok), "detail": detail})
        mark = "PASS" if ok else "FAIL"
        line = f"  [{mark}] {name}"
        if detail:
            line += f" — {detail}"
        print(line)
        return ok

    @property
    def failed(self):
        return [c for c in self.checks if not c["ok"]]


def read_members(tar_path, wanted=None):
    """把归档读进内存（数据集包百 MB 级，逐文件校验需要内容）。"""
    out = {}
    with tarfile.open(tar_path, "r:gz") as tar:
        for m in tar.getmembers():
            if not m.isfile():
                continue
            if wanted is not None and m.name not in wanted:
                continue
            f = tar.extractfile(m)
            out[m.name] = f.read() if f else b""
    return out


def check_finite(values, path):
    for v in values:
        if not isinstance(v, (int, float)) or not math.isfinite(float(v)):
            return False, f"{path} 含非有限数值"
    return True, ""


def main(argv=None):
    ap = argparse.ArgumentParser(description="独立校验 OriEra 具身 episode bundle")
    ap.add_argument("--bundle", required=True, help=".tar.gz 归档")
    ap.add_argument("--manifest", required=True, help=".bundle.json 侧写摘要")
    ap.add_argument("--json", action="store_true", help="机器可读输出")
    ap.add_argument("--require-success-rate", type=float, default=None,
                    help="成功率硬闸，例如 0.9")
    ap.add_argument("--expect-dataset-digest", default=None,
                    help="断言数据集摘要等于给定值（客户侧比对用）")
    args = ap.parse_args(argv)

    rep = Report()
    with open(args.manifest, "r", encoding="utf-8") as f:
        man = json.load(f)
    identity = man.get("identity", {})

    print(f"bundle  {os.path.basename(args.bundle)}")
    print(f"schema  {man.get('schema')}")
    print("")

    # 1. 归档自身
    h = hashlib.sha256()
    with open(args.bundle, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    archive_sha = "sha256:" + h.hexdigest()
    rep.check("归档 sha256", archive_sha == man["archive"]["sha256"],
              "" if archive_sha == man["archive"]["sha256"] else f"期望 {man['archive']['sha256']} 实得 {archive_sha}")
    size_ok = os.path.getsize(args.bundle) == man["archive"]["bytes"]
    rep.check("归档字节数", size_ok, f"{os.path.getsize(args.bundle)} B")

    # 2. 逐文件
    declared = {e["path"]: e for e in man["files"]}
    actual = read_members(args.bundle)
    missing = sorted(set(declared) - set(actual))
    extra = sorted(set(actual) - set(declared))
    rep.check("文件集合一致", not missing and not extra,
              f"缺 {len(missing)} 多 {len(extra)}" if (missing or extra) else f"{len(actual)} 个文件")

    bad = []
    for path, data in actual.items():
        e = declared.get(path)
        if e is None:
            continue
        if len(data) != e["bytes"] or hashlib.sha256(data).hexdigest() != e["sha256"]:
            bad.append(path)
    rep.check("逐文件 sha256", not bad, ", ".join(bad[:5]) if bad else f"{len(actual)} 个文件逐一比对")

    # 3. 数据集摘要
    data_entries = [
        {"path": p, "bytes": len(d), "sha256": hashlib.sha256(d).hexdigest()}
        for p, d in actual.items()
        if p.startswith(DATASET_DIR + "/")
    ]
    data_entries.sort(key=lambda e: e["path"])
    ds_digest = digest_entries(data_entries)
    rep.check("dataset_digest 重算", ds_digest == man["dataset"]["digest"], ds_digest)
    if args.expect_dataset_digest:
        rep.check("dataset_digest 与期望值一致",
                  args.expect_dataset_digest in (ds_digest, man["dataset"]["digest"]),
                  args.expect_dataset_digest)

    # 4. 引擎自带 MANIFEST.jsonl
    manifest_rel = f"{DATASET_DIR}/MANIFEST.jsonl"
    if manifest_rel in actual:
        engine_lines = [json.loads(l) for l in actual[manifest_rel].decode("utf-8").splitlines() if l.strip()]
        mism = []
        for row in engine_lines:
            rel = f"{DATASET_DIR}/{row['file']}"
            if rel not in actual:
                mism.append(f"{row['file']}(缺)")
                continue
            got = f"{content_hash(actual[rel]):016x}"
            if got != row["hash"]:
                mism.append(f"{row['file']}({row['hash']}!={got})")
        rep.check("引擎 MANIFEST.jsonl 复算", not mism,
                  f"{len(engine_lines)} 条" if not mism else "; ".join(mism[:3]))
    else:
        rep.check("引擎 MANIFEST.jsonl 存在", False, "归档里没有该提交点文件")

    # 5/6. meta 与数据行对账
    info_rel = f"{DATASET_DIR}/meta/info.json"
    info = json.loads(actual[info_rel]) if info_rel in actual else {}
    state_dim = info.get("features", {}).get("observation.state", {}).get("shape", [None])[0]
    action_dim = info.get("features", {}).get("action", {}).get("shape", [None])[0]

    rows_total = 0
    ep_files = sorted(p for p in actual if fnmatch.fnmatch(p, f"{DATASET_DIR}/data/chunk-*/episode_*.jsonl"))
    per_ep = {}
    structural = []
    for p in ep_files:
        ep_idx = int(os.path.basename(p).split("_")[-1].split(".")[0])
        lines = [l for l in actual[p].decode("utf-8").splitlines() if l.strip()]
        per_ep[ep_idx] = len(lines)
        rows_total += len(lines)
        for i, line in enumerate(lines):
            row = json.loads(line)
            if len(row.get("observation.state", [])) != state_dim:
                structural.append(f"{p}:{i} state 维度 {len(row.get('observation.state', []))}≠{state_dim}")
                break
            if len(row.get("action", [])) != action_dim:
                structural.append(f"{p}:{i} action 维度 {len(row.get('action', []))}≠{action_dim}")
                break
            if row.get("frame_index") != i:
                structural.append(f"{p}:{i} frame_index={row.get('frame_index')}")
                break
            if row.get("episode_index") != ep_idx:
                structural.append(f"{p}:{i} episode_index={row.get('episode_index')}≠{ep_idx}")
                break
            ok, why = check_finite(row["observation.state"] + row["action"], f"{p}:{i}")
            if not ok:
                structural.append(why)
                break

    rep.check("episode 文件数 = info.total_episodes",
              len(ep_files) == info.get("total_episodes"), f"{len(ep_files)} 个文件")
    rep.check("总行数 = info.total_frames", rows_total == info.get("total_frames"), f"{rows_total} 行")
    rep.check("数据行结构与维度", not structural,
              "全部合法" if not structural else "; ".join(structural[:3]))
    rep.check("每集非空且无零步集", all(n > 0 for n in per_ep.values()),
              f"最长 {max(per_ep.values()) if per_ep else 0} 步 / 最短 {min(per_ep.values()) if per_ep else 0} 步")

    # 7. 来源对账
    receipt_rel = f"{DATASET_DIR}/meta/oriera_receipt.json"
    receipt = json.loads(actual[receipt_rel]) if receipt_rel in actual else {}
    manifest_json = json.loads(actual["run_manifest.json"]) if "run_manifest.json" in actual else {}
    eval_report = json.loads(actual["eval_report.json"]) if "eval_report.json" in actual else {}

    spec_ok = (receipt.get("spec_hash") == identity.get("spec_hash")
               == manifest_json.get("spec_hash")
               == eval_report.get("spec_hash"))
    rep.check("spec_hash 三处一致", spec_ok, str(identity.get("spec_hash")))
    engine_ok = receipt.get("engine") == identity.get("engine")
    rep.check("engine 标识一致", engine_ok, str(identity.get("engine")))
    fps_ok = receipt.get("episode_fingerprints_v2") == identity.get("episode_fingerprints_v2")
    rep.check("逐集指纹与摘要一致", fps_ok,
              f"{len(identity.get('episode_fingerprints_v2') or [])} 集")
    prov_ok = bool(manifest_json.get("command_line")) and bool(
        manifest_json.get("engine", {}).get("git_sha")
    ) and bool(manifest_json.get("engine", {}).get("cargo_lock_hash"))
    rep.check("来源齐备（git sha / Cargo.lock / 命令行）", prov_ok,
              f"git {str(manifest_json.get('engine', {}).get('git_sha'))[:10]}"
              + ("+dirty" if manifest_json.get("engine", {}).get("git_dirty") else ""))

    # 质量报告（默认不拦，硬闸按需）
    rate = identity.get("success_rate")
    print("")
    print(f"  {identity.get('task_id')} · {identity.get('protocol')} · "
          f"{identity.get('episodes')} 集 / {identity.get('transitions')} transitions")
    print(f"  成功率 {rate}（Wilson95 {identity.get('wilson95')}）· "
          f"确定性复核 {identity.get('verify_determinism')} · "
          f"引擎 {identity.get('engine')}")
    print(f"  dataset_digest {man['dataset']['digest']}")
    if args.require_success_rate is not None:
        rep.check(f"成功率 ≥ {args.require_success_rate}", (rate or 0) >= args.require_success_rate, str(rate))

    failed = rep.failed
    if args.json:
        print(json.dumps({
            "ok": not failed,
            "bundle": os.path.basename(args.bundle),
            "dataset_digest": man["dataset"]["digest"],
            "identity": identity,
            "checks": rep.checks,
        }, ensure_ascii=False, indent=2))
    else:
        print("")
        print(f"结果：{len(rep.checks) - len(failed)}/{len(rep.checks)} 通过"
              + (" —— 校验通过" if not failed else " —— 校验失败"))
    return 0 if not failed else 1


if __name__ == "__main__":
    sys.exit(main())
