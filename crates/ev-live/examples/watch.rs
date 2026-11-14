//! Watches a real ev server through the production source: prints the
//! directory, and with `--follow ID` the rows of that session as they
//! change, until Ctrl-C.
//!
//! ```sh
//! EV_STATE=/tmp/ev-live-check/state cargo run -p ev-live --example watch
//! EV_STATE=... cargo run -p ev-live --example watch -- --follow SESSION_ID
//! ```
//!
//! It reads `$EV_STATE/ev.sock` and refuses to run without `EV_STATE`, so
//! it is never pointed at a personal server by accident. `--machine NAME`
//! names the session's machine; by default it is the one that lists it.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_live::{
    ClientConfig, ClientSource, Config, DirectorySnap, Hub, MachineStatus, RowId, SessionKey,
    Source, Status, Wakes,
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let option = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|at| args.get(at + 1))
            .cloned()
    };
    let Some(state) = std::env::var_os("EV_STATE").filter(|s| !s.is_empty()) else {
        eprintln!("watch: EV_STATE is not set; point it at a scratch server's state directory");
        std::process::exit(2);
    };
    let socket = std::path::Path::new(&state).join("ev.sock");
    println!("server: {}", socket.display());

    let source = Arc::new(ClientSource::new(
        ClientConfig::new(ev_client::new_client_id("ev-live-watch")).socket(&socket),
    ));
    println!("open files soft limit: {:?}", source.open_files());
    let hub = Hub::new(
        source as Arc<dyn Source>,
        Wakes::new(|| {}),
        Config {
            client: "ev-live-watch".into(),
            ..Config::default()
        },
    );
    let snap = settled_directory(&hub);
    print_directory(&snap);

    let Some(id) = option("--follow") else {
        hub.shutdown();
        return;
    };
    let machine = option("--machine").or_else(|| {
        snap.rows
            .iter()
            .find(|summary| *summary.key.id == *id)
            .map(|summary| summary.key.machine.to_string())
    });
    let Some(machine) = machine else {
        eprintln!("watch: no machine lists session {id}; pass --machine NAME");
        hub.shutdown();
        std::process::exit(1);
    };
    println!("following {machine}/{id} until Ctrl-C");
    follow(&hub, &SessionKey::new(&machine, &id));
    hub.shutdown();
}

/// The directory once it stops changing, or after 15 s.
fn settled_directory(hub: &Hub) -> Arc<DirectorySnap> {
    let slot = hub.directory();
    let start = Instant::now();
    let mut seen = slot.generation();
    let mut quiet_since = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(50));
        if slot.generation() != seen {
            seen = slot.generation();
            quiet_since = Instant::now();
        }
        let heard = !slot.load().machines.is_empty();
        if (heard && quiet_since.elapsed() > Duration::from_millis(1200))
            || start.elapsed() > Duration::from_secs(15)
        {
            return slot.load();
        }
    }
}

fn print_directory(snap: &DirectorySnap) {
    println!(
        "{} machines, {} sessions ({} running, {} waiting)",
        snap.machines.len(),
        snap.total,
        snap.running,
        snap.waiting
    );
    for machine in snap.machines.iter() {
        let status = match &machine.status {
            MachineStatus::Connected => "connected".to_owned(),
            MachineStatus::Lost(why) => format!("lost: {why}"),
        };
        println!(
            "  machine {} ({} sessions): {status}",
            machine.name, machine.sessions
        );
    }
    for summary in snap.rows.iter().take(20) {
        println!(
            "  {}{} {}/{} {:?} {:?}",
            "  ".repeat(usize::from(summary.depth)),
            summary.key.id,
            summary.key.machine,
            if summary.title.is_empty() {
                "(untitled)"
            } else {
                &summary.title
            },
            summary.status,
            summary.cwd,
        );
    }
    if snap.rows.len() > 20 {
        println!("  ... {} more", snap.rows.len() - 20);
    }
}

fn one_line(text: &str) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c == '\n' { ' ' } else { c })
        .collect();
    if flat.chars().count() > 110 {
        format!("{}...", flat.chars().take(107).collect::<String>())
    } else {
        flat
    }
}

/// Prints each row when it is new or its revision rises, and the
/// connection's state when it changes, until Ctrl-C.
fn follow(hub: &Hub, key: &SessionKey) {
    let slot = hub.open(key.clone());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let mut printed: HashMap<RowId, u32> = HashMap::new();
    let mut status = None::<Status>;
    let mut generation = 0;
    runtime.block_on(async {
        let mut tick = tokio::time::interval(Duration::from_millis(50));
        loop {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => break,
                _ = tick.tick() => {}
            }
            if slot.generation() == generation {
                continue;
            }
            generation = slot.generation();
            let snap = slot.load();
            if status.as_ref() != Some(&snap.status) {
                println!(
                    "-- {:?} (seq {}, epoch {})",
                    snap.status, snap.seq, snap.reset_epoch
                );
                status = Some(snap.status.clone());
            }
            for row in &snap.rows {
                if printed.get(&row.id) != Some(&row.rev) {
                    printed.insert(row.id, row.rev);
                    println!(
                        "{:>6} r{} {}",
                        row.id.0,
                        row.rev,
                        one_line(&format!("{:?}", row.body))
                    );
                }
            }
        }
    });
    println!("\nstopped");
    hub.close(key);
}
