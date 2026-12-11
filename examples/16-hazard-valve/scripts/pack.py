#!/usr/bin/env python3
"""把一次采集（trace.jsonl + trace.meta.json + summary.json）打成页面吃的单文件。

页面只读这一份 `data/trace.json`：meta / summary / rows 三段。页面不算模型、
不算判据——它放的就是引擎写下的记录（这是「可追责」的地基：只有一份实现）。
"""
import json
import pathlib
import sys

src = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "out")
dst = pathlib.Path(sys.argv[2] if len(sys.argv) > 2 else "data/trace.json")

rows = [json.loads(line) for line in (src / "trace.jsonl").read_text().splitlines() if line]
meta = json.loads((src / "trace.meta.json").read_text())
summary = json.loads((src / "summary.json").read_text())

out = {
    "schema": meta["schema"],
    "meta": meta["spec"],
    "model_note": meta["model_note"],
    "judge": meta["judge"],
    "summary": summary,
    "rows": rows,
}
dst.parent.mkdir(parents=True, exist_ok=True)
dst.write_text(json.dumps(out, ensure_ascii=False, separators=(",", ":")) + "\n")
print(f"{dst}: {len(rows)} tick · {dst.stat().st_size / 1024:.0f} KB · {summary['verdict']}")
