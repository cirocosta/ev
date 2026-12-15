#!/usr/bin/env python3
"""Measure spacing and alignment in the layout dumps of the ev-desk showcase.

Take the dumps with `EV_DESK_LAYOUT=<dir> ev-view showcase --auto` (one JSON
file per pose; the format is described in the toolkit's crates/ev-ui/src/dump.rs). Run this
script with `python3 -I scripts/desk-layout.py <command>`:

  gaps <dump>            every distinct padding, gap and sibling distance
  edges <dump>           distinct left and right edges, near-misses, baselines
  scale <dump> [--scale 2,4,...]
                         declared padding and gaps outside the spacing scale
  diff <a> <b>           nodes that moved or resized between two dumps
  all <dir> [--scale ...]  the audit: scale and edges over every dump
  rhythm <dump>          vertical distances between the blocks of virtual lists
  lefts <dump> [--origin X]  the distinct x where text or icons start
  gaps, edges, scale, rhythm, lefts and all take --within X,Y,W,H: only the nodes whose
                         center lies in that window rectangle (a screen's region)
  selftest               checks on the dumps in scripts/fixtures

Three kinds of spacing are measured: `padding` (each non-zero side of a
container), `gap` (a container's declared gap, when it has two or more
children) and `dist` (the space between consecutive children along their
parent's main axis as laid out: a gap, a spacer or the leftover of an
alignment). Only the first two are authored; a `dist` that is off the scale
can come from centering.
"""

import argparse
import json
import os
import sys
from collections import defaultdict

DEFAULT_SCALE = [0, 2, 4, 8, 12, 16, 24, 32, 48]
# edges and baselines this close to a more common one are near-misses
NEAR = 3.0
# the lowest differences that are not noise from rounding to device pixels
EPS = 0.01


def num(v):
    """A value rounded to 0.01, as an int when whole."""
    v = round(v + 0.0, 2)
    return int(v) if v == int(v) else v


class Dump:
    """A parsed dump with the names and subtrees the commands need."""

    def __init__(self, data, path=""):
        self.path = path
        self.window = data.get("window", [0, 0])
        self.nodes = data["nodes"]
        n = len(self.nodes)
        self.children = [[] for _ in range(n)]
        for node in self.nodes:
            if node["parent"] >= 0:
                self.children[node["parent"]].append(node["i"])
        # pre-order: a subtree is index..end
        self.end = list(range(1, n + 1))
        for i in range(n - 1, -1, -1):
            if self.children[i]:
                self.end[i] = self.end[self.children[i][-1]]
        self._names = {}
        self.within = None

    def keep(self, i):
        """Whether node `i` is in the region asked for with --within."""
        if self.within is None:
            return True
        x, y, w, h = self.within
        r = self.nodes[i]["rect"]
        cx, cy = r[0] + r[2] / 2, r[1] + r[3] / 2
        return x <= cx < x + w and y <= cy < y + h

    def is_text(self, i):
        return self.nodes[i]["kind"] == "text"

    def floating(self, i):
        return "float" in self.nodes[i]["flags"]

    def rect(self, i):
        return self.nodes[i]["rect"]

    def first_text(self, i):
        """The first text inside node `i`, found through the children: the
        rows of a virtual list are appended after the table's nodes, so a
        subtree is not always a range of indices."""
        stack = [i]
        while stack:
            j = stack.pop()
            if self.is_text(j) and self.nodes[j].get("text"):
                return self.nodes[j]["text"]
            stack.extend(reversed(self.children[j]))
        return ""

    def surface_of(self, i):
        """The index of the surface node a traced node belongs to, or -1."""
        return self.nodes[i].get("surface", -1)

    def name(self, i):
        """What to call a node: its text or name, else its kind, index and
        the first text inside it."""
        if i in self._names:
            return self._names[i]
        node = self.nodes[i]
        if self.is_text(i) and "surface" in node and not node.get("text"):
            row = self.nodes[node["parent"]]
            label = '%s @y%s' % (row.get("name", "row")[:28], num(node["rect"][1]))
        elif self.is_text(i):
            text = node.get("text", "")
            label = '"%s"' % (text if len(text) <= 24 else text[:23] + "…")
        else:
            label = "%s#%d" % (node["kind"], i)
            if node.get("name"):
                label += ' "%s"' % node["name"][:24]
            else:
                inner = self.first_text(i)
                if inner:
                    label += ' ~"%s"' % (inner if len(inner) <= 20 else inner[:19] + "…")
        self._names[i] = label
        return label

    def flow_children(self, i):
        return [c for c in self.children[i] if not self.floating(c)]


def load(path, within=None):
    with open(path, encoding="utf-8") as f:
        d = Dump(json.load(f), path)
    if within:
        d.within = [float(v) for v in within.split(",")]
        if len(d.within) != 4:
            raise SystemExit("--within takes X,Y,W,H")
    return d


def spacings(d):
    """Every spacing of the pose: (value, kind, node index, detail)."""
    out = []
    for node in d.nodes:
        i = node["i"]
        if d.is_text(i) or not d.keep(i):
            continue
        r = node["rect"]
        if r[2] <= 0 or r[3] <= 0:
            continue
        for side, v in zip(("left", "top", "right", "bottom"), node["padding"]):
            if v > EPS:
                out.append((num(v), "padding", i, side))
        kids = d.flow_children(i)
        if node["kind"] == "row":
            # a row's boxes are backgrounds under its other children
            kids = [c for c in kids if d.nodes[c]["kind"] != "box"]
        if node["gap"] > EPS and len(kids) >= 2:
            out.append((num(node["gap"]), "gap", i, node["dir"]))
        row = node["dir"] == "row"
        for a, b in zip(kids, kids[1:]):
            ra, rb = d.rect(a), d.rect(b)
            if row:
                dist = rb[0] - (ra[0] + ra[2])
            else:
                dist = rb[1] - (ra[1] + ra[3])
            if dist > EPS:
                out.append((num(dist), "dist", b, "after " + d.name(a)))
    return out


def cmd_gaps(d, args):
    table = defaultdict(lambda: {"padding": 0, "gap": 0, "dist": 0, "examples": []})
    for v, kind, i, detail in spacings(d):
        row = table[v]
        row[kind] += 1
        if len(row["examples"]) < 3 and d.name(i) not in row["examples"]:
            row["examples"].append(d.name(i))
    print("%8s %7s %5s %5s  %s" % ("value", "padding", "gap", "dist", "examples"))
    for v in sorted(table):
        row = table[v]
        print(
            "%8s %7d %5d %5d  %s"
            % (v, row["padding"], row["gap"], row["dist"], "; ".join(row["examples"]))
        )
    print("%d distinct values" % len(table))
    return 0


def edge_table(d):
    """Edges by axis and subject: {(axis, subject): {value: [node, ...]}}."""
    table = defaultdict(lambda: defaultdict(list))
    for node in d.nodes:
        i = node["i"]
        x, _, w, h = node["rect"]
        if w <= 0 or h <= 0 or not d.keep(i):
            continue
        subject = "text" if d.is_text(i) else "box"
        for side, v in (("left", x), ("right", x + w)):
            table[(side, subject)][num(v)].append(i)
    return table


def near_misses(edges):
    """Edges within NEAR of a more common one: [(value, nodes, other, nodes)]."""
    found = []
    for v, nodes in edges.items():
        best = None
        for o, others in edges.items():
            if o == v or abs(o - v) > NEAR:
                continue
            if len(others) > len(nodes) or (len(others) == len(nodes) and o < v):
                if best is None or len(others) > len(edges[best]):
                    best = o
        if best is not None:
            found.append((v, nodes, best, edges[best]))
    found.sort(key=lambda f: (-len(f[1]), f[0]))
    return found


def baseline_misses(d):
    """Text nodes in one visual row whose baselines differ by 3 or less:
    [(a, b, difference)]."""
    texts = [
        n["i"] for n in d.nodes if d.is_text(n["i"]) and "baseline" in n and n["rect"][2] > 0 and d.keep(n["i"])
    ]
    texts.sort(key=lambda i: d.rect(i)[1])
    found = []
    for k, a in enumerate(texts):
        ra = d.rect(a)
        for b in texts[k + 1 :]:
            rb = d.rect(b)
            if rb[1] >= ra[1] + ra[3]:
                break
            overlap_x = ra[0] < rb[0] + rb[2] and rb[0] < ra[0] + ra[2]
            if overlap_x:
                continue
            diff = abs(d.nodes[a]["baseline"] - d.nodes[b]["baseline"])
            if EPS < diff <= NEAR:
                found.append((a, b, num(diff)))
    return found


def cmd_edges(d, args):
    table = edge_table(d)
    total = 0
    for (side, subject), edges in sorted(table.items()):
        misses = {m[0]: m for m in near_misses(edges)}
        print("%s edges of %s: %d distinct" % (side, subject, len(edges)))
        for v in sorted(edges):
            nodes = edges[v]
            names = "; ".join(d.name(i) for i in nodes[:2])
            flag = ""
            if v in misses:
                total += 1
                flag = "  <- near-miss of %s (%d nodes)" % (misses[v][2], len(misses[v][3]))
            print("  %8s x%-4d %s%s" % (v, len(nodes), names, flag))
    rows = baseline_misses(d)
    print("baselines in one row that differ by %g or less: %d" % (NEAR, len(rows)))
    for a, b, diff in rows:
        print("  %s vs %s: %s" % (d.name(a), d.name(b), diff))
    print("near-miss edges: %d" % total)
    return 0


def bands(d, row):
    """The blocks of a row as vertical bands [top, bottom]: its text,
    icons and pictures, merged where they share a line."""
    items = sorted(
        (d.rect(c)[1], d.rect(c)[1] + d.rect(c)[3])
        for c in d.children[row]
        if d.nodes[c]["kind"] in ("text", "icon", "image") and d.keep(c)
    )
    merged = []
    for top, bottom in items:
        if merged and top < merged[-1][1] - 0.5:
            merged[-1][1] = max(merged[-1][1], bottom)
        else:
            merged.append([top, bottom])
    return merged


def cmd_rhythm(d, args):
    """Distances between consecutive blocks of each virtual list."""
    surfaces = defaultdict(list)
    for n in d.nodes:
        if n["kind"] == "row":
            surfaces[n["surface"]].append(n["i"])
    if not surfaces:
        print("no virtual lists in this dump (was tracing on?)")
        return 1
    for s_index in sorted(surfaces):
        rows = surfaces[s_index]
        within, between = defaultdict(list), defaultdict(list)
        prev = None
        for r in rows:
            bs = bands(d, r)
            for a, b in zip(bs, bs[1:]):
                within[num(b[0] - a[1])].append((r, "after @y%s" % num(a[1])))
            if bs and prev is not None:
                between[num(bs[0][0] - prev[1][1])].append((r, "after " + d.name(prev[0])))
            if bs:
                prev = (r, bs[-1])
        print("list %s: %d rows" % (d.name(s_index), len(rows)))
        for title, table in (("between rows", between), ("between blocks of a row", within)):
            print("  %s: %d distinct" % (title, len(table)))
            for v in sorted(table, key=lambda v: float(v)):
                items = table[v]
                print("    %8s x%-4d %s (%s)" % (v, len(items), d.name(items[0][0]), items[0][1]))
    return 0


def cmd_lefts(d, args):
    """The x at which text or icons start in a region."""
    table = defaultdict(list)
    items = [
        n["i"]
        for n in d.nodes
        if n["kind"] in ("text", "icon", "image") and d.keep(n["i"]) and n["rect"][2] > 0
    ]
    if args.starts:
        # only the leftmost item of each visual line of a row: where a line
        # starts, not where its later runs do
        first = {}
        for i in items:
            r = d.rect(i)
            key = (d.nodes[i]["parent"], num(r[1] + r[3] / 2) // 8 if d.nodes[i]["parent"] >= 0 else i)
            if key not in first or r[0] < d.rect(first[key])[0]:
                first[key] = i
        items = sorted(first.values())
    for i in items:
        table[num(d.rect(i)[0])].append(i)
    if not table:
        print("nothing starts in this region")
        return 1
    origin = float(args.origin) if args.origin is not None else min(table)
    print("origin %s; %d distinct lefts" % (num(origin), len(table)))
    print("%8s %8s %6s  %s" % ("x", "from", "count", "example"))
    for x in sorted(table):
        print("%8s %8s %6d  %s" % (x, num(x - origin), len(table[x]), d.name(table[x][0])))
    return 0


def parse_scale(text):
    return sorted({float(s) for s in text.split(",") if s.strip()})


def off_scale(d, scale, kinds=("padding", "gap")):
    return [s for s in spacings(d) if s[1] in kinds and not any(abs(s[0] - v) < EPS for v in scale)]


def cmd_scale(d, args):
    scale = parse_scale(args.scale)
    rows = off_scale(d, scale)
    by_value = defaultdict(list)
    for v, kind, i, detail in rows:
        by_value[v].append((kind, i, detail))
    print("scale: %s" % ",".join(str(num(v)) for v in scale))
    for v in sorted(by_value):
        items = by_value[v]
        print("%s: %d off the scale" % (v, len(items)))
        for kind, i, detail in items[:6]:
            print("    %-7s %s (%s)" % (kind, d.name(i), detail))
        if len(items) > 6:
            print("    ... %d more" % (len(items) - 6))
    print("%d off-scale authored values, %d distinct" % (len(rows), len(by_value)))
    return 0


def cmd_diff(a, b, args):
    by_id = {n["id"]: n for n in b.nodes}
    seen = set()
    moved = 0
    for n in a.nodes:
        other = by_id.get(n["id"])
        if other is None:
            continue
        seen.add(n["id"])
        ra, rb = n["rect"], other["rect"]
        if any(abs(p - q) > EPS for p, q in zip(ra, rb)):
            moved += 1
            kind = "moved" if ra[2:] == rb[2:] else "resized"
            print("%-8s %s: %s -> %s" % (kind, a.name(n["i"]), [num(v) for v in ra], [num(v) for v in rb]))
    gone = [n for n in a.nodes if n["id"] not in by_id]
    new = [n for n in b.nodes if n["id"] not in seen]
    for n in gone:
        print("removed  %s: %s" % (a.name(n["i"]), n["rect"]))
    for n in new:
        print("added    %s: %s" % (b.name(n["i"]), n["rect"]))
    print("%d changed, %d removed, %d added" % (moved, len(gone), len(new)))
    return 0


def audit(d, scale):
    """The numbers of one pose: distinct spacings, off-scale rows, near
    misses."""
    all_spacing = spacings(d)
    distinct = {s[0] for s in all_spacing}
    authored = off_scale(d, scale)
    dist = off_scale(d, scale, ("dist",))
    edges = []
    for (side, subject), table in sorted(edge_table(d).items()):
        for v, nodes, other, others in near_misses(table):
            edges.append((side, subject, v, nodes, other, others))
    return {
        "distinct": len(distinct),
        "authored": authored,
        "dist": dist,
        "edges": edges,
        "baselines": baseline_misses(d),
        "nodes": len(d.nodes),
    }


def cmd_all(directory, args):
    scale = parse_scale(args.scale)
    files = sorted(f for f in os.listdir(directory) if f.endswith(".json"))
    if not files:
        print("no dumps in %s" % directory, file=sys.stderr)
        return 1
    print(
        "%-34s %5s %8s %8s %8s %8s %8s"
        % ("pose", "nodes", "distinct", "off:auth", "off:dist", "edges~", "base~")
    )
    totals = [0] * 6
    worst_values = defaultdict(list)
    worst_edges = []
    for f in files:
        d = load(os.path.join(directory, f), args.within)
        a = audit(d, scale)
        row = [a["nodes"], a["distinct"], len(a["authored"]), len(a["dist"]), len(a["edges"]), len(a["baselines"])]
        totals = [t + r for t, r in zip(totals, row)]
        print("%-34s %5d %8d %8d %8d %8d %8d" % ((f[:-5][:34],) + tuple(row)))
        for v, kind, i, detail in a["authored"]:
            worst_values[(v, kind)].append("%s/%s" % (f[:-5], d.name(i)))
        for side, subject, v, nodes, other, others in a["edges"]:
            worst_edges.append((len(nodes), f[:-5], side, subject, v, other, d.name(nodes[0])))
    print("%-34s %5d %8s %8d %8d %8d %8d" % ("total", totals[0], "-", *totals[2:]))
    print("\noff-scale authored values (padding, gap) by occurrences over all poses:")
    ranked = sorted(worst_values.items(), key=lambda kv: -len(kv[1]))
    for (v, kind), where in ranked[:10]:
        print("  %6s %-7s x%-4d e.g. %s" % (v, kind, len(where), "; ".join(where[:2])))
    print("\nnear-miss edges (the less common edge, nodes on it) over all poses:")
    for count, pose, side, subject, v, other, name in sorted(worst_edges, key=lambda e: -e[0])[:10]:
        print("  x%-3d %s %s edge %s vs %s: %s [%s]" % (count, subject, side, v, other, name, pose))
    return 0


def tiny(path):
    return load(os.path.join(os.path.dirname(os.path.abspath(__file__)), "fixtures", path))


def selftest():
    a, b = tiny("layout-a.json"), tiny("layout-b.json")
    sp = spacings(a)
    got = sorted({(v, k) for v, k, _, _ in sp})
    assert (8, "padding") in got and (6, "padding") in got, got
    assert (5, "gap") in got, got
    assert (5, "dist") in got, got
    # the card (node 1) has padding 8,4,6,4
    assert sorted(v for v, k, i, _ in sp if k == "padding" and i == 1) == [4, 4, 6, 8]
    off = [(v, k) for v, k, _, _ in off_scale(a, DEFAULT_SCALE)]
    assert sorted(off) == [(5, "gap"), (5, "gap"), (6, "padding")], off
    assert not off_scale(b, DEFAULT_SCALE), "b is on the scale"
    assert not off_scale(a, parse_scale("0,4,5,6,8")), "custom scale includes a's spacing"
    # text edges: left 8 (x2), 10 (x1): 10 is within 3 of the more common 8
    misses = near_misses(edge_table(a)[("left", "text")])
    assert [(m[0], m[2]) for m in misses] == [(10, 8)], misses
    # the two texts of the row have baselines 14 and 15
    rows = baseline_misses(a)
    assert [r[2] for r in rows] == [1], rows
    assert a.name(1).startswith("container#1"), a.name(1)
    # diff: everything in the card moved down in b
    moved = [n["i"] for n in a.nodes if any(
        abs(p - q) > EPS for p, q in zip(n["rect"], next(m for m in b.nodes if m["id"] == n["id"])["rect"]))]
    assert moved == [1, 2, 3, 4, 5], moved
    audit_a = audit(a, DEFAULT_SCALE)
    # the two measured distances of 5 stay separate from authored spacing
    assert audit_a["distinct"] == 4, audit_a
    assert [(v, k) for v, k, _, _ in audit_a["authored"]] == off, audit_a
    assert [(v, k) for v, k, _, _ in audit_a["dist"]] == [(5, "dist"), (5, "dist")], audit_a
    # --within keeps the nodes centered in the region: only the card's row
    a.within = [0.0, 0.0, 200.0, 20.0]
    assert {v for v, k, i, _ in spacings(a) if k == "gap"} == {5}, spacings(a)
    a.within = [150.0, 50.0, 50.0, 50.0]
    assert spacings(a) == [], spacings(a)
    # a virtual list: rows hold their text lines as children
    rows = tiny("layout-rows.json")
    assert rows.name(4) == 'Text first @y6', rows.name(4)
    assert rows.first_text(2) == "", "surface text has no content of its own"
    assert [bands(rows, r) for r in (2, 6)] == [[[6, 18], [22, 34]], [[46, 58], [62, 74]]]
    lefts = defaultdict(int)
    for n in rows.nodes:
        if n["kind"] == "text":
            lefts[num(n["rect"][0])] += 1
    assert dict(lefts) == {8: 3, 32: 1}, lefts
    # boxes are the rows' backgrounds, not blocks: no spacing between them
    assert not [s for s in spacings(rows) if s[1] == "dist" and s[2] in (3, 7)], spacings(rows)
    print("selftest ok")
    return 0


def main(argv):
    p = argparse.ArgumentParser(prog="desk-layout.py", description=__doc__.split("\n")[0])
    sub = p.add_subparsers(dest="cmd", required=True)
    for name in ("gaps", "edges", "scale", "all", "rhythm", "lefts"):
        s = sub.add_parser(name)
        s.add_argument("dir" if name == "all" else "dump")
        s.add_argument("--within", help="X,Y,W,H: only nodes centered in this window rectangle")
    sub.choices["lefts"].add_argument("--starts", action="store_true", help="only the leftmost item of each line of a row")
    sub.choices["lefts"].add_argument("--origin", help="x of the column's text edge; default: the leftmost")
    for s in (sub.choices["scale"], sub.choices["all"]):
        s.add_argument("--scale", default=",".join(str(v) for v in DEFAULT_SCALE), help="comma-separated scale")
    s = sub.add_parser("diff")
    s.add_argument("a")
    s.add_argument("b")
    sub.add_parser("selftest")
    args = p.parse_args(argv)
    if args.cmd == "selftest":
        return selftest()
    if args.cmd == "all":
        return cmd_all(args.dir, args)
    if args.cmd == "diff":
        return cmd_diff(load(args.a), load(args.b), args)
    d = load(args.dump, args.within)
    run = {"gaps": cmd_gaps, "edges": cmd_edges, "scale": cmd_scale, "rhythm": cmd_rhythm, "lefts": cmd_lefts}
    return run[args.cmd](d, args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
