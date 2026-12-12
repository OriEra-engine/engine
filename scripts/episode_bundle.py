#!/usr/bin/env python3
"""打包一份具身 episode 数据集为可分发的 bundle（确定性、可复算）。

输入：`embodied_sim_collect` 的落盘目录（含 `lerobot-v21/`、`run_manifest.json`、
`eval_report.json`）。输出：

    <out>/<name>.tar.gz         逐位可复现的归档（排序路径、mtime=0、uid/gid=0）
    <out>/<name>.bundle.json    分发摘要：逐文件 sha256 + 数据集摘要 + 身份

为什么不用 zip：zip 的 DOS 时间戳与外部属性容易带上本机状态，tar+gzip
（gzip header mtime=0、无文件名）能把同一份数据压成同一串字节。

摘要分两层，别混：

* `dataset_digest` —— 只覆盖 `lerobot-v21/**`，即「世界本身」。两次采集
  （哪怕 `--out` 不同）只要数据一致，这个值必须相同；这是可复现性声明。
* `bundle_digest` —— 覆盖归档内全部文件，含 run_manifest（里面有命令行、
  绝对路径），因此跨机器不会相同，它只用来校验「你手上这包完整」。

零第三方依赖，python3.8+。
"""

import argparse
import gzip
import hashlib
import io
import json
import os
import platform
import sys
import tarfile
import time

SCHEMA = "oriera.dataset-bundle/1"
DATASET_DIR = "lerobot-v21"


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def walk_rel(root):
    """相对路径用 '/' 分隔并按字典序返回——排序是确定性的一部分。"""
    out = []
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames.sort()
        for name in sorted(filenames):
            full = os.path.join(dirpath, name)
            if os.path.islink(full):
                raise SystemExit(f"拒绝打包符号链接：{full}")
            rel = os.path.relpath(full, root).replace(os.sep, "/")
            out.append(rel)
    out.sort()
    return out


def digest_entries(entries):
    """对 (path, size, sha256) 三元组做规范串折叠，得到一层摘要。"""
    h = hashlib.sha256()
    for e in entries:
        h.update(f"{e['path']}\0{e['bytes']}\0{e['sha256']}\n".encode("utf-8"))
    return "sha256:" + h.hexdigest()


# 转换器会往提交点里写 `converted_at` 时间戳，同内容重转一次字节就变了。
# 这类「易变但无语义」的文件不进 core_digest——core 才是可跨次比对的指纹。
VOLATILE_PREFIXES = (f"{DATASET_DIR}/MANIFEST", f"{DATASET_DIR}/progress.json")


def is_volatile(rel):
    return any(rel.startswith(p) for p in VOLATILE_PREFIXES)


def dataset_layout(names):
    """raw = 引擎直出（data/*.jsonl 在位）；converted = 跑过 jsonl→parquet 转换。

    两种形态都是合法交付物，但**摘要不可跨形态比较**——转换会搬动文件、
    增删目录，同一份世界在两种形态下 digest 必然不同。摘要里记下 layout，
    比对前先看这个字段。
    """
    if f"{DATASET_DIR}/MANIFEST.converted.json" in names:
        return "converted"
    has_parquet = any(
        n.startswith(f"{DATASET_DIR}/data/") and n.endswith(".parquet") for n in names
    )
    has_jsonl = any(
        n.startswith(f"{DATASET_DIR}/data/") and n.endswith(".jsonl") for n in names
    )
    return "converted" if (has_parquet and not has_jsonl) else "raw"


def load_json(path):
    with open(path, "r", encoding="utf-8") as f:
        return json.load(f)


def build_identity(run_dir):
    """身份字段全部读自产物，不再计算——打包器不产生新事实。"""
    info = load_json(os.path.join(run_dir, DATASET_DIR, "meta", "info.json"))
    receipt = load_json(os.path.join(run_dir, DATASET_DIR, "meta", "oriera_receipt.json"))
    eval_report = load_json(os.path.join(run_dir, "eval_report.json"))
    manifest = load_json(os.path.join(run_dir, "run_manifest.json"))
    engine = manifest.get("engine", {})
    build = manifest.get("build", {})
    return {
        "task": eval_report.get("task"),
        "task_id": eval_report.get("task_id"),
        "protocol": eval_report.get("protocol", {}).get("id"),
        "protocol_parameter_hash": eval_report.get("protocol", {}).get("parameter_hash"),
        "spec_hash": eval_report.get("spec_hash") or manifest.get("spec_hash"),
        "engine": receipt.get("engine") or f"{engine.get('name')}/{engine.get('version')}",
        "backend": receipt.get("backend") or eval_report.get("backend"),
        "dt": receipt.get("dt"),
        "robot_type": info.get("robot_type"),
        "fps": info.get("fps"),
        "episodes": info.get("total_episodes"),
        "transitions": info.get("total_frames"),
        "successes": eval_report.get("successes"),
        "success_rate": eval_report.get("success_rate"),
        "wilson95": eval_report.get("wilson95"),
        "gate": eval_report.get("gate"),
        "verify_determinism": eval_report.get("verify_determinism"),
        "fingerprint_scheme": receipt.get("fingerprint_scheme"),
        "episode_fingerprints_v2": receipt.get("episode_fingerprints_v2"),
        "seeds": [r.get("seed") for r in eval_report.get("runs", [])],
        "steps_per_episode": [r.get("steps") for r in eval_report.get("runs", [])],
        "git_sha": engine.get("git_sha"),
        "git_dirty": engine.get("git_dirty"),
        "cargo_lock_hash": engine.get("cargo_lock_hash"),
        "rustc": build.get("rustc"),
        "features": build.get("features"),
        "profile": build.get("profile"),
        "os": build.get("os"),
        "arch": build.get("arch"),
        "command_line": manifest.get("command_line"),
    }


def render_verify_md(name):
    return (
            f"""# {name}

This archive is an OriEra embodied episode dataset bundle
(`{SCHEMA}`): a LeRobot v2.1 tree plus the run provenance that produced it.

## Verify it

You need Python 3.8+ and nothing else — no engine build, no Rust toolchain.

```
python scripts/verify_episode_bundle.py \\
    --bundle {name}.tar.gz --manifest {name}.bundle.json
```

Exit code 0 means: the archive's sha256 matches the sidecar, every file inside
matches its recorded sha256, the dataset digest recomputes, the engine's own
`MANIFEST.jsonl` recomputes under the engine's hash function, and
`meta/info.json` agrees with the actual rows on disk.

## Read it

`{DATASET_DIR}/data/chunk-*/episode_*.jsonl` — one row per control step
(`observation.state`, `action`, `timestamp`, `frame_index`, `episode_index`).
`{DATASET_DIR}/videos/chunk-*/observation.images.<cam>/episode_*/` — RGB frames.
`{DATASET_DIR}/meta/oriera_receipt.json` — spec hash + per-episode fingerprints
(the same world re-simulated on the same toolchain must reproduce them).
`run_manifest.json` — git sha, Cargo.lock hash, rustc, features, command line.

## Trust boundary

`dataset_digest` covers `{DATASET_DIR}/**` only. Two collections of the same
spec with the same seeds must produce the same `dataset_digest`; `bundle_digest`
additionally covers the provenance files and is machine-specific by design.
"""
    ).encode("utf-8")


def build_archive(entries, out_path):
    """确定性 tar.gz：排序、mtime=0、uid/gid=0、无 uname/gname、无 gzip 文件名。

    `entries` 是 [(rel, bytes)]——内容全在内存里，不再回读磁盘，
    避免「打包时源目录被改动」这类竞态。
    """
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        for rel, data in entries:
            info = tarfile.TarInfo(rel)
            info.size = len(data)
            info.mtime = 0
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            info.mode = 0o644
            tar.addfile(info, io.BytesIO(data))
    with open(out_path, "wb") as f:
        with gzip.GzipFile(filename="", mode="wb", fileobj=f, mtime=0, compresslevel=9) as gz:
            gz.write(raw.getvalue())


def main(argv=None):
    ap = argparse.ArgumentParser(description="打包具身 episode 数据集为可分发的 bundle")
    ap.add_argument("--run", required=True, help="采集落盘目录（含 lerobot-v21/）")
    ap.add_argument("--out", required=True, help="输出目录")
    ap.add_argument("--name", default=None, help="bundle 名（默认由任务/协议/哈希拼出）")
    ap.add_argument("--json", action="store_true", help="把摘要打到 stdout")
    args = ap.parse_args(argv)

    run_dir = os.path.abspath(args.run)
    if not os.path.isdir(os.path.join(run_dir, DATASET_DIR)):
        raise SystemExit(f"{run_dir} 里没有 {DATASET_DIR}/ —— 不是采集落盘目录")
    os.makedirs(args.out, exist_ok=True)

    identity = build_identity(run_dir)
    name = args.name or "-".join(
        str(x)
        for x in (
            (identity["task_id"] or "task").replace("@", "-").replace(".", ""),
            (identity["protocol"] or "proto").replace("@", "-"),
            identity["spec_hash"] or "nospec",
        )
    )

    files = walk_rel(run_dir)
    payload = [(rel, open(os.path.join(run_dir, rel), "rb").read()) for rel in files]
    payload.append(("VERIFY.md", render_verify_md(name)))
    payload.sort(key=lambda p: p[0])
    entries = [
        {"path": rel, "bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}
        for rel, data in payload
    ]

    data_entries = [e for e in entries if e["path"].startswith(DATASET_DIR + "/")]
    archive_path = os.path.join(args.out, name + ".tar.gz")
    build_archive(payload, archive_path)

    bundle = {
        "schema": SCHEMA,
        "name": name,
        "created_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "archive": {
            "path": os.path.basename(archive_path),
            "bytes": os.path.getsize(archive_path),
            "sha256": "sha256:" + sha256_file(archive_path),
        },
        "dataset": {
            "path": DATASET_DIR,
            "layout": dataset_layout([e["path"] for e in data_entries]),
            "files": len(data_entries),
            "bytes": sum(e["bytes"] for e in data_entries),
            "digest": digest_entries(data_entries),
            "core_digest": digest_entries([e for e in data_entries if not is_volatile(e["path"])]),
        },
        "bundle_digest": digest_entries(entries),
        "identity": identity,
        "files": entries,
        "packed_with": {
            "python": platform.python_version(),
            "platform": platform.platform(),
            "tar": "USTAR mtime=0 uid=gid=0",
        },
    }
    bundle_path = os.path.join(args.out, name + ".bundle.json")
    with open(bundle_path, "w", encoding="utf-8", newline="\n") as f:
        json.dump(bundle, f, ensure_ascii=False, indent=2)
        f.write("\n")

    if args.json:
        print(json.dumps({k: bundle[k] for k in ("name", "archive", "dataset", "bundle_digest")}, ensure_ascii=False, indent=2))
    else:
        print(f"bundle      {archive_path}")
        print(f"摘要        {bundle_path}")
        print(f"数据集      {bundle['dataset']['files']} 文件 / {bundle['dataset']['bytes']/1e6:.1f} MB")
        print(f"dataset     {bundle['dataset']['digest']}")
        print(f"core        {bundle['dataset']['core_digest']}  （排除 MANIFEST*，可跨次比对）")
        print(f"bundle      {bundle['bundle_digest']}")
        print(f"归档        {bundle['archive']['bytes']/1e6:.1f} MB  {bundle['archive']['sha256']}")
        print(f"identity    {identity['task_id']} · {identity['protocol']} · {identity['episodes']} 集 / "
              f"{identity['transitions']} transitions · 成功率 {identity['success_rate']}")
    return 0

if __name__ == "__main__":
    sys.exit(main())
