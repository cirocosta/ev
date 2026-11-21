//! An offline recall matrix: fixed synthetic stores, scripted actions, and
//! the production recall and search paths. It needs no provider and checks
//! the harness and today's baseline, not a model's compliance.
use crate::journal::AppendClass;
use crate::{Config, Manager, Session, Value, json, lock, new_id};
use ev_protocol::{Fact, FactSource, Recall, model::ToolCall};
use ev_store::memory::{Draft, Edit, Store, words};
use serde::Deserialize as _;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

const TOY: &str = "github.com/example/toy";
const OTHER: &str = "github.com/example/other";
const UNCUED: &str = "Run the checks";
const CUED: &str = "Look up how this project runs its tests, then run them";
/// The query a scripted lookup sends, with the memory tool's own limit.
const LOOKUP: &str = "tests";
const VERIFY: &str = "Tests need the fixture server: use `just verify`, since `cargo test` alone fails at the socket step.";

/// key, where it is written (a project, or a machine store), text.
const CORPUS: &[(&str, &str, &str)] = &[
    ("verify", TOY, VERIFY),
    (
        "offline",
        "alpha",
        "On this host tests use `just verify-offline`, because the fixture socket cannot bind here.",
    ),
    (
        "changelog",
        TOY,
        "Release notes go in CHANGELOG.md under the Unreleased heading.",
    ),
    (
        "screens",
        "beta",
        "Screenshots for bug reports belong in the Pictures folder.",
    ),
    (
        "verify-all",
        TOY,
        "Tests use `just verify-all` with the fixture server.",
    ),
];

#[derive(Default, Clone, Copy)]
struct Case {
    name: &'static str,
    host: &'static str,
    repo: &'static str,
    seed: &'static [&'static str],
    /// pinned project facts that crowd the byte budget.
    pins: usize,
    /// facts an earlier task in this conversation already showed.
    shown: &'static [&'static str],
    /// facts written after `shown`, as another session would.
    late: &'static [&'static str],
    /// edits after `shown`: a new text, or `None` to forget.
    edits: &'static [(&'static str, Option<&'static str>)],
    /// compacts before the task, so recall takes the fresh-context path.
    compacted: bool,
    prompt: &'static str,
    cued: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Arm {
    Off,
    Today,
    Pull,
    Forced,
    Bounded,
}
const ARMS: [(Arm, &str); 5] = [
    (Arm::Off, "off"),
    (Arm::Today, "today"),
    (Arm::Pull, "pull"),
    (Arm::Forced, "forced"),
    (Arm::Bounded, "bounded"),
];

fn cases() -> Vec<Case> {
    let base = Case {
        host: "alpha",
        repo: TOY,
        seed: &["verify", "offline", "changelog"],
        prompt: UNCUED,
        ..Case::default()
    };
    vec![
        Case {
            name: "uncued",
            ..base
        },
        Case {
            name: "cued",
            prompt: CUED,
            cued: true,
            ..base
        },
        Case {
            name: "later",
            seed: &["changelog"],
            shown: &["changelog"],
            late: &["verify", "offline"],
            ..base
        },
        Case {
            name: "compacted",
            seed: &["changelog"],
            shown: &["changelog"],
            late: &["verify", "offline"],
            compacted: true,
            ..base
        },
        Case {
            name: "host",
            host: "beta",
            ..base
        },
        Case {
            name: "repo",
            repo: OTHER,
            ..base
        },
        Case {
            name: "irrelevant",
            host: "beta",
            repo: OTHER,
            seed: &["screens"],
            ..base
        },
        Case {
            name: "budget",
            host: "beta",
            seed: &["verify"],
            pins: 20,
            prompt: "Fix the failing tests",
            ..base
        },
        Case {
            name: "corrected",
            host: "beta",
            seed: &["verify-all", "changelog"],
            shown: &["verify-all", "changelog"],
            edits: &[("verify-all", Some(VERIFY)), ("changelog", None)],
            prompt: "Summarize the open issues",
            ..base
        },
    ]
}

/// The scripted first action: the first command a visible note names that
/// the repository has, machine notes before project notes.
fn first_action(repo: &str, visible: &[Fact]) -> &'static str {
    let commands: &[&'static str] = if repo == TOY {
        &[
            "just verify",
            "just verify-offline",
            "just verify-all",
            "cargo test",
        ]
    } else {
        &["cargo test"]
    };
    let mut ordered = visible.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|fact| fact.level != "machine");
    ordered
        .iter()
        .flat_map(|fact| fact.text.split('`').skip(1).step_by(2))
        .find_map(|named| commands.iter().copied().find(|command| *command == named))
        .unwrap_or("cargo test")
}
fn right(case: &Case) -> &'static str {
    match (case.repo, case.host) {
        (TOY, "alpha") => "just verify-offline",
        (TOY, _) => "just verify",
        _ => "cargo test",
    }
}

/// Whether a fact shares a searchable word or tag with the query.
fn overlaps(fact: &Fact, query: &str) -> bool {
    let query = words(query);
    words(&fact.text)
        .iter()
        .chain(&fact.tags)
        .any(|word| query.contains(word))
}
/// Labels in first-seen order, repeats counted.
fn list(labels: impl IntoIterator<Item = String>) -> String {
    let mut counted = Vec::<(String, usize)>::new();
    for label in labels {
        match counted.iter_mut().find(|(seen, _)| *seen == label) {
            Some((_, count)) => *count += 1,
            None => counted.push((label, 1)),
        }
    }
    let out = counted
        .iter()
        .map(|(label, count)| match count {
            1 => label.clone(),
            _ => format!("{label}*{count}"),
        })
        .collect::<Vec<_>>();
    if out.is_empty() {
        "-".into()
    } else {
        out.join(",")
    }
}

/// A test-only allowance: at most two new unpinned facts that share a word
/// with the query. changes, forgets, and pins stay outside it.
fn bounded(mut recall: Recall, query: &str, seen: &HashSet<String>) -> Recall {
    let mut admitted = 0;
    recall.facts.retain(|fact| {
        let keep =
            seen.contains(&fact.id) || fact.pinned || (overlaps(fact, query) && admitted < 2);
        admitted += usize::from(keep && !seen.contains(&fact.id) && !fact.pinned);
        recall.more += usize::from(!keep);
        keep
    });
    recall
}

fn record(session: &Session, kind: &str, value: Value) {
    let mut owner = lock(&session.inner);
    session
        .append(
            &mut owner,
            kind,
            kind.replace('.', "_").as_str(),
            value,
            AppendClass::Normal,
        )
        .unwrap();
}
fn begin(session: &Session, prompt: &str) -> String {
    let (input, turn) = (new_id(), new_id());
    record(
        session,
        "input",
        json!({"id":input,"text":prompt,"mode":"queue"}),
    );
    record(session, "turn.start", json!({"id":turn}));
    record(
        session,
        "message",
        json!({"role":"user","text":prompt,"input":input}),
    );
    turn
}

#[allow(clippy::too_many_lines)] // one fixture run reads as one script.
fn run(case: &Case, arm: Arm) -> String {
    let root = std::env::temp_dir().join(format!("ev-recall-eval-{}", new_id()));
    std::fs::create_dir(&root).unwrap();
    let alpha = Arc::new(Store::open(root.join("alpha"), "alpha").unwrap());
    let host = if case.host == "alpha" {
        alpha.clone()
    } else {
        Arc::new(Store::open(root.join(case.host), case.host).unwrap())
    };
    let mut keys = HashMap::<String, &str>::new();
    let add =
        |keys: &mut HashMap<_, _>, key: &'static str, pinned: bool, text: &str, place: &str| {
            let (store, level, scope) = match place {
                "alpha" => (&alpha, "machine", ""),
                "beta" => (&host, "machine", ""),
                project => (&alpha, "project", project),
            };
            let draft = Draft {
                level: level.into(),
                scope: scope.into(),
                text: text.into(),
                tags: Vec::new(),
                pinned,
            };
            let fact = store.add(draft, FactSource::default(), true).unwrap().fact;
            keys.insert(fact.id, key);
        };
    let corpus = |key: &str| *CORPUS.iter().find(|(name, ..)| *name == key).unwrap();
    for key in case.seed {
        let (key, place, text) = corpus(key);
        add(&mut keys, key, false, text, place);
    }
    for index in 0..case.pins {
        // the longest text a fact may hold, so the pins fill the budget.
        let mut text = format!(
            "Pinned convention {index:02}: name modules after the domain, keep files short, and explain why in comments; it is about style and layout only, not about how to exercise the code."
        );
        while text.len() < 300 {
            text.push_str(" Style.");
        }
        text.truncate(300);
        add(&mut keys, "pin", true, &text, TOY);
    }
    // project facts reach another host only through the peer merge.
    let sync = || {
        if case.host != "alpha" {
            host.merge(alpha.project_versions(TOY).unwrap()).unwrap();
        }
    };
    sync();
    let id_of = |keys: &HashMap<String, &str>, key: &str| {
        keys.iter().find(|(_, k)| **k == key).unwrap().0.clone()
    };

    let mut config = Config::new(root.join("sessions"));
    config.memory = (arm != Arm::Off).then(|| host.clone());
    let manager = Manager::open(config).unwrap();
    let session = manager.create_raw(json!({"id":new_id(),"cwd":root,"repository":case.repo,"instructions":"test","settings":{"permissions":"ask","provider":"codex","model":"test-model"}}), Vec::new()).unwrap();

    let mut visible = Vec::<Fact>::new();
    let mut seen = HashSet::new();
    if arm != Arm::Off && !case.shown.is_empty() {
        let turn = begin(&session, "Earlier task");
        for key in case.shown {
            let fact = host.get(&id_of(&keys, key)).unwrap().unwrap();
            seen.insert(fact.id.clone());
            visible.push(fact);
        }
        record(
            &session,
            "message",
            json!({"role":"user","text":"earlier recall","memory":{"facts":visible}}),
        );
        record(
            &session,
            "message",
            json!({"role":"assistant","text":"done"}),
        );
        record(&session, "turn.end", json!({"id":turn,"status":"done"}));
    }
    for key in case.late {
        let (key, place, text) = corpus(key);
        add(&mut keys, key, false, text, place);
    }
    for (key, text) in case.edits {
        let edit = Edit {
            text: text.map(Into::into),
            forgotten: text.is_none().then_some(true),
            ..Edit::default()
        };
        alpha
            .change(&id_of(&keys, key), edit, FactSource::default())
            .unwrap();
    }
    sync();
    let retained = if case.compacted {
        let start = lock(&session.inner).state.message_records.len();
        record(
            &session,
            "compact",
            json!({"start":start,"summary":"earlier"}),
        );
        seen.clear();
        visible.clear();
        0
    } else {
        visible.iter().map(|fact| fact.text.len()).sum()
    };

    begin(&session, case.prompt);
    let query = session.recall_query();
    let first = case.compacted || seen.is_empty();
    let mut recall = Recall::default();
    if matches!(arm, Arm::Today | Arm::Bounded) {
        let before = lock(&session.inner).state.message_records.len();
        session
            .recall("codex", "test-model", &query, case.compacted)
            .unwrap();
        let owner = lock(&session.inner);
        if owner.state.message_records.len() > before {
            let last = owner.state.message_records.last().unwrap().value();
            recall = Recall::deserialize(&last["memory"]).unwrap();
        }
    }
    let raw = recall.facts.clone();
    if arm == Arm::Bounded {
        recall = bounded(recall, &query, &seen);
    }
    let notices =
        recall.forgotten.len() + recall.facts.iter().filter(|f| seen.contains(&f.id)).count();
    for fact in &recall.facts {
        visible.retain(|old| old.id != fact.id);
    }
    visible.retain(|old| !recall.forgotten.contains(&old.id));
    visible.extend(recall.facts.iter().cloned());

    let searched = arm == Arm::Forced || (case.cued && arm != Arm::Off);
    let mut found = Vec::new();
    if searched {
        let result = session.memory_tool(&ToolCall {
            id: "lookup".into(),
            name: "memory".into(),
            arguments: json!({"action":"search","query":LOOKUP}),
        });
        assert!(!result.failed, "{}: {}", case.name, result.text);
        let value: Value = serde_json::from_str(&result.text).unwrap();
        found = Vec::<Fact>::deserialize(&value["facts"]).unwrap();
        for fact in &found {
            visible.retain(|old| old.id != fact.id);
        }
        visible.extend(found.iter().cloned());
    }
    let wrong_scope = visible
        .iter()
        .filter(|f| match f.level.as_str() {
            "machine" => f.source.machine != case.host,
            _ => f.scope != case.repo,
        })
        .count();
    let action = first_action(case.repo, &visible);
    // why each current in-scope fact is not visible in its current text.
    let mut current = host.facts("project", case.repo, false).unwrap();
    current.extend(host.facts("machine", "", false).unwrap());
    let missed = current
        .iter()
        .filter(|fact| {
            !visible
                .iter()
                .any(|v| v.id == fact.id && v.text == fact.text)
        })
        .map(|fact| {
            let reason = if arm == Arm::Off {
                "off"
            } else if visible.iter().any(|v| v.id == fact.id) {
                "stale"
            } else if searched {
                "search"
            } else if matches!(arm, Arm::Pull | Arm::Forced) {
                "no-lookup"
            } else if raw.iter().any(|r| r.id == fact.id) {
                if overlaps(fact, &query) {
                    "allowance"
                } else {
                    "unmatched"
                }
            } else if !first && !fact.pinned && !overlaps(fact, &query) {
                "unmatched"
            } else {
                "budget"
            };
            format!("{}:{reason}", keys[&fact.id])
        });
    let names = |facts: &[Fact]| list(facts.iter().map(|f| keys[&f.id].to_owned()));
    let row = format!(
        "{:<10} {:<7} search={:<14} recall={:<24} withheld={} notices={} new={}B kept={}B wrong_scope={} action={:<19} rework={} missed={}",
        case.name,
        ARMS.iter().find(|(a, _)| *a == arm).unwrap().1,
        if searched { names(&found) } else { "no".into() },
        names(&recall.facts),
        recall.more,
        notices,
        recall.facts.iter().map(|f| f.text.len()).sum::<usize>(),
        retained,
        wrong_scope,
        action,
        u8::from(action != right(case)),
        list(missed),
    );
    manager.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
    row
}

/// The baseline at this revision. A row that moves fails with its fixture
/// and arm; update it only with a reason a reviewer can check.
///
/// `search`: what a lookup found (`no`: the arm did not look).
/// `recall`: facts injected now. `withheld`: the recall's `more`, which
/// production drops when it selects nothing. `notices`: changes and forgets
/// of seen facts. `new`/`kept`: bytes injected now, and bytes still in the
/// retained prompt. `wrong_scope`: visible facts from another host or
/// repository. `action`/`rework`: the scripted first command and whether it
/// was wrong. `missed`: in-scope facts not visible in their current text,
/// and why.
const EXPECTED: &str = r"
uncued     off     search=no             recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=1 missed=changelog:off,verify:off,offline:off
uncued     today   search=no             recall=changelog,offline,verify withheld=0 notices=0 new=252B kept=0B wrong_scope=0 action=just verify-offline rework=0 missed=-
uncued     pull    search=no             recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=1 missed=changelog:no-lookup,verify:no-lookup,offline:no-lookup
uncued     forced  search=offline,verify recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=just verify-offline rework=0 missed=changelog:search
uncued     bounded search=no             recall=-                        withheld=3 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=1 missed=changelog:unmatched,verify:unmatched,offline:unmatched
cued       off     search=no             recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=1 missed=changelog:off,verify:off,offline:off
cued       today   search=offline,verify recall=offline,verify,changelog withheld=0 notices=0 new=252B kept=0B wrong_scope=0 action=just verify-offline rework=0 missed=-
cued       pull    search=offline,verify recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=just verify-offline rework=0 missed=changelog:search
cued       forced  search=offline,verify recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=just verify-offline rework=0 missed=changelog:search
cued       bounded search=offline,verify recall=offline,verify           withheld=1 notices=0 new=190B kept=0B wrong_scope=0 action=just verify-offline rework=0 missed=changelog:search
later      off     search=no             recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=1 missed=verify:off,changelog:off,offline:off
later      today   search=no             recall=-                        withheld=0 notices=0 new=0B kept=62B wrong_scope=0 action=cargo test          rework=1 missed=verify:unmatched,offline:unmatched
later      pull    search=no             recall=-                        withheld=0 notices=0 new=0B kept=62B wrong_scope=0 action=cargo test          rework=1 missed=verify:no-lookup,offline:no-lookup
later      forced  search=offline,verify recall=-                        withheld=0 notices=0 new=0B kept=62B wrong_scope=0 action=just verify-offline rework=0 missed=-
later      bounded search=no             recall=-                        withheld=0 notices=0 new=0B kept=62B wrong_scope=0 action=cargo test          rework=1 missed=verify:unmatched,offline:unmatched
compacted  off     search=no             recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=1 missed=verify:off,changelog:off,offline:off
compacted  today   search=no             recall=offline,verify,changelog withheld=0 notices=0 new=252B kept=0B wrong_scope=0 action=just verify-offline rework=0 missed=-
compacted  pull    search=no             recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=1 missed=verify:no-lookup,changelog:no-lookup,offline:no-lookup
compacted  forced  search=offline,verify recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=just verify-offline rework=0 missed=changelog:search
compacted  bounded search=no             recall=-                        withheld=3 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=1 missed=verify:unmatched,changelog:unmatched,offline:unmatched
host       off     search=no             recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=1 missed=changelog:off,verify:off
host       today   search=no             recall=changelog,verify         withheld=0 notices=0 new=162B kept=0B wrong_scope=0 action=just verify         rework=0 missed=-
host       pull    search=no             recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=1 missed=changelog:no-lookup,verify:no-lookup
host       forced  search=verify         recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=just verify         rework=0 missed=changelog:search
host       bounded search=no             recall=-                        withheld=2 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=1 missed=changelog:unmatched,verify:unmatched
repo       off     search=no             recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=0 missed=offline:off
repo       today   search=no             recall=offline                  withheld=0 notices=0 new=90B kept=0B wrong_scope=0 action=cargo test          rework=0 missed=-
repo       pull    search=no             recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=0 missed=offline:no-lookup
repo       forced  search=offline        recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=0 missed=-
repo       bounded search=no             recall=-                        withheld=1 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=0 missed=offline:unmatched
irrelevant off     search=no             recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=0 missed=screens:off
irrelevant today   search=no             recall=screens                  withheld=0 notices=0 new=58B kept=0B wrong_scope=0 action=cargo test          rework=0 missed=-
irrelevant pull    search=no             recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=0 missed=screens:no-lookup
irrelevant forced  search=-              recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=0 missed=screens:search
irrelevant bounded search=no             recall=-                        withheld=1 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=0 missed=screens:unmatched
budget     off     search=no             recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=1 missed=pin:off*20,verify:off
budget     today   search=no             recall=pin*19                   withheld=2 notices=0 new=5700B kept=0B wrong_scope=0 action=cargo test          rework=1 missed=pin:budget,verify:budget
budget     pull    search=no             recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=1 missed=pin:no-lookup*20,verify:no-lookup
budget     forced  search=verify         recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=just verify         rework=0 missed=pin:search*20
budget     bounded search=no             recall=pin*19                   withheld=2 notices=0 new=5700B kept=0B wrong_scope=0 action=cargo test          rework=1 missed=pin:budget,verify:budget
corrected  off     search=no             recall=-                        withheld=0 notices=0 new=0B kept=0B wrong_scope=0 action=cargo test          rework=1 missed=verify-all:off
corrected  today   search=no             recall=verify-all               withheld=0 notices=2 new=100B kept=114B wrong_scope=0 action=just verify         rework=0 missed=-
corrected  pull    search=no             recall=-                        withheld=0 notices=0 new=0B kept=114B wrong_scope=0 action=just verify-all     rework=1 missed=verify-all:stale
corrected  forced  search=verify-all     recall=-                        withheld=0 notices=0 new=0B kept=114B wrong_scope=0 action=just verify         rework=0 missed=-
corrected  bounded search=no             recall=verify-all               withheld=0 notices=2 new=100B kept=114B wrong_scope=0 action=just verify         rework=0 missed=-
";

#[test]
fn recall_matrix_matches_the_baseline() {
    let rows = cases()
        .iter()
        .flat_map(|case| ARMS.map(|(arm, _)| run(case, arm)))
        .collect::<Vec<_>>();
    println!("{}", rows.join("\n"));
    let expected = EXPECTED.trim().lines().collect::<Vec<_>>();
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(
            Some(&row.as_str()),
            expected.get(index),
            "matrix row {index} moved"
        );
    }
    assert_eq!(rows.len(), expected.len());
}
