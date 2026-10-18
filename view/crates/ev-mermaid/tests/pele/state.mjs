// Writes state.json: state diagrams drawn by Pele's own renderer, for
// tests/pele_state.rs to check the port against. Text is measured at a
// fixed 0.6 em, as the Rust test measures it, at Pele's 14 px.
//
// Run with a bundle of Pele's src/index.ts (commit 458322a5) and its
// Mermaid docs corpus, e.g.:
//   node state.mjs path/to/pele-lib.mjs path/to/tests/corpus/state-docs.json > state.json
import fs from 'node:fs';
const { render } = await import(process.argv[2]);
const docs = JSON.parse(fs.readFileSync(process.argv[3], 'utf8'));

const extra = [
  `stateDiagram-v2
    [*] --> Idle
    Idle --> Busy : job
    Busy --> Busy : retry
    Busy --> Idle : done
    Busy --> [*]`,
  `stateDiagram-v2
    state fork_state <<fork>>
    [*] --> fork_state
    fork_state --> State2
    fork_state --> State3
    state join_state <<join>>
    State2 --> join_state
    State3 --> join_state
    join_state --> State4
    State4 --> [*]`,
  `stateDiagram-v2
    state if_state <<choice>>
    [*] --> IsPositive
    IsPositive --> if_state
    if_state --> False : if n < 0
    if_state --> True : if n >= 0`,
  `stateDiagram-v2
    State1: The state with a note
    note right of State1
        Important information!
        You can write notes.
    end note
    State1 --> State2
    note left of State2 : This is the note to the left.`,
  `stateDiagram-v2
    direction LR
    [*] --> A
    A --> B
    B --> C
    state B {
      direction LR
      a --> b
    }
    B --> D`,
  `stateDiagram-v2
    [*] --> Active
    state Active {
        [*] --> NumLockOff
        NumLockOff --> NumLockOn : EvNumLockPressed
        NumLockOn --> NumLockOff : EvNumLockPressed
        --
        [*] --> CapsLockOff
        CapsLockOff --> CapsLockOn : EvCapsLockPressed
        CapsLockOn --> CapsLockOff : EvCapsLockPressed
    }`,
  `stateDiagram-v2
    [*] --> First
    state First {
        [*] --> Second
        state Second {
            [*] --> second
            second --> Third
            state Third {
                [*] --> third
                third --> [*]
            }
        }
    }
    First --> Outside
    Outside --> Second`,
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
