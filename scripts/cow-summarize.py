"""Summarize COW_SAMPLE records; single samples have no distribution claim."""

import json
import sys
from pathlib import Path

import polars as pl


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit("usage: cow-summarize.py RAW_LOG")
    samples = [
        json.loads(line.removeprefix("COW_SAMPLE "))
        for line in Path(sys.argv[1]).read_text().splitlines()
        if line.startswith("COW_SAMPLE ")
    ]
    if not samples:
        raise SystemExit("no COW_SAMPLE records")
    frame = pl.DataFrame(samples).with_columns(
        (pl.col("elapsed_ns") / 1_000_000).alias("elapsed_ms")
    )
    rows = (
        frame.group_by("phase")
        .agg(
            pl.len().alias("count"),
            pl.col("elapsed_ms").min().alias("min_ms"),
            pl.col("elapsed_ms").median().alias("median_ms"),
            pl.col("elapsed_ms")
            .quantile(0.95, interpolation="nearest")
            .alias("p95_ms"),
            pl.col("elapsed_ms").max().alias("max_ms"),
        )
        .sort("phase")
        .to_dicts()
    )
    for row in rows:
        if row["count"] < 20:
            row["p95_ms"] = None
    print(json.dumps(rows, indent=2))


if __name__ == "__main__":
    main()
