//! A private workbench and two draft updates for the native drag fixture.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ev_host::Time;
use ev_host::mac::{PointerReceipt, measurement_now};
use ev_live::SessionKey;
use ev_ui::selection_measure::Report;

use crate::app::{Desk, Setup};
use crate::persist::measure::Trace;
use crate::persist::{Persist, record_key};
use crate::record::workbench::{Draft, Loaded};
use crate::record::{Records, WorkbenchFile, atomic};

use super::fail;

const SEED_DRAFTS: usize = 32;
const SEED_DRAFT_BYTES: usize = 64 * 1024;
const SEED_BYTES: usize = SEED_DRAFTS * SEED_DRAFT_BYTES;
const INITIAL: &str = "fixture before the drag";
const PULSES: [(u64, &str); 2] = [(310, "first fixture draft"), (1025, "second fixture draft")];

pub(super) struct Trial {
    records: Records,
    key: SessionKey,
    write: bool,
    trace: Arc<Trace>,
    started: Option<Time>,
    pulses: Vec<(Time, Time)>,
}

impl Trial {
    pub(super) fn configure(setup: &mut Setup) -> Option<Self> {
        let write = match std::env::var("EV_DESK_SELECTION_PERSIST").as_deref() {
            Err(std::env::VarError::NotPresent) => return None,
            Ok("hold") => false,
            Ok("write") => true,
            _ => fail("EV_DESK_SELECTION_PERSIST expects hold or write"),
        };
        let root = PathBuf::from(".agi.local/selection-persist");
        let directory = root.join(format!(
            "{}-{}",
            std::process::id(),
            measurement_now().as_nanos()
        ));
        std::fs::create_dir_all(root).expect("fixture scratch directory");
        std::fs::create_dir(&directory).expect("fresh fixture records");
        let records = Records::new(directory);
        let key = SessionKey::new("selection-persist", "pulse");
        seed(&records, &key);
        let trace = Arc::new(Trace::new());
        let (persist, restored) = Persist::open_measured(records.clone(), Arc::clone(&trace))
            .expect("open fixture records");
        setup.persist = Some(persist);
        setup.restored = restored;
        Some(Self {
            records,
            key,
            write,
            trace,
            started: None,
            pulses: Vec::with_capacity(PULSES.len()),
        })
    }

    pub(super) fn start(&mut self) {
        self.started = Some(measurement_now());
    }

    pub(super) fn pulse(&mut self, desk: &Desk) {
        let stamp = measurement_now();
        let Some(&(after, text)) = PULSES.get(self.pulses.len()) else {
            return;
        };
        if self.write
            && stamp >= self.started.expect("producer started") + Duration::from_millis(after)
        {
            desk.persist
                .as_ref()
                .expect("fixture persist")
                .draft(&self.key, text);
            self.pulses.push((stamp, measurement_now()));
        }
    }

    pub(super) fn report(&self, receipts: &[PointerReceipt], trace: Option<&Report>) {
        let (down, up) = trace.map_or(
            (
                receipts[0].returned,
                receipts.last().expect("release").entered,
            ),
            |trace| {
                (
                    trace.applied[0].at.expect("applied press timestamp"),
                    trace
                        .applied
                        .last()
                        .and_then(|input| input.at)
                        .expect("applied release timestamp"),
                )
            },
        );
        let (passes, overflow) = self.trace.snapshot();
        if overflow {
            fail("workbench trace overflowed");
        }
        let active: Vec<_> = passes
            .iter()
            .filter(|p| p.requested >= down && p.enqueued <= up)
            .collect();
        if active.iter().any(|p| {
            p.requested > p.locked
                || p.locked > p.before_unlock
                || p.before_unlock > p.enqueued
                || p.bytes < SEED_BYTES
        }) {
            fail("invalid or undersized workbench pass");
        }
        let wanted = if self.write {
            PULSES[PULSES.len() - 1].1
        } else {
            INITIAL
        };
        let Loaded::Ready(file) = WorkbenchFile::load(&self.records.workbench()) else {
            fail("fixture workbench was unreadable before flush");
        };
        if !matches!(file.content.drafts.get(&record_key(&self.key).name()), Some(Draft::Inline(value)) if value == wanted)
        {
            fail("expected workbench draft was not on disk at report time before flush");
        }
        if !self.write {
            println!(
                "workbench held seed_bytes={SEED_BYTES} active_enqueues={} marker_on_disk=true",
                active.len()
            );
            return;
        }
        if self.pulses.len() != PULSES.len() {
            fail("workbench fixture did not apply both draft updates");
        }
        for (index, &(begin, end)) in self.pulses.iter().enumerate() {
            let next = self.pulses.get(index + 1).map_or(up, |&(next, _)| next);
            let pass = active
                .iter()
                .find(|p| p.locked >= end && p.locked < next)
                .unwrap_or_else(|| {
                    fail("workbench pulse had no completed enqueue within the drag")
                });
            if begin < down {
                fail("workbench pulse preceded the drag");
            }
            println!(
                "workbench pulse={} from_down_ns={} setter_wall_ns={} model_acquire_wall_ns={} model_held_ns={} enqueued_from_down_ns={} bytes={}",
                index + 1,
                (begin - down).as_nanos(),
                (end - begin).as_nanos(),
                (pass.locked - pass.requested).as_nanos(),
                (pass.before_unlock - pass.locked).as_nanos(),
                (pass.enqueued - down).as_nanos(),
                pass.bytes
            );
        }
        println!(
            "workbench written seed_bytes={SEED_BYTES} active_enqueues={} marker_on_disk=true",
            active.len()
        );
    }
}

fn seed(records: &Records, pulse_key: &SessionKey) {
    let mut file = WorkbenchFile::default();
    let body = "x".repeat(SEED_DRAFT_BYTES);
    for i in 0..SEED_DRAFTS {
        let key = SessionKey::new("selection-persist", &format!("draft-{i}"));
        file.content
            .drafts
            .insert(record_key(&key).name(), Draft::Inline(body.clone()));
    }
    file.content
        .drafts
        .insert(record_key(pulse_key).name(), Draft::Inline(INITIAL.into()));
    let bytes = file.encode().expect("encode the seed workbench");
    atomic::write(&records.workbench(), &bytes).expect("write the seed workbench");
}
