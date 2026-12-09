#!/usr/bin/env python3
"""Compare matching draw-count windows in WLARP logs; not a controlled route by itself."""
import argparse
import json
import re
import statistics
from pathlib import Path

METER = re.compile(
    r"(?P<fps>[\d.]+) fps, (?P<frame_ms>[\d.]+) ms/frame "
    r"\((?P<cpu_ms>[\d.]+) ms preparing:.*?; "
    r"(?P<gpu_ms>[\d.]+) ms on the GPU;.*?\), "
    r"(?P<draws>\d+) draws/frame; dropped per frame: "
    r"(?P<missing>\d+) without a host pipeline \((?P<building>\d+) being made\)"
)
HOTSPOT = re.compile(r"GPU pipeline hotspot \(timestamp interval, includes intervening work\)")

def summarize(lines, low, high):
    rows = []
    hotspot_rows = 0
    for line in lines:
        if HOTSPOT.search(line):
            hotspot_rows += 1
        m = METER.search(line)
        if m is None:
            continue
        r = {k: float(v) for k, v in m.groupdict().items()}
        if low <= r["draws"] <= high and r["building"] == r["missing"] == 0:
            rows.append(r)
    if not rows:
        return {"windows": 0, "hotspot_rows": hotspot_rows}
    out = {"windows": len(rows), "hotspot_rows": hotspot_rows}
    for key in ("fps", "frame_ms", "cpu_ms", "gpu_ms", "draws"):
        values = [r[key] for r in rows]
        out[key] = {"median": statistics.median(values), "min": min(values), "max": max(values)}
    return out

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("baseline", type=Path)
    p.add_argument("candidate", type=Path)
    p.add_argument("--min-draws", type=int, default=4000)
    p.add_argument("--max-draws", type=int, default=5999)
    a = p.parse_args()
    if not 0 <= a.min_draws <= a.max_draws:
        p.error("invalid draw-count bounds")
    def read(path):
        with path.open(encoding="utf-8", errors="replace") as f:
            return summarize(f, a.min_draws, a.max_draws)
    old, new = read(a.baseline), read(a.candidate)
    changes = {}
    for key in ("fps", "frame_ms", "cpu_ms", "gpu_ms", "draws"):
        if key in old and key in new and old[key]["median"] != 0:
            changes[key] = 100 * (new[key]["median"] / old[key]["median"] - 1)
    print(json.dumps({
        "comparison": "observational draw-count matched windows; not per-frame percentiles or a controlled route",
        "draw_range": [a.min_draws, a.max_draws],
        "baseline": {"path": str(a.baseline), **old},
        "candidate": {"path": str(a.candidate), **new},
        "median_change_percent": changes,
    }, indent=2))
    return 0 if old["windows"] and new["windows"] else 2

if __name__ == "__main__":
    raise SystemExit(main())
