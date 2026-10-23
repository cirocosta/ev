// Writes compound.json: random graphs, laid out by Pele's own
// compoundLayout, for tests/pele.rs to check the port against.
//
// Run from a Pele checkout (commit 458322a5) bundled for node, e.g.:
//   esbuild layout.mjs --bundle --platform=node --format=esm --outfile=pele-layout.mjs
// where layout.mjs re-exports src/layout/compound.ts, then:
//   node generate.mjs path/to/pele-layout.mjs > compound.json
const { cnode, compoundLayout } = await import(process.argv[2]);

function random(seed) {
  let state = seed >>> 0;
  return () => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return state / 4294967296;
  };
}

const DIRS = ['TB', 'BT', 'LR', 'RL'];
const OPTIONS = { nodeSep: 40, edgeSep: 16, rankSep: 48, portSep: 20, headRoom: 7 };

// Pele's randomGraph from tests/layout/compound.test.ts: every other
// graph lets edges spread along the sides of its nodes.
function randomGraph(seed) {
  const rnd = random(seed);
  const int = (n) => Math.floor(rnd() * n);
  const nodes = [];
  const groups = [];
  const groupCount = int(5);
  for (let g = 0; g < groupCount; g++) {
    const node = cnode(0, 0, groups.length > 0 && rnd() < 0.4 ? groups[int(groups.length)] : -1);
    node.isGroup = true;
    node.padX = 20;
    node.padTop = 40;
    node.padBottom = 20;
    node.minW = 60;
    node.dir = rnd() < 0.3 ? DIRS[int(4)] : undefined;
    node.seq = 1000 + g;
    if (seed % 2 === 0) node.span = Infinity;
    groups.push(nodes.length);
    nodes.push(node);
  }
  const leaves = 3 + int(30);
  for (let i = 0; i < leaves; i++) {
    const parent = groups.length > 0 && rnd() < 0.5 ? groups[int(groups.length)] : -1;
    const node = cnode(30 + int(120), 30 + int(50), parent);
    node.seq = i;
    if (seed % 2 === 0) node.span = Math.min(node.w, node.h) - 24;
    nodes.push(node);
  }
  const edges = [];
  const count = int(leaves * 2);
  for (let i = 0; i < count; i++) {
    const labelled = rnd() < 0.3;
    edges.push({
      src: int(nodes.length),
      dst: int(nodes.length),
      minlen: 1 + (rnd() < 0.1 ? 1 : 0),
      labelW: labelled ? 20 + int(60) : 0,
      labelH: labelled ? 24 : 0,
      route: [],
      labelX: 0,
      labelY: 0,
    });
  }
  return { nodes, edges, dir: DIRS[int(4)] };
}

const cases = [];
for (let seed = 1; seed <= 80; seed++) {
  const { nodes, edges, dir } = randomGraph(seed);
  const input = {
    dir,
    nodes: nodes.map((n) => ({
      w: n.w, h: n.h, parent: n.parent, isGroup: n.isGroup, dir: n.dir ?? null,
      padX: n.padX, padTop: n.padTop, padBottom: n.padBottom, minW: n.minW, seq: n.seq,
      span: n.span === Infinity ? -1 : n.span,
    })),
    edges: edges.map((e) => ({ src: e.src, dst: e.dst, minlen: e.minlen, labelW: e.labelW, labelH: e.labelH })),
  };
  const size = compoundLayout(nodes, edges, dir, OPTIONS);
  cases.push({
    seed,
    input,
    size: [size.width, size.height],
    nodes: nodes.map((n) => [n.x, n.y, n.w, n.h]),
    edges: edges.map((e) => ({ route: e.route, label: [e.labelX, e.labelY] })),
  });
}
const round = (_k, v) => (typeof v === "number" && !Number.isInteger(v) ? Math.round(v * 1e4) / 1e4 : v);
process.stdout.write(JSON.stringify({ options: OPTIONS, cases }, round));
