#!/usr/bin/env python3
"""Verify lossless coverage of the optional input-demand trace; not scanout."""
import gzip
import json
from pathlib import Path
import sys


def verify(path: Path):
    read = gzip.open if path.suffix == ".gz" else open
    with read(path, "rt", encoding="utf-8") as stream:
        trace = json.load(stream)
    meta = trace["metadata"]
    assert meta["overflow_spans"] == 0, "truncated trace cannot prove exact attribution"
    dispatch = {
        event["args"]["input_sequence"]: event
        for event in trace["traceEvents"]
        if event.get("name") == "SDL input dispatch"
    }
    assert dispatch, "no input spans"
    assert list(dispatch) == list(range(1, len(dispatch) + 1)), "non-monotonic/lost sequence"
    by_seq = {
        seq: event for seq, event in dispatch.items()
        if event["args"]["input_requested_frame"]
    }
    assert by_seq, "no events requested work"
    attributed = set()
    largest = 0
    admitted = 0
    for frame in trace["traceEvents"]:
        if frame.get("name") != "Desk frame callback":
            continue
        args = frame["args"]
        serial = args["serial"]
        if serial:
            admitted += 1
        if "demand_input_count" not in args:
            continue
        assert serial, "skipped callback must not claim input demand"
        first, last = args["demand_first_input"], args["demand_last_input"]
        seqs = {seq for seq in by_seq if first <= seq <= last}
        assert len(seqs) == args["demand_input_count"]
        assert min(seqs) == first and max(seqs) == last
        assert not (seqs & attributed), "an input was attached twice"
        assert args["demand_oldest_dequeue_us"] == by_seq[first]["ts"]
        assert all(by_seq[s]["ts"] <= frame["ts"] for s in seqs)
        attributed.update(seqs)
        largest = max(largest, len(seqs))
    pending = len(by_seq) - len(attributed)
    assert pending == meta["unadmitted_demand_inputs"], "unaccounted demand at shutdown"
    print(f"{path}: translated={len(dispatch)} demand={len(by_seq)} "
          f"no-demand={len(dispatch)-len(by_seq)} attributed={len(attributed)} "
          f"pending={pending} admitted-frames={admitted} max-batch={largest}")


if __name__ == "__main__":
    for name in sys.argv[1:]:
        verify(Path(name))
