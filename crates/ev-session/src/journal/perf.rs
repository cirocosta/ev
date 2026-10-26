//! Durable append cost per record: encode and capacity check, write, and
//! sync, separated by injecting storage whose sync does nothing.
use super::{AppendClass, Journal, Storage};
use crate::perf::{self, Mix, Sample, Timer};
use serde_json::Value;
use std::{fs::File, hint::black_box, io::Write, sync::Arc};

/// A real file whose sync does nothing: write cost without the flush.
struct Unsynced(File);
impl Write for Unsynced {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Storage for Unsynced {
    fn truncate(&mut self, size: u64) -> std::io::Result<()> {
        Storage::truncate(&mut self.0, size)
    }
    fn sync(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    fn read_range(&self, start: u64, end: u64) -> std::io::Result<Vec<u8>> {
        self.0.read_range(start, end)
    }
}

type SyncFn = fn(&File) -> std::io::Result<()>;

/// A real file synced with one system call, to compare sync costs.
struct Synced(File, SyncFn);
impl Write for Synced {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Storage for Synced {
    fn truncate(&mut self, size: u64) -> std::io::Result<()> {
        Storage::truncate(&mut self.0, size)
    }
    fn sync(&mut self) -> std::io::Result<()> {
        (self.1)(&self.0)
    }
    fn read_range(&self, start: u64, end: u64) -> std::io::Result<Vec<u8>> {
        self.0.read_range(start, end)
    }
}

/// Memory storage: encode, capacity checks, and bookkeeping only.
struct Memory(Vec<u8>);
impl Write for Memory {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Storage for Memory {
    fn truncate(&mut self, size: u64) -> std::io::Result<()> {
        self.0.truncate(usize::try_from(size).expect("bounded"));
        Ok(())
    }
    fn sync(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    fn read_range(&self, start: u64, end: u64) -> std::io::Result<Vec<u8>> {
        let range =
            usize::try_from(start).expect("bounded")..usize::try_from(end).expect("bounded");
        Ok(self.0[range].to_vec())
    }
}

fn journal(storage: Box<dyn Storage>) -> Journal {
    Journal {
        storage,
        size: 0,
        lines: Vec::new(),
        ends: Vec::new(),
        pending: None,
        fail_sync: false,
        fail_write_after: None,
        syncs: 0,
    }
}

/// Append each of `events` (cycling) once, timing every append alone.
fn appends(journal: &mut Journal, events: &[Arc<Value>], count: usize) -> Vec<Sample> {
    (0..count)
        .map(|n| {
            let event = &events[n % events.len()];
            let timer = Timer::start();
            let encoded = journal
                .encode_checked(event, AppendClass::Normal)
                .expect("capacity");
            journal.append_encoded(encoded).expect("append");
            timer.stop()
        })
        .collect()
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_journal_append() {
    let records = perf::journal(&perf::id(1), "/work", 600, Mix::Real);
    let events: Vec<_> = records.iter().cloned().map(Arc::new).collect();
    let bytes = perf::encode(&records).len() as u64;
    let mean = bytes / records.len() as u64;
    perf::header(&format!(
        "journal append, one sample per record, real mix: {}",
        perf::describe(&records)
    ));
    let dir = perf::scratch("append");

    let samples = perf::repeat(64, 4096, std::time::Duration::ZERO, {
        let probe = journal(Box::new(Memory(Vec::new())));
        let mut n = 0;
        move || {
            let event = &events[n % events.len()];
            n += 1;
            let timer = Timer::start();
            let encoded = probe
                .encode_checked(event, AppendClass::Normal)
                .expect("capacity");
            drop(black_box(encoded));
            timer.stop()
        }
    });
    perf::report("journal.append", "encode+check only", 1, mean, &samples);

    let events: Vec<_> = records.iter().cloned().map(Arc::new).collect();
    let mut memory = journal(Box::new(Memory(Vec::new())));
    appends(&mut memory, &events, 64);
    let samples = appends(&mut memory, &events, 4096);
    perf::report("journal.append", "memory storage", 1, mean, &samples);

    let file = File::options()
        .read(true)
        .append(true)
        .create_new(true)
        .open(dir.join("unsynced.jsonl"))
        .unwrap();
    let mut unsynced = journal(Box::new(Unsynced(file)));
    appends(&mut unsynced, &events, 64);
    let samples = appends(&mut unsynced, &events, 4096);
    perf::report("journal.append", "file, sync skipped", 1, mean, &samples);

    // each way to sync, then the production storage: an append-only locked
    // file synced per record as the journal syncs it.
    let fsync: SyncFn = |file| rustix::fs::fsync(file).map_err(Into::into);
    #[cfg(target_vendor = "apple")]
    let modes: [(&str, SyncFn); 2] = [("file + sync_all", File::sync_all), ("file + fsync", fsync)];
    #[cfg(not(target_vendor = "apple"))]
    let modes: [(&str, SyncFn); 3] = [
        ("file + sync_all", File::sync_all),
        ("file + fsync", fsync),
        ("file + fdatasync", |file| {
            rustix::fs::fdatasync(file).map_err(Into::into)
        }),
    ];
    for (name, sync) in modes {
        let file = File::options()
            .read(true)
            .append(true)
            .create_new(true)
            .open(dir.join(format!("{}.jsonl", name.len())))
            .unwrap();
        let mut synced = journal(Box::new(Synced(file, sync)));
        appends(&mut synced, &events, 16);
        let samples = appends(&mut synced, &events, 400);
        perf::report("journal.append", name, 1, mean, &samples);
    }
    let mut synced = Journal::create(&dir.join("synced.jsonl")).unwrap();
    appends(&mut synced, &events, 16);
    let samples = appends(&mut synced, &events, 400);
    perf::report("journal.append", "file + journal sync", 1, mean, &samples);
    drop(synced);
    std::fs::remove_dir_all(dir).unwrap();
}
