//! Opens of unloaded sessions by one and by eight viewers at once, as
//! remote viewers make them: through the network router with gzip, read
//! and inflated as they arrive (`make server-perf`).
use super::{app, request, runtime};
use crate::App;
use ev_session::perf::{self, Mix, Sample, alloc};
use http_body_util::BodyExt as _;
use std::time::{Duration, Instant};
use tower::ServiceExt as _;

/// What one viewer saw: the first whole record, the live frame that ends
/// the replay, and the compressed bytes until then.
struct Seen {
    first: Duration,
    live: Duration,
    compressed: usize,
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_stream_concurrent() {
    perf::header(
        "concurrent compact opens of unloaded sessions over gzip, to the first record and to live",
    );
    let rt = runtime();
    let _context = rt.enter();
    let root = perf::scratch("stream-concurrent");
    let directory = root.join("state").join("sessions");
    std::fs::create_dir_all(&directory).unwrap();
    let viewers = 8;
    let ids: Vec<String> = (1..=viewers).map(|n| perf::id(n as u64)).collect();
    let mut records = perf::journal(&perf::id(0), root.to_str().unwrap(), 10_000, Mix::Real);
    let bytes = perf::encode(&records);
    let tail = perf::encode(&records[1..]);
    for id in &ids {
        // only the session record names its id; the tail is retargeted.
        records[0]["session"]["id"] = serde_json::json!(id);
        let mut journal = perf::encode(&records[..1]);
        journal.extend_from_slice(&perf::retarget(&tail, &perf::id(0), id));
        perf::write(&directory, id, &journal);
    }
    let (count, size) = (records.len() as u64, bytes.len() as u64);
    drop(records);
    let app = app(&root);
    let same = vec![ids[0].clone(); viewers];
    let arms: [(&str, &[String]); 3] = [
        ("1 viewer", &ids[..1]),
        ("8 viewers, own sessions", &ids),
        ("8 viewers, one session", &same),
    ];
    for (name, opened) in arms {
        for cold in [true, false] {
            let case = format!(
                "Real {count} {name}, {}",
                if cold { "first" } else { "reopen" }
            );
            let mut seen = Vec::new();
            let mut allocs = Vec::new();
            // six rounds smoke-test the arms; a comparison takes more,
            // interleaved with the base by `make server-perf-compare`.
            let rounds = std::env::var("EV_PERF_ROUNDS")
                .ok()
                .map_or(6, |rounds| rounds.parse::<usize>().unwrap_or(0));
            // the first round only warms, so one more is needed to measure.
            assert!(
                rounds >= 2,
                "EV_PERF_ROUNDS takes a whole number of at least 2"
            );
            for round in 0..rounds {
                while !app.sessions.loaded_infos().is_empty() {
                    app.sessions.unload_idle(Duration::ZERO);
                }
                if cold {
                    app.projections.clear();
                }
                let before = alloc::counted();
                let round_seen = rt.block_on(open_all(&app, opened));
                let after = alloc::counted();
                // the first round warms what a reopen reuses. a round's
                // allocations are one total, shared by its viewers.
                if round > 0 {
                    let each = opened.len() as u64;
                    let shared = alloc::Count {
                        allocs: (after.allocs - before.allocs) / each,
                        bytes: (after.bytes - before.bytes) / each,
                    };
                    allocs.extend(std::iter::repeat_n(shared, round_seen.len()));
                    seen.extend(round_seen);
                }
            }
            report(&case, (count, size), &seen, &allocs, rounds - 1);
        }
    }
    app.sessions.shutdown().unwrap();
    drop(app);
    std::fs::remove_dir_all(root).unwrap();
}

/// Opens each of `ids` at once, one task per viewer.
async fn open_all(app: &App, ids: &[String]) -> Vec<Seen> {
    let tasks: Vec<_> = ids
        .iter()
        .map(|id| tokio::spawn(open(app.clone(), id.clone())))
        .collect();
    let mut seen = Vec::with_capacity(tasks.len());
    for task in tasks {
        seen.push(task.await.unwrap());
    }
    seen
}

/// One viewer's compact open, inflated as it arrives until `live`.
async fn open(app: App, id: String) -> Seen {
    let started = Instant::now();
    let path = format!("/v1/sessions/{id}/events?after=0&view=compact");
    let response = crate::network_router(app)
        .oneshot(request(&path, true))
        .await
        .unwrap();
    assert_eq!(response.headers()["Content-Encoding"], "gzip");
    let mut body = response.into_body();
    let mut inflater = flate2::Decompress::new(false);
    let mut header = 10;
    let mut compressed = 0;
    let mut line = Vec::new();
    let mut first = None;
    let mut output = vec![0u8; 64 << 10];
    loop {
        let frame = body.frame().await.unwrap().unwrap();
        let Ok(data) = frame.into_data() else {
            continue;
        };
        compressed += data.len();
        let skip = header.min(data.len());
        header -= skip;
        let mut input = &data[skip..];
        while !input.is_empty() {
            let (read, written) = (inflater.total_in(), inflater.total_out());
            inflater
                .decompress(input, &mut output, flate2::FlushDecompress::None)
                .unwrap();
            let read = usize::try_from(inflater.total_in() - read).unwrap();
            let written = usize::try_from(inflater.total_out() - written).unwrap();
            input = &input[read..];
            for &byte in &output[..written] {
                if byte != b'\n' {
                    line.push(byte);
                    continue;
                }
                first.get_or_insert_with(|| started.elapsed());
                if line.windows(13).any(|w| w == b"\"type\":\"live\"") {
                    let record: serde_json::Value = serde_json::from_slice(&line).unwrap();
                    if record["type"] == "live" {
                        return Seen {
                            first: first.unwrap(),
                            live: started.elapsed(),
                            compressed,
                        };
                    }
                }
                line.clear();
            }
            if read == 0 && written == 0 {
                break;
            }
        }
    }
}

fn report(
    case: &str,
    (count, size): (u64, u64),
    seen: &[Seen],
    allocs: &[alloc::Count],
    bursts: usize,
) {
    let samples = |time: fn(&Seen) -> Duration| -> Vec<Sample> {
        seen.iter()
            .zip(allocs)
            .map(|(seen, alloc)| Sample {
                elapsed: time(seen),
                alloc: *alloc,
                sys: None,
            })
            .collect()
    };
    // nearest rank: with few samples it is the slowest, not one below it.
    let p95 = |time: fn(&Seen) -> Duration| {
        let mut times: Vec<_> = seen.iter().map(time).collect();
        times.sort_unstable();
        times[(times.len() * 95).div_ceil(100) - 1]
    };
    perf::report(
        "stream.concurrent",
        &format!("{case}, first record"),
        count,
        size,
        &samples(|s| s.first),
    );
    perf::report(
        "stream.concurrent",
        &format!("{case}, live"),
        count,
        size,
        &samples(|s| s.live),
    );
    let compressed = seen.iter().map(|s| s.compressed).sum::<usize>() / seen.len();
    println!(
        "   {} samples in {bursts} bursts: p95 first record {:.2?}, p95 live {:.2?}, {compressed} compressed bytes per viewer",
        seen.len(),
        p95(|s| s.first),
        p95(|s| s.live)
    );
}
