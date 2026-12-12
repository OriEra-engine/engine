#!/usr/bin/env python3
"""场景 3 的页面打包：与 pack.py 同一个信封，但按 stride 抽帧。

为什么单独一个：场景 3 的一集是 900 s（54000 tick），全量行 ~24 MB，浏览器读不动。
抽帧只影响**回放采样率**，不影响引擎记录——`out/trace.jsonl` 仍然是全量、逐 tick 的。
`row_stride` 写进产物，页面据此标注「回放采样 6 Hz」。
"""
import json
import pathlib
import sys

src = pathlib.Path(sys.argv[1])
dst = pathlib.Path(sys.argv[2])
stride = int(sys.argv[3]) if len(sys.argv) > 3 else 10

rows = [json.loads(line) for line in (src / "trace.jsonl").read_text().splitlines() if line]
meta = json.loads((src / "trace.meta.json").read_text())
summary = json.loads((src / "summary.json").read_text())

kept = rows[::stride]
if rows and kept[-1]["tick"] != rows[-1]["tick"]:
    kept.append(rows[-1])

out = {
    "schema": meta["schema"],
    "meta": meta["spec"],
    "model_note": meta["model_note"],
    "judge": meta["judge"],
    "summary": summary,
    "row_stride": stride,
    "rows": kept,
}
dst.parent.mkdir(parents=True, exist_ok=True)
dst.write_text(json.dumps(out, ensure_ascii=False, separators=(",", ":")) + "\n")
print(
    f"{dst}: {len(kept)}/{len(rows)} 行 · {dst.stat().st_size / 1024:.0f} KB · {summary['verdict']}"
)
