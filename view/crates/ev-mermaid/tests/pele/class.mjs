// Writes class.json: class diagrams drawn by Pele's own renderer, for
// tests/pele_class.rs to check the port against. Text is measured at a
// fixed 0.6 em, as the Rust test measures it, at Pele's 14 px.
//
//   node class.mjs path/to/pele-lib.mjs path/to/tests/corpus/class-docs.json > class.json
import fs from 'node:fs';
const { render } = await import(process.argv[2]);
const docs = JSON.parse(fs.readFileSync(process.argv[3], 'utf8'));

const extra = [
  `---
config:
  class:
    hierarchicalNamespaces: false
---
classDiagram
    namespace Earth.Volcano.Summit {
        class Crater {
            +erupt()
        }
    }
    namespace Earth.Volcano.Slope {
        class LavaFlow {
            +buildLand()
        }
    }
    namespace Earth {
        class Hotspot {
            +meltRock()
        }
    }
    Hotspot --> Crater : feeds
    Hotspot --> LavaFlow : feeds`,
  `classDiagram
    namespace Shop.Orders {
        class Order {
            +List~Item~ items
            +total() Money
        }
        class Item
    }
    namespace Shop.Billing {
        class Invoice
    }
    Order "1" *-- "many" Item : contains
    Invoice ..> Order : bills
    Invoice --> Invoice : amends`,
  `classDiagram
    direction LR
    class Repository~T~ {
        <<interface>>
        +find(id) T
        +save(T item)$
        +count()* int
    }
    Repository <|.. SqlRepository
    Repository <|.. MemoryRepository
    SqlRepository o-- Connection
    Service --() Repository
    Service ..> Logger
    note for Service "talks to storage\nthrough the interface"`,
  `classDiagram
    Hub "1" --> "0..*" A : one
    Hub "1" --> "0..*" B : two
    Hub "1" --> "0..*" C : three
    Hub "1" --> "1..*" D : four
    A <|-- E
    B *-- E
    C o-- E`,
];

// A front matter that only sets a title is dropped: the port draws no titles.
const strip = (s) => s.replace(/^---\n(?:title:[^\n]*\n)+---\n/, '');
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
