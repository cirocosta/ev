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
    inputs = [e for e in trace["traceEvents"] if e.get("name") == "SDL input dispatch"]
    dispatch = {event["args"]["input_sequence"]: event for event in inputs}
    assert len(inputs) == len(dispatch), "duplicate input sequence"
    assert dispatch, "no input spans"
    assert list(dispatch) == list(range(1, len(dispatch) + 1)), "non-monotonic/lost sequence"
    by_seq = {
        seq: event for seq, event in dispatch.items()
        if event["args"]["input_requested_frame"]
    }
    assert by_seq, "no events requested work"
    swap_name = "SDL swap API (not scanout)"
    swaps = {event["args"]["serial"]: event["ts"] + event["dur"] for event in trace["traceEvents"]
             if event.get("name") == swap_name}
    discarded = {event["args"]["serial"] for event in trace["traceEvents"]
                 if event.get("name") == "Discarded"}
    assert not discarded & swaps.keys(), "a serial is both discarded and swapped"
    attributed = set()
    dispatch_to_swap = []
    oldest_to_swap = []
    not_swapped = 0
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
        if serial in swaps:
            swap = swaps[serial]
            assert swap >= frame["ts"]
            dispatch_to_swap.extend(swap - by_seq[seq]["ts"] for seq in seqs)
            oldest_to_swap.append(swap - by_seq[first]["ts"])
        else:
            not_swapped += len(seqs)

    pending = len(by_seq) - len(attributed)
    assert pending == meta["unadmitted_demand_inputs"], "unaccounted demand at shutdown"
    print(f"{path}: translated={len(dispatch)} demand={len(by_seq)} "
          f"no-demand={len(dispatch)-len(by_seq)} attributed={len(attributed)} "
          f"pending={pending} admitted-frames={admitted} max-batch={largest}")
    print(f"  swap-return coverage: inputs={len(dispatch_to_swap)}/{len(attributed)} "
          f"input-bearing swapped frames={len(oldest_to_swap)} "
          f"attributed-but-no-swap={not_swapped} discarded-serials={len(discarded)}")
    for label, unsorted in [("per input", dispatch_to_swap), ("oldest per frame", oldest_to_swap)]:
        values = sorted(unsorted)
        if values:
            ms = [values[(len(values) * pc + 99) // 100 - 1] / 1000
                  for pc in (50, 95, 99, 100)]
            print(f"  dequeue-to-swap API return ms ({label}, n={len(values)}): "
                  f"p50={ms[0]:.3f} p95={ms[1]:.3f} p99={ms[2]:.3f} max={ms[3]:.3f}; "
                  "not displayed latency")



if __name__ == "__main__":
    for name in sys.argv[1:]:
        verify(Path(name))
