//! Observe journal-backed delivery and turn outcomes without loading owners.
use crate::{Manager, Value, journal, json, text};
use ev_store::interval::Run;
use std::collections::{BTreeMap, HashMap};

impl Manager {
    /// Same order as `runs`. A replaced or unavailable journal is unknown.
    pub fn interval_history(&self, runs: &[Run]) -> Vec<Value> {
        let mut rows = vec![json!({"delivery":"unknown"}); runs.len()];
        let mut chapters: BTreeMap<&str, Vec<(usize, &Run)>> = BTreeMap::new();
        for (i, run) in runs.iter().enumerate() {
            chapters.entry(&run.session).or_default().push((i, run));
        }
        for (id, entries) in chapters {
            let _ = self.passive(id, |summary, lines| {
                project(lines, &entries, &summary.status, &mut rows);
            });
        }
        rows
    }
}

fn project(lines: &[bytes::Bytes], entries: &[(usize, &Run)], status: &str, rows: &mut [Value]) {
    let Some(first) = lines.first() else {
        return;
    };
    let header = journal::decode(first);
    let mut waiting = HashMap::new();
    let mut earliest = lines.len();
    for (index, run) in entries {
        if text(&header["session"], "incarnation") != run.incarnation {
            continue;
        }
        let Some(line) = run
            .admission
            .seq
            .checked_sub(1)
            .and_then(|seq| usize::try_from(seq).ok())
        else {
            continue;
        };
        let Some(record) = lines.get(line).map(|line| journal::decode(line)) else {
            continue;
        };
        if record["seq"].as_u64() != Some(run.admission.seq)
            || text(&record, "type") != "input"
            || text(&record["input"], "id") != run.input_id
            || text(&record["input"], "from") != ev_protocol::INPUT_FROM_SCHEDULE
        {
            continue;
        }
        // Lineage is a live receipt fence and changes on reopen. The durable
        // incarnation, record position, generated ID and server origin must
        // all match before trusting delivery from this journal.
        earliest = earliest.min(line);
        waiting.insert(run.input_id.as_str(), *index);
        rows[*index] = json!({"delivery":"queued"});
    }
    let mut active_turn = String::new();
    let mut in_turn = Vec::new();
    let starts = memchr::memmem::Finder::new(b"\"turn.start\"");
    let ends = memchr::memmem::Finder::new(b"\"turn.end\"");
    for line in &lines[earliest..] {
        if waiting.is_empty() && in_turn.is_empty() {
            break;
        }
        if starts.find(line).is_none()
            && ends.find(line).is_none()
            && !waiting
                .keys()
                .any(|id| memchr::memmem::find(line, id.as_bytes()).is_some())
        {
            continue;
        }
        let event = journal::decode(line);
        match text(&event, "type") {
            "turn.start" => text(&event["turn_start"], "id").clone_into(&mut active_turn),
            "message" => {
                let message = &event["message"];
                if text(message, "role") == "user"
                    && let Some(index) = waiting.remove(text(message, "input"))
                {
                    rows[index] = json!({"delivery":"delivered", "delivery_seq":event["seq"], "turn":active_turn});
                    in_turn.push(index);
                }
            }
            "discard" => {
                if let Some(index) = waiting.remove(text(&event["discard"], "input")) {
                    rows[index] = json!({"delivery":"discarded", "delivery_seq":event["seq"]});
                }
            }
            "turn.end"
                if !active_turn.is_empty() && text(&event["turn_end"], "id") == active_turn =>
            {
                for index in in_turn.drain(..) {
                    rows[index]["outcome"] =
                        json!({"status":event["turn_end"]["status"], "seq":event["seq"]});
                }
                active_turn.clear();
            }
            _ => {}
        }
    }
    if !active_turn.is_empty() && matches!(status, "approval" | "question") {
        for index in in_turn {
            rows[index]["needs_attention"] = json!(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_store::interval::{AdmissionReceipt, Occurrence};

    #[test]
    fn observes_only_the_bound_admission_and_its_own_ended_turn() {
        let run = Run {
            occurrence: Occurrence {
                due: 10,
                expires: Some(20),
            },
            revision: 1,
            input_id: "a".repeat(32),
            session: "b".repeat(32),
            incarnation: "c".repeat(32),
            admission: AdmissionReceipt {
                seq: 2,
                lineage: Some("d".repeat(32)),
            },
        };
        let lines = [
            json!({"seq":1,"type":"session","session":{"incarnation":run.incarnation}}),
            json!({"seq":2,"type":"input","input":{"id":run.input_id,"from":ev_protocol::INPUT_FROM_SCHEDULE}}),
            json!({"seq":3,"type":"turn.start","turn_start":{"id":"scheduled"}}),
            json!({"seq":4,"type":"message","message":{"role":"user","input":run.input_id}}),
            json!({"seq":5,"type":"turn.end","turn_end":{"id":"scheduled","status":"done"}}),
            json!({"seq":6,"type":"turn.start","turn_start":{"id":"human"}}),
            json!({"seq":7,"type":"turn.end","turn_end":{"id":"human","status":"failed"}}),
        ].map(|event| bytes::Bytes::from(serde_json::to_vec(&event).unwrap()));
        let entries = &[(0, &run)];
        let mut rows = [json!({"delivery":"unknown"})];
        project(&lines[..2], entries, "idle", &mut rows);
        assert_eq!(rows[0], json!({"delivery":"queued"}));
        project(&lines[..4], entries, "approval", &mut rows);
        assert_eq!(
            rows[0],
            json!({"delivery":"delivered","delivery_seq":4,"turn":"scheduled","needs_attention":true})
        );
        project(&lines, entries, "idle", &mut rows);
        assert_eq!(
            rows[0],
            json!({"delivery":"delivered","delivery_seq":4,"turn":"scheduled","outcome":{"status":"done","seq":5}})
        );
        let mut stale = run.clone();
        stale.incarnation = "e".repeat(32);
        let mut rows = [json!({"delivery":"unknown"})];
        project(&lines, &[(0, &stale)], "idle", &mut rows);
        assert_eq!(rows[0], json!({"delivery":"unknown"}));
    }
}
