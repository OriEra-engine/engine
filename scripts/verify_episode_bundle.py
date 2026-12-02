#!/usr/bin/env python3
"""独立校验一份具身 episode 数据集 bundle——无引擎、无 Rust、无第三方库。

用法：

    python scripts/verify_episode_bundle.py \
        --bundle pick_place-v1.tar.gz --manifest pick_place-v1.bundle.json

校验项（任一失败即非零退出；raw 15 项 / converted 17 项）：

1. 归档 sha256 与 `bundle.json` 记录一致；
2. 归档内每个文件的 sha256 与 `bundle.json` 一致，且没有多出/缺失文件；
3. `dataset_digest` 由归档内容重算一致——这是「世界本身」的指纹；
4. 引擎提交点复算：raw 用 `MANIFEST.jsonl`，converted 用 `MANIFEST.converted.json`
   （splitmix64 字节折叠，与 crates/oriera-embodied/src/lerobot.rs::content_hash 同函数）；
5. `meta/info.json` 与实际行数对账：total_episodes / total_frames / 每集行数；
6. 数据行自身合法：`observation.state` / `action` 维度与 info.features 一致、
   数值有限、frame_index 连续、episode_index 与文件名一致；
7. converted 另加两项：parquet 的 PAR1 封装完整 + 页脚 num_rows 与 raw_jsonl 行数逐集相等；
8. 来源对账：`meta/oriera_receipt.json` 的 spec_hash / engine 与
   `run_manifest.json`、`eval_report.json` 一致。

布局判定：`data/*.jsonl` 在位 = raw（引擎直出）；有 `MANIFEST.converted.json` 或
只有 parquet = converted（跑过 jsonl_to_lerobot_v21.py）。两种都合法，但摘要不可跨形态比较。

`--require-success-rate` 可把成功率做成硬闸（客户验收用）；不加则只报告。

python3.8+，只用标准库。
"""

import argparse
import fnmatch
import hashlib
import json
import math
import os
import re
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


def _varint(b, i):
    shift = 0
    val = 0
    while True:
        x = b[i]
        i += 1
        val |= (x & 0x7F) << shift
        if not x & 0x80:
            return i, val
        shift += 7


def _zigzag(v):
    return (v >> 1) ^ -(v & 1)


def _skip_value(b, i, t):
    """Thrift compact 协议跳过一个值——只为读到 FileMetaData.num_rows 服务。"""
    if t in (1, 2):  # bool 编码在类型里
        return i
    if t == 3:
        return i + 1
    if t in (4, 5, 6):
        return _varint(b, i)[0]
    if t == 7:
        return i + 8
    if t == 8:
        n, i = _varint(b, i)
        return i + n
    if t in (9, 10):
        hdr = b[i]
        i += 1
        size = hdr >> 4
        et = hdr & 0x0F
        if size == 15:
            size, i = _varint(b, i)
        for _ in range(size):
            i = _skip_value(b, i, et)
        return i
    if t == 11:
        size, i = _varint(b, i)
        if size == 0:
            return i
        kv = b[i]
        i += 1
        kt, vt = kv >> 4, kv & 0x0F
        for _ in range(size):
            i = _skip_value(b, i, kt)
            i = _skip_value(b, i, vt)
        return i
    if t == 12:
        return _skip_struct(b, i)
    raise ValueError(f"unknown thrift compact type {t}")


def _skip_struct(b, i):
    last = 0
    while True:
        if i >= len(b):
            return i
        hdr = b[i]
        i += 1
        if hdr == 0:
            return i
        t = hdr & 0x0F
        delta = hdr >> 4
        if delta == 0:
            i, v = _varint(b, i)
            fid = _zigzag(v)
        else:
            fid = last + delta
        last = fid
        if t in (1, 2):
            continue
        i = _skip_value(b, i, t)


def parquet_num_rows(data):
    """只解析 parquet 页脚 FileMetaData 的 num_rows（字段 3）——零依赖。

    解析不了就返回 None（调用方据此跳过，不假装验过）。
    """
    try:
        if len(data) < 12 or data[:4] != b"PAR1" or data[-4:] != b"PAR1":
            return None
        footer_len = int.from_bytes(data[-8:-4], "little")
        start = len(data) - 8 - footer_len
        if start < 4:
            return None
        b = data[start : len(data) - 8]
        i, last = 0, 0
        while i < len(b):
            hdr = b[i]
            i += 1
            if hdr == 0:
                return None
            t = hdr & 0x0F
            delta = hdr >> 4
            if delta == 0:
                i, v = _varint(b, i)
                fid = _zigzag(v)
            else:
                fid = last + delta
            last = fid
            if fid == 3 and t == 6:
                i, v = _varint(b, i)
                return _zigzag(v)
            if t in (1, 2):
                continue
            i = _skip_value(b, i, t)
        return None
    except Exception:
        return None


PNG_FRAME_RE = re.compile(
    r"^videos/(chunk-\d+)/([^/]+)/episode_(\d+)/frame_\d+\.png$"
)

# 转换器往提交点写 converted_at，同内容重转一次字节就变——这类文件不进 core_digest。
VOLATILE_PREFIXES = (f"{DATASET_DIR}/MANIFEST", f"{DATASET_DIR}/progress.json")


def is_volatile(rel):
    return any(rel.startswith(p) for p in VOLATILE_PREFIXES)


def png_folded_into_mp4(rel, members):
    """转换器把 `videos/<chunk>/<cam>/episode_N/frame_*.png` 合成
    `videos/<chunk>/<cam>/episode_N.mp4`——原 PNG 条目按此规则「已被取代」。
    仅当对应 mp4 确实在包里时才认，否则仍算缺失。"""
    m = PNG_FRAME_RE.match(rel)
    if not m:
        return False
    chunk, cam, ep = m.group(1), m.group(2), m.group(3)
    return f"{DATASET_DIR}/videos/{chunk}/{cam}/episode_{ep}.mp4" in members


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
    if "core_digest" in man["dataset"]:
        core = [e for e in data_entries if not is_volatile(e["path"])]
        core_digest = digest_entries(core)
        rep.check("core_digest 重算（排除易变提交点）",
                  core_digest == man["dataset"]["core_digest"], core_digest)
    if args.expect_dataset_digest:
        rep.check("dataset_digest 与期望值一致",
                  args.expect_dataset_digest in (ds_digest, man["dataset"]["digest"]),
                  args.expect_dataset_digest)

    # 4. 引擎提交点（raw → MANIFEST.jsonl；converted → MANIFEST.converted.json）
    #    见下方「布局判定」段——两种形态的提交点不同，不能只认一个文件名。

    # 4/5/6. 布局判定 + meta 与数据行对账
    #
    # 两种合法形态（docs/EPISODE-DELIVERY.md）：
    #   raw       —— 引擎直出：data/chunk-*/episode_*.jsonl 在位，MANIFEST.jsonl 是提交点
    #   converted —— 跑过 jsonl_to_lerobot_v21.py：parquet 在 data/，jsonl 归档进
    #                raw_jsonl/，MANIFEST.converted.json 才是提交点（DE-P1）
    # 交付的常态是 converted（lerobot-train 直读它），所以两种都必须能验。
    info_rel = f"{DATASET_DIR}/meta/info.json"
    info = json.loads(actual[info_rel]) if info_rel in actual else {}
    state_dim = info.get("features", {}).get("observation.state", {}).get("shape", [None])[0]
    action_dim = info.get("features", {}).get("action", {}).get("shape", [None])[0]

    conv_rel = f"{DATASET_DIR}/MANIFEST.converted.json"
    jsonl_live = sorted(p for p in actual if fnmatch.fnmatch(p, f"{DATASET_DIR}/data/chunk-*/episode_*.jsonl"))
    parquet_eps = sorted(p for p in actual if fnmatch.fnmatch(p, f"{DATASET_DIR}/data/chunk-*/episode_*.parquet"))
    jsonl_archived = sorted(
        p for p in actual if p.startswith(f"{DATASET_DIR}/raw_jsonl/") and p.endswith(".jsonl")
    )
    converted = conv_rel in actual or (bool(parquet_eps) and not jsonl_live)
    layout = "converted" if converted else "raw"
    rep.check("数据集布局可识别", bool(jsonl_live or jsonl_archived or parquet_eps), f"layout={layout}")

    # 4. 提交点复算
    if converted:
        commit_rel, rows_jsonl = conv_rel, jsonl_archived
    else:
        commit_rel, rows_jsonl = f"{DATASET_DIR}/MANIFEST.jsonl", jsonl_live
    if commit_rel in actual:
        raw = actual[commit_rel].decode("utf-8")
        try:  # converted：单份 JSON 文档；raw：JSONL 逐行
            doc = json.loads(raw)
            lines = doc["entries"] if isinstance(doc, dict) else doc
        except json.JSONDecodeError:
            lines = [json.loads(l) for l in raw.splitlines() if l.strip()]
        mism = []
        superseded = 0
        for row in lines:
            name = os.path.basename(row["file"])
            # converted：原清单指向 data/…，那个文件已归档进 raw_jsonl/<基名>
            for cand in (f"{DATASET_DIR}/{row['file']}", f"{DATASET_DIR}/raw_jsonl/{name}"):
                if cand in actual:
                    if f"{content_hash(actual[cand]):016x}" != row["hash"]:
                        mism.append(f"{name}({row['hash']}!={content_hash(actual[cand]):016x})")
                    break
            else:
                # 相机 PNG 序列在转换时被合成为 mp4（转换器的既定规则），
                # 逐帧 PNG 条目因此不再有对应文件——显式计数，不当成「已验」。
                if converted and png_folded_into_mp4(row["file"], actual):
                    superseded += 1
                else:
                    mism.append(f"{row['file']}(缺)")
        label = "MANIFEST.converted.json" if converted else "MANIFEST.jsonl"
        detail = f"{len(lines)} 条"
        if superseded:
            detail += f"（{superseded} 条相机 PNG 已并入 mp4，按转换规则跳过）"
        rep.check(f"引擎 {label} 复算", not mism,
                  detail if not mism else "; ".join(mism[:3]))
    else:
        rep.check("引擎提交点文件存在", False, f"归档里没有 {os.path.basename(commit_rel)}")

    rows_total = 0
    per_ep = {}
    structural = []
    for p in rows_jsonl:
        base = os.path.basename(p)
        ep_idx = int(base.split("_")[-1].split(".")[0])
        lines = [l for l in actual[p].decode("utf-8").splitlines() if l.strip()]
        per_ep[ep_idx] = len(lines)
        rows_total += len(lines)
        for i, line in enumerate(lines):
            row = json.loads(line)
            if len(row.get("observation.state", [])) != state_dim:
                structural.append(f"{base}:{i} state 维度 {len(row.get('observation.state', []))}≠{state_dim}")
                break
            if len(row.get("action", [])) != action_dim:
                structural.append(f"{base}:{i} action 维度 {len(row.get('action', []))}≠{action_dim}")
                break
            if row.get("frame_index") != i:
                structural.append(f"{base}:{i} frame_index={row.get('frame_index')}")
                break
            if row.get("episode_index") != ep_idx:
                structural.append(f"{base}:{i} episode_index={row.get('episode_index')}≠{ep_idx}")
                break
            ok, why = check_finite(row["observation.state"] + row["action"], f"{base}:{i}")
            if not ok:
                structural.append(why)
                break

    episodes_seen = len(parquet_eps) if converted else len(jsonl_live)
    rep.check("episode 数 = info.total_episodes",
              episodes_seen == info.get("total_episodes"),
              f"{episodes_seen} 集（{'parquet' if converted else 'jsonl'}）")
    rep.check("总行数 = info.total_frames",
              rows_total == info.get("total_frames"),
              f"{rows_total} 行（来源 {'raw_jsonl' if converted else 'data'}）")
    rep.check("数据行结构与维度", not structural,
              "全部合法" if not structural else "; ".join(structural[:3]))
    rep.check("每集非空且无零步集", bool(per_ep) and all(n > 0 for n in per_ep.values()),
              f"最长 {max(per_ep.values()) if per_ep else 0} 步 / 最短 {min(per_ep.values()) if per_ep else 0} 步")

    if converted:
        # parquet 是训练侧真正读的东西：至少确认封装完整（PAR1 头尾 + 非空）。
        bad_pq = [
            p for p in parquet_eps
            if not (actual[p][:4] == b"PAR1" and actual[p][-4:] == b"PAR1")
        ]
        rep.check("parquet 封装完整（PAR1 头尾）", not bad_pq,
                  f"{len(parquet_eps)} 个文件" if not bad_pq else ", ".join(bad_pq[:3]))
        # 行数交叉核对：parquet 页脚 num_rows 与 raw_jsonl 行数
        mism_rows = []
        parsed = 0
        for p in parquet_eps:
            ep_idx = int(os.path.basename(p).split("_")[-1].split(".")[0])
            n = parquet_num_rows(actual[p])
            if n is None:
                continue
            parsed += 1
            if n != per_ep.get(ep_idx):
                mism_rows.append(f"ep{ep_idx}({n}≠{per_ep.get(ep_idx)})")
        if mism_rows:
            rep.check("parquet num_rows = raw_jsonl 行数", False, "; ".join(mism_rows[:3]))
        elif parsed:
            rep.check("parquet num_rows = raw_jsonl 行数", True,
                      f"{parsed}/{len(parquet_eps)} 个页脚解析成功，逐集相等")
        else:
            print("  [note] parquet 页脚未解析——本项跳过，不当成已验（文档已写明该边界）")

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
