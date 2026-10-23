// Writes er.json: ER diagrams drawn by Pele's own renderer, for
// tests/pele_er.rs to check the port against. Text is measured at a
// fixed 0.6 em, as the Rust test measures it, at Pele's 14 px.
//
//   node er.mjs path/to/pele-lib.mjs path/to/tests/corpus/er-docs.json > er.json
import fs from 'node:fs';
const { render } = await import(process.argv[2]);
const docs = JSON.parse(fs.readFileSync(process.argv[3], 'utf8'));

const extra = [
  `erDiagram
    EMPLOYEE ||--o{ EMPLOYEE : manages
    EMPLOYEE ||--o| EMPLOYEE : mentors
    EMPLOYEE {
        int id PK
        int manager_id FK
    }`,
  `erDiagram
    direction LR
    NODE }|--|{ NODE : links
    NODE ||--o{ EDGE : has`,
  `erDiagram
    DOCUMENT {
        List~string~ tags
        Map~string,int~ counts "how often each word appears in the text of the document"
    }
    DOCUMENT u--|| VERSION : "is a"`,
  `erDiagram
    HUB ||--o{ A : one
    HUB ||--o{ B : two
    HUB ||--o{ C : three
    HUB ||--o{ D : four
    A }|..|| E : x`,
];

const strip = (s) => s.replace(/^---\n[\s\S]*?\n---\n/, '');
const seen = new Set();
const cases = [];
for (const raw of [...docs, ...extra]) {
  const source = strip(raw);
  if (seen.has(source)) continue;
  seen.add(source);
  let svg;
  try {
    svg = render(source, {
      fontSize: 14,
      measurer: { width: (text, size) => [...text].length * 0.6 * size },
    }).svg;
  } catch (err) {
    continue;
  }
  cases.push({ source, svg });
}
process.stdout.write(JSON.stringify(cases));
