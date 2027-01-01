use super::*;
use crate::terminal::projection::HISTORY_CHUNK;
fn size() -> wire::Size {
    wire::Size {
        cols: 20,
        rows: 3,
        cell_width: 8,
        cell_height: 16,
    }
}
fn engine() -> Engine {
    Engine::new(size(), wire::Appearance::Dark, Arc::default()).unwrap()
}
fn feed(engine: &mut Engine, bytes: &[u8]) {
    let mut offset = 0;
    while offset < bytes.len() || engine.parser.has_work_left() {
        offset += engine.parse(&bytes[offset..]).unwrap();
    }
}
fn queued(engine: &Engine) -> Vec<u8> {
    engine
        .queue
        .iter()
        .flat_map(|p| p.bytes[p.offset..].iter().copied())
        .collect()
}
fn state(engine: &mut Engine, baseline: bool) -> wire::State {
    engine.projection.state(
        engine.parser.screen(),
        engine.size,
        1,
        &engine.title,
        baseline,
        true,
    )
}
#[test]
fn detached_queries_include_buffered_and_long_replies_and_dynamic_defaults() {
    let mut e = engine();
    feed(&mut e, b"hello\x1b[6");
    assert!(e.queue.is_empty());
    feed(&mut e, b"n\x1b]10;?\x07");
    let bytes = queued(&e);
    assert!(bytes.starts_with(b"\x1b[1;6R"));
    assert!(bytes.windows(5).any(|b| b == b"rgb:e"));
    e.queue.clear();
    feed(&mut e,b"\x1b[1;2;3;4:3;5;7;8;9;38:2::255:254:253;48:2::252:251:250;58:2::249:248:247m\x1bP$qm\x1b\\");
    let reply = queued(&e);
    assert!(reply.len() > 64, "{reply:?}");
    assert!(reply.starts_with(b"\x1bP1$r"));
    assert!(reply.ends_with(b"\x1b\\"));
}
#[test]
fn reply_reserve_covers_buffered_queries_and_faults_instead_of_dropping() {
    let mut e = engine();
    let user = e.budget.take(USER_BYTES, USER_BYTES).unwrap();
    feed(&mut e, b"\x1b[6n");
    assert!(!e.queue.is_empty());
    assert!(e.budget.take(1, USER_BYTES).is_err());
    let reserve = e
        .budget
        .take(TOTAL_BYTES - USER_BYTES - queued(&e).len(), TOTAL_BYTES)
        .unwrap();
    assert!(e.parse(b"\x1b[6n").is_err());
    drop(reserve);
    drop(user);
    e.queue.clear();
    assert_eq!(e.budget.0.load(Ordering::Acquire), 0);
}
#[test]
fn history_identity_is_intrinsic_for_identical_lines_and_append_is_not_full_resend() {
    let mut e = engine();
    feed(&mut e, b"same\r\nsame\r\nsame\r\nsame\r\n");
    let first = state(&mut e, true);
    assert!(first.history_add.len() >= 2);
    assert_ne!(first.history_add[0], first.history_add[1]);
    let ids = first.history_add.clone();
    feed(&mut e, b"same\r\n");
    let next = state(&mut e, false);
    assert_eq!(next.base, first.revision);
    assert_eq!(next.history_drop, 0);
    assert_eq!(next.history_add.len(), 1);
    assert!(next.rows.len() <= 4);
    let attach = state(&mut e, true);
    assert_eq!(&attach.history_add[..ids.len()], &ids);
    assert_eq!(
        wire::Frame::decode(&wire::Frame::State(attach.clone()).encode().unwrap()),
        Ok(wire::Frame::State(attach))
    );
}
#[test]
fn eviction_wrap_margins_alternate_and_reflow_preserve_wire_invariants() {
    let mut e = engine();
    e.parser.set_history_bytes(512);
    for _ in 0..100 {
        feed(&mut e, b"identical-wide-\xe6\x97\xa5\r\n");
        state(&mut e, false);
    }
    let a = state(&mut e, true);
    feed(&mut e, b"identical-wide-\xe6\x97\xa5\r\n");
    let b = state(&mut e, false);
    assert!(b.history_drop > 0);
    assert!(b.history_add.len() <= 2);
    feed(&mut e, b"\x1b[2;3r\x1b[3;1Hmargin\n\x1b[?1049hALT");
    let alt = state(&mut e, false);
    assert_eq!(alt.base, 0);
    assert!(alt.epoch > a.epoch);
    feed(&mut e, b"\x1b[?1049l");
    let main = state(&mut e, false);
    assert_eq!(main.base, 0);
    assert!(main.epoch > alt.epoch);
    e.parser.resize(fux_vt::Size::new(5, 10).unwrap()).unwrap();
    e.size.rows = 5;
    e.size.cols = 10;
    e.projection.reset();
    let resized = state(&mut e, false);
    assert_eq!(resized.base, 0);
    assert!(resized.epoch > main.epoch);
    assert!(wire::Frame::decode(&wire::Frame::State(resized).encode().unwrap()).is_ok());
}
#[tokio::test]
async fn attach_baseline_takeover_fences_old_queued_input_and_resize() {
    let mut e = engine();
    let pty = Pty::spawn(
        std::env::temp_dir().to_str().unwrap(),
        "test",
        size(),
        Some(("/bin/cat", &[])),
    )
    .unwrap();
    let (send, recv) = oneshot::channel();
    e.attach(send, wire::Appearance::Dark);
    let old = recv.await.unwrap().unwrap();
    let old_key = Command {
        attachment: old.epoch,
        sequence: 1,
        input: Input::Text("OLD".into()),
    };
    let credit = e.budget.take(67, USER_BYTES).unwrap();
    e.command(old_key, credit, &pty).unwrap();
    assert_eq!(queued(&e), b"OLD");
    let (send, recv) = oneshot::channel();
    e.attach(send, wire::Appearance::Dark);
    let mut new = recv.await.unwrap().unwrap();
    assert!(e.queue.is_empty());
    let output = new.frames.recv().await.unwrap();
    let Frame::State(baseline) = Frame::decode(&output.bytes).unwrap() else {
        panic!()
    };
    assert_eq!(baseline.base, 0);
    assert_eq!(baseline.attachment, new.epoch);
    let mut bad_size = size();
    bad_size.cols = 30;
    let credit = e.budget.take(64, USER_BYTES).unwrap();
    e.command(
        Command {
            attachment: old.epoch,
            sequence: 2,
            input: Input::Resize(bad_size),
        },
        credit,
        &pty,
    )
    .unwrap();
    assert_eq!(e.size, size());
    feed(&mut e, b"\x1b[?1h\x1b[?2004h");
    let credit = e.budget.take(64, USER_BYTES).unwrap();
    e.command(
        Command {
            attachment: new.epoch,
            sequence: 1,
            input: Input::Key(wire::Key {
                name: "up".into(),
                text: String::new(),
                modifiers: 0,
            }),
        },
        credit,
        &pty,
    )
    .unwrap();
    let credit = e.budget.take(80, USER_BYTES).unwrap();
    e.command(
        Command {
            attachment: new.epoch,
            sequence: 2,
            input: Input::Paste("a\n\x1bb\u{9b}c".into()),
        },
        credit,
        &pty,
    )
    .unwrap();
    assert_eq!(queued(&e), b"\x1bOA\x1b[200~a\nbc\x1b[201~");
}
/// The state a viewer receives next, decoded.
async fn next_state(attachment: &mut Attachment) -> wire::State {
    let output = attachment.frames.recv().await.unwrap();
    let Frame::State(state) = Frame::decode(&output.bytes).unwrap() else {
        panic!("expected a state")
    };
    state
}
fn reply(color: u32) -> String {
    let [_, r, g, b] = color.to_be_bytes();
    format!("rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}")
}
#[test]
fn color_queries_and_the_palette_follow_the_appearance_and_overrides_win() {
    use wire::Appearance::{Dark, Light};
    let mut e = Engine::new(size(), Light, Arc::default()).unwrap();
    // what a login shell asks before anyone attaches.
    feed(
        &mut e,
        b"\x1b]10;?\x07\x1b]11;?\x07\x1b]12;?\x07\x1b]4;1;?\x07",
    );
    let replies = String::from_utf8(queued(&e)).unwrap();
    for color in [
        default_color(Light, 10),
        default_color(Light, 11),
        default_color(Light, 12),
        palette(Light, 1),
    ] {
        assert!(replies.contains(&reply(color)), "{replies}");
    }
    let colors = state(&mut e, true).colors;
    assert_eq!(
        colors[..4],
        [
            default_color(Light, 10),
            default_color(Light, 11),
            default_color(Light, 12),
            palette(Light, 0)
        ]
    );
    assert_eq!(colors[3 + 200], palette(Dark, 200), "the cube is shared");
    // the program's own colors survive a change; the rest follow it.
    feed(&mut e, b"\x1b]11;rgb:12/34/56\x07\x1b]4;1;rgb:ab/cd/ef\x07");
    e.queue.clear();
    e.appear(Dark);
    let colors = state(&mut e, false).colors;
    assert_eq!(colors[0], default_color(Dark, 10));
    assert_eq!(colors[1], 0x0012_3456);
    assert_eq!(colors[3 + 1], 0x00ab_cdef);
    assert_eq!(colors[3 + 2], palette(Dark, 2));
    feed(&mut e, b"\x1b]4;2;?\x07\x1b]10;?\x07\x1b]11;?\x07");
    let replies = String::from_utf8(queued(&e)).unwrap();
    assert!(replies.contains(&reply(palette(Dark, 2))), "{replies}");
    assert!(replies.contains(&reply(0x0012_3456)), "{replies}");
    assert!(
        replies.contains(&reply(default_color(Dark, 10))),
        "{replies}"
    );
    // a reset returns to the current appearance's default.
    e.queue.clear();
    feed(&mut e, b"\x1b]104;1\x07\x1b]111\x07\x1b]11;?\x07");
    let colors = state(&mut e, false).colors;
    assert_eq!(colors[1], default_color(Dark, 11));
    assert_eq!(colors[3 + 1], palette(Dark, 1));
    let replies = String::from_utf8(queued(&e)).unwrap();
    assert!(replies.contains(&reply(colors[1])), "{replies}");
}
#[test]
fn the_light_ansi_colors_read_on_the_light_background() {
    fn luminance(color: u32) -> f64 {
        let [_, r, g, b] = color.to_be_bytes();
        let linear = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.039_28 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }
    let background = luminance(default_color(wire::Appearance::Light, 11));
    // bright white is the one meant to recede.
    for index in 0..15 {
        let contrast =
            (background + 0.05) / (luminance(palette(wire::Appearance::Light, index)) + 0.05);
        assert!(contrast >= 4.5, "color {index}: {contrast:.2}");
    }
    let foreground = luminance(default_color(wire::Appearance::Light, 10));
    assert!((background + 0.05) / (foreground + 0.05) >= 7.0);
}
#[tokio::test]
async fn only_the_controller_changes_the_appearance_and_only_the_palette_is_sent() {
    use wire::Appearance::{Dark, Light};
    let mut e = engine();
    let pty = Pty::spawn(
        std::env::temp_dir().to_str().unwrap(),
        "test",
        size(),
        Some(("/bin/cat", &[])),
    )
    .unwrap();
    feed(&mut e, b"\x1b[31mred\x1b[m\r\nplain");
    let (send, recv) = oneshot::channel();
    e.attach(send, Light);
    let mut old = recv.await.unwrap().unwrap();
    let baseline = next_state(&mut old).await;
    assert_eq!(baseline.colors[1], default_color(Light, 11));
    assert_ne!(baseline.rows.len(), 0);
    let appearance = |attachment, sequence, appearance| Command {
        attachment,
        sequence,
        input: Input::Appearance(appearance),
    };
    let credit = e.budget.take(64, USER_BYTES).unwrap();
    e.command(appearance(old.epoch, 1, Dark), credit, &pty)
        .unwrap();
    e.publish(true);
    let change = next_state(&mut old).await;
    assert_eq!(change.base, baseline.revision);
    assert_eq!(change.epoch, baseline.epoch);
    assert!(change.rows.is_empty() && change.history_add.is_empty());
    assert_eq!(change.history_drop, 0);
    assert_eq!(change.colors[1], default_color(Dark, 11));
    assert_eq!(change.colors[3 + 1], palette(Dark, 1));
    // the same appearance again is no change at all.
    let credit = e.budget.take(64, USER_BYTES).unwrap();
    e.command(appearance(old.epoch, 2, Dark), credit, &pty)
        .unwrap();
    assert!(!e.dirty);
    // a takeover shows the new controller's appearance at once.
    let (send, recv) = oneshot::channel();
    e.attach(send, Light);
    let mut new = recv.await.unwrap().unwrap();
    let baseline = next_state(&mut new).await;
    assert_eq!(baseline.colors[0], default_color(Light, 10));
    // the earlier controller's change, however late, is not applied.
    let credit = e.budget.take(64, USER_BYTES).unwrap();
    e.command(appearance(old.epoch, 3, Dark), credit, &pty)
        .unwrap();
    assert_eq!(e.projection.appearance, Light);
    assert!(!e.dirty);
    feed(&mut e, b"\x1b]11;?\x07");
    assert!(
        String::from_utf8(queued(&e))
            .unwrap()
            .contains(&reply(default_color(Light, 11)))
    );
    assert_eq!(e.budget.0.load(Ordering::Acquire), queued(&e).len());
}
#[tokio::test]
async fn final_output_and_status_survive_a_short_lived_child_and_a_reattach() {
    let (handle, task) = spawn(
        std::env::temp_dir().to_string_lossy().into_owned(),
        "test".into(),
        size(),
        wire::Appearance::Dark,
        Some((
            "/bin/sh".into(),
            // the query's reply has no reader once the shell is gone; it
            // must not turn the clean status into a fault.
            vec!["-c".into(), "printf 'FINAL_MARKER\\033[6n'; exit 7".into()],
        )),
    )
    .unwrap();
    let mut attachment = handle.attach(wire::Appearance::Dark).await.unwrap();
    let mut found = false;
    let mut ended = false;
    while let Some(output) = tokio::time::timeout(Duration::from_secs(5), attachment.frames.recv())
        .await
        .unwrap()
    {
        match Frame::decode(&output.bytes).unwrap() {
            Frame::State(s) => {
                found |= s
                    .rows
                    .iter()
                    .flat_map(|r| &r.runs)
                    .any(|r| r.text.contains("FINAL_MARKER"));
            }
            Frame::Exit { code } => {
                assert_eq!(code, Some(7));
                ended = true;
                break;
            }
            Frame::Error(error) => panic!("{error}"),
        }
    }
    assert!(found && ended);
    drop(attachment);
    let mut again = handle.attach(wire::Appearance::Dark).await.unwrap();
    let output = again.frames.recv().await.unwrap();
    let Frame::State(s) = Frame::decode(&output.bytes).unwrap() else {
        panic!()
    };
    assert_eq!(s.base, 0);
    assert!(
        s.rows
            .iter()
            .flat_map(|r| &r.runs)
            .any(|r| r.text.contains("FINAL_MARKER"))
    );
    handle.close();
    task.join().unwrap();
}
#[test]
fn close_reaps_a_hup_and_term_ignoring_shell() {
    let mut pty = Pty::spawn(
        std::env::temp_dir().to_str().unwrap(),
        "test",
        size(),
        Some((
            "/bin/sh",
            &[
                "-c",
                "trap '' HUP TERM; printf READY; while :; do sleep 1; done",
            ],
        )),
    )
    .unwrap();
    let mut ready = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut buffer = [0; 128];
    while !ready.windows(5).any(|b| b == b"READY") {
        match pty.read(&mut buffer) {
            Ok(n) => ready.extend_from_slice(&buffer[..n]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::yield_now(),
            other => panic!("{other:?}"),
        }
        assert!(Instant::now() < deadline);
    }
    pty.cleanup();
    assert!(pty.exited().unwrap().is_some());
}
/// What a viewer holds, with the checks its replica makes before it takes
/// a state: the contract every state must meet, or the viewer asks for a
/// baseline again.
#[derive(Default)]
struct Replica {
    epoch: u64,
    revision: u64,
    history: VecDeque<u64>,
    live: Vec<u64>,
    rows: std::collections::HashSet<u64>,
}
impl Replica {
    fn apply(&mut self, state: &wire::State) {
        use std::collections::HashSet;
        let reset = state.base == 0;
        assert!(state.revision > state.base);
        assert!(
            reset || (self.revision == state.base && self.epoch == state.epoch),
            "a patch on {} of epoch {} reached a viewer at {} of epoch {}",
            state.base,
            state.epoch,
            self.revision,
            self.epoch
        );
        assert_eq!(state.live.len(), usize::from(state.size.rows));
        assert!(!reset || !state.colors.is_empty());
        let drop = if reset {
            self.history.len()
        } else {
            state.history_drop as usize
        };
        assert!(drop <= self.history.len(), "dropped more than is held");
        assert!(self.history.len() - drop + state.history_add.len() <= wire::MAX_ROWS);
        let kept: HashSet<_> = if reset {
            HashSet::new()
        } else {
            self.history.iter().skip(drop).copied().collect()
        };
        let additions: HashSet<_> = state.history_add.iter().copied().collect();
        let live: HashSet<_> = state.live.iter().copied().collect();
        assert_eq!(
            additions.len(),
            state.history_add.len(),
            "a row added twice"
        );
        assert_eq!(live.len(), state.live.len(), "a row shown twice");
        assert!(!additions.contains(&0) && !live.contains(&0));
        assert!(additions.is_disjoint(&kept) && additions.is_disjoint(&live));
        assert!(live.is_disjoint(&kept), "a visible row is also history");
        let changed: HashSet<_> = state.rows.iter().map(|row| row.id).collect();
        assert_eq!(changed.len(), state.rows.len(), "a row sent twice");
        for id in &changed {
            assert!(
                kept.contains(id) || live.contains(id) || additions.contains(id),
                "row {id} was sent but is nowhere on the viewer"
            );
        }
        if reset || self.epoch != state.epoch {
            self.rows.clear();
        }
        for id in additions.iter().chain(&live) {
            assert!(
                changed.contains(id) || self.rows.contains(id),
                "row {id} is named but was never sent"
            );
        }
        self.history.drain(..drop);
        self.history.extend(&state.history_add);
        self.live.clone_from(&state.live);
        self.rows.extend(changed);
        self.rows
            .retain(|id| kept.contains(id) || live.contains(id) || additions.contains(id));
        self.epoch = state.epoch;
        self.revision = state.revision;
    }
}
fn advance(e: &mut Engine, viewer: &mut Replica, baseline: bool, history: bool) -> wire::State {
    let state = e
        .projection
        .state(e.parser.screen(), e.size, 1, &e.title, baseline, history);
    viewer.apply(&state);
    state
}
#[test]
fn a_flood_defers_history_without_naming_a_row_the_viewer_lacks() {
    let mut e = engine();
    let mut viewer = Replica::default();
    feed(&mut e, b"first\r\nsecond\r\nthird\r\nfourth\r\n");
    let before = advance(&mut e, &mut viewer, false, false).history_add.len();
    assert!(before > 0, "ordinary scrolling is sent with its state");
    assert!(!e.projection.behind);
    for round in 0..3 {
        feed(&mut e, format!("flood-{round}\r\n").repeat(400).as_bytes());
        let state = advance(&mut e, &mut viewer, false, false);
        assert!(state.history_add.is_empty() && state.history_drop == 0);
        assert!(e.projection.behind);
        assert!(state.rows.len() <= usize::from(e.size.rows));
    }
    // the backlog follows in chunks, oldest first, however it is asked for.
    let mut added = 0;
    while e.projection.behind {
        let state = advance(&mut e, &mut viewer, false, true);
        assert!(state.history_add.len() <= HISTORY_CHUNK && state.history_drop == 0);
        assert!(state.rows.len() <= HISTORY_CHUNK + 1);
        added += state.history_add.len();
    }
    assert_eq!(added, 1200);
    feed(&mut e, b"after\r\n");
    let state = advance(&mut e, &mut viewer, false, false);
    assert_eq!(state.history_add.len(), 1);
    assert!(!e.projection.behind);
    // a baseline with a backlog carries the screen alone, then the rest.
    let state = advance(&mut e, &mut viewer, true, true);
    assert_eq!((state.base, state.history_add.len()), (0, 0));
    assert_eq!(state.rows.len(), usize::from(e.size.rows));
    let mut added = 0;
    while e.projection.behind {
        added += advance(&mut e, &mut viewer, false, true).history_add.len();
    }
    assert_eq!(added, before + 1201);
    assert_eq!(viewer.history.len(), before + 1201);
}
#[test]
fn every_state_meets_the_replica_through_floods_evictions_and_resets() {
    // the default history holds more rows than a viewer replicates; the
    // small one evicts by bytes, under the newest row the viewer holds.
    for (budget, seed) in [(1 << 20, 1u64), (1 << 20, 7), (4096, 3), (4096, 11)] {
        let mut e = engine();
        e.parser.set_history_bytes(budget);
        let mut viewer = Replica::default();
        let mut random = seed;
        let mut next = move |bound: u64| {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (random >> 33) % bound
        };
        let mut wide = false;
        for turn in 0..400 {
            match next(12) {
                0 => feed(&mut e, b"\x1b[3J"),
                1 => feed(&mut e, b"\x1b[?1049hfull screen"),
                2 => feed(&mut e, b"\x1b[?1049l"),
                3 => {
                    wide = !wide;
                    let (rows, cols) = if wide { (5, 30) } else { (3, 20) };
                    e.parser
                        .resize(fux_vt::Size::new(rows, cols).unwrap())
                        .unwrap();
                    e.size.rows = rows;
                    e.size.cols = cols;
                    e.projection.reset();
                }
                kind => {
                    let lines = [1, 2, 40, 300, 900, 6000][usize::try_from(kind % 6).unwrap()];
                    feed(&mut e, format!("turn {turn}\r\n").repeat(lines).as_bytes());
                }
            }
            advance(&mut e, &mut viewer, next(40) == 0, next(3) == 0);
        }
        while e.projection.behind {
            advance(&mut e, &mut viewer, false, true);
        }
        let screen = e.parser.screen();
        assert_eq!(
            viewer.history.len(),
            screen.history_len().min(wire::MAX_ROWS),
            "seed {seed}"
        );
        // what the viewer ends with is what a new viewer would be sent.
        let mut fresh = Replica::default();
        advance(&mut e, &mut fresh, true, true);
        while e.projection.behind {
            advance(&mut e, &mut fresh, false, true);
        }
        assert_eq!(fresh.history.len(), viewer.history.len(), "seed {seed}");
    }
}
#[tokio::test]
async fn sustained_output_is_held_to_the_frame_interval_but_an_echo_is_not() {
    let mut e = engine();
    let (send, recv) = oneshot::channel();
    e.attach(send, wire::Appearance::Dark);
    let mut attachment = recv.await.unwrap().unwrap();
    let mut states = 0;
    let start = Instant::now();
    // a viewer that keeps up, so only the frame interval holds states back.
    let take = |e: &mut Engine, attachment: &mut Attachment| {
        let mut taken = 0;
        while let Ok(output) = attachment.frames.try_recv() {
            if let Frame::State(state) = Frame::decode(&output.bytes).unwrap() {
                e.seen(state.revision);
                taken += 1;
            }
        }
        taken
    };
    for turn in 0..10_000 {
        feed(&mut e, format!("\rturn {turn}").as_bytes());
        e.publish(false);
        states += take(&mut e, &mut attachment);
    }
    // the loop may end on the turn that published, and a pause of a
    // frame lets the next one publish too: feed until one is held.
    for _ in 0..1_000 {
        feed(&mut e, b"\rowed");
        e.publish(false);
        states += take(&mut e, &mut attachment);
        if e.dirty {
            break;
        }
    }
    // the allowance of a quiet terminal, then one state per interval.
    let steady = start.elapsed().as_nanos() / FRAME.as_nanos();
    assert!(states >= 2, "{states}");
    assert!(
        states <= 1 + FRAME_BURST as usize + usize::try_from(steady).unwrap() + 1,
        "{states} states in {:?}",
        start.elapsed()
    );
    assert!(e.dirty && e.due().is_some(), "the last state is still owed");
    std::thread::sleep(FRAME * 2);
    feed(&mut e, b"\recho");
    e.publish(false);
    let output = attachment
        .frames
        .try_recv()
        .expect("a quiet terminal publishes at once");
    let Frame::State(state) = Frame::decode(&output.bytes).unwrap() else {
        panic!()
    };
    assert!(
        state
            .rows
            .iter()
            .flat_map(|r| &r.runs)
            .any(|r| r.text.contains("echo"))
    );
}
#[tokio::test]
async fn late_reports_shrink_the_window_and_nothing_is_sent_into_a_queue() {
    fn revision(output: &Output) -> u64 {
        match Frame::decode(&output.bytes).unwrap() {
            Frame::State(state) => state.revision,
            frame => panic!("{frame:?}"),
        }
    }
    let mut e = engine();
    let (send, recv) = oneshot::channel();
    e.attach(send, wire::Appearance::Dark);
    let mut attachment = recv.await.unwrap().unwrap();
    let baseline = revision(&attachment.frames.recv().await.unwrap());
    assert_eq!(e.window, None, "nothing is held back before a report");
    e.seen(baseline);
    assert_eq!(e.window, Some(WINDOW + 1), "an on-time report widens it");
    let mut flight = Vec::new();
    for turn in 0..10 {
        feed(&mut e, format!("\r{turn}").as_bytes());
        e.publish(true);
        while let Ok(output) = attachment.frames.try_recv() {
            flight.push(revision(&output));
        }
    }
    assert_eq!(
        flight.len(),
        WINDOW + 1,
        "the window bounds what is in flight"
    );
    assert!(
        e.dirty && e.due().is_none(),
        "the newest screen waits for a report"
    );
    // far later than the round trip the baseline measured, however long
    // a busy machine made that: states queue.
    let least = e.round_trip.least().unwrap();
    std::thread::sleep(least * 2 + FRAME * 2 + Duration::from_millis(20));
    e.seen(flight[0]);
    assert_eq!(e.window, Some(WINDOW));
    e.publish(true);
    assert!(
        attachment.frames.try_recv().is_err(),
        "two are still unseen"
    );
    // the rest of that queue is one signal, not one each.
    e.seen(flight[WINDOW]);
    assert_eq!(e.window, Some(WINDOW));
    e.publish(true);
    let output = attachment.frames.try_recv().expect("room for the newest");
    let Frame::State(state) = Frame::decode(&output.bytes).unwrap() else {
        panic!()
    };
    assert!(
        state
            .rows
            .iter()
            .flat_map(|r| &r.runs)
            .any(|r| r.text.starts_with('9'))
    );
}
#[test]
fn real_pty_partial_writes_are_bounded_and_keep_all_admission_credit() {
    let mut pty = Pty::spawn(
        std::env::temp_dir().to_str().unwrap(),
        "test",
        size(),
        Some(("/bin/sleep", &["60"])),
    )
    .unwrap();
    let mut e = engine();
    let credit = e.budget.take(100_000, USER_BYTES).unwrap();
    e.queue.push_back(Pending {
        bytes: vec![b'x'; 100_000],
        offset: 0,
        _credit: credit,
        attachment: Some(1),
    });
    e.write(&mut pty).unwrap();
    let pending = e.queue.front().unwrap();
    assert!(pending.offset > 0 && pending.offset <= READ_BYTES);
    assert_eq!(e.budget.0.load(Ordering::Acquire), 100_000);
    e.queue.clear();
    assert_eq!(e.budget.0.load(Ordering::Acquire), 0);
}
#[test]
fn palette_and_reverse_changes_do_not_resend_unchanged_history() {
    let mut e = engine();
    feed(&mut e, b"stable\r\nline\r\nmore\r\n");
    let first = state(&mut e, true);
    feed(&mut e, b"\x1b]10;#ff0011\x07\x1b]4;1;#123456\x07\x1b[?5h");
    let next = state(&mut e, false);
    assert_eq!(next.base, first.revision);
    assert_eq!(next.rows, [] as [wire::Row; 0]);
    assert_eq!(next.history_add, [] as [u64; 0]);
    assert!(next.reverse);
    assert_eq!(next.colors[0], 0x00ff_0011);
    assert_eq!(next.colors[4], 0x0012_3456);
}
#[test]
fn cancelled_attachment_does_not_fence_a_healthy_controller() {
    let mut e = engine();
    let (send, recv) = oneshot::channel();
    drop(recv);
    e.attach(send, wire::Appearance::Dark);
    assert_eq!(e.attachment, 0);
    assert!(e.viewer.is_none());
}
#[tokio::test]
async fn a_viewer_with_two_states_outstanding_gets_the_newest_when_it_has_room() {
    let mut e = engine();
    let (send, recv) = oneshot::channel();
    e.attach(send, wire::Appearance::Dark);
    let mut attachment = recv.await.unwrap().unwrap();
    // Keep the baseline in flight, so channel capacity alone cannot count it.
    let initial = attachment.frames.recv().await.unwrap();
    for _ in 0..100 {
        feed(&mut e, b"x");
        e.publish(true);
    }
    assert!(
        attachment.frames.len() <= 1,
        "more than two outstanding states"
    );
    feed(&mut e, b"\rQUIET_FINAL");
    e.publish(true);
    drop(initial);
    let mut last_revision = 0;
    while let Ok(output) = attachment.frames.try_recv() {
        if let Frame::State(state) = Frame::decode(&output.bytes).unwrap() {
            last_revision = state.revision;
        }
    }
    e.publish(true);
    let output = attachment.frames.try_recv().unwrap();
    let Frame::State(state) = Frame::decode(&output.bytes).unwrap() else {
        panic!()
    };
    assert_eq!(state.base, last_revision);
    assert!(
        state
            .rows
            .iter()
            .flat_map(|r| &r.runs)
            .any(|r| r.text.contains("QUIET_FINAL"))
    );
}
#[tokio::test]
async fn takeover_completes_only_partially_started_front_paste() {
    let mut e = engine();
    let (send, recv) = oneshot::channel();
    e.attach(send, wire::Appearance::Dark);
    let _old = recv.await.unwrap().unwrap();
    for (bytes, offset, attachment) in [
        (b"\x1b[200~old\x1b[201~".to_vec(), 8, Some(1)),
        (b"DISCARD".to_vec(), 0, Some(1)),
        (b"REPLY".to_vec(), 0, None),
    ] {
        let credit = e.budget.take(bytes.len(), USER_BYTES).unwrap();
        e.queue.push_back(Pending {
            bytes,
            offset,
            _credit: credit,
            attachment,
        });
    }
    let (send, recv) = oneshot::channel();
    e.attach(send, wire::Appearance::Dark);
    let new = recv.await.unwrap().unwrap();
    assert_eq!(queued(&e), b"d\x1b[201~REPLY");
    let root = tempfile::tempdir().unwrap();
    let pty = Pty::spawn(
        root.path().to_str().unwrap(),
        "test",
        size(),
        Some(("/bin/sh", &["-c", "sleep 60"])),
    )
    .unwrap();
    let credit = e.budget.take(64, USER_BYTES).unwrap();
    e.command(
        Command {
            attachment: new.epoch,
            sequence: 1,
            input: Input::Text("NEW".into()),
        },
        credit,
        &pty,
    )
    .unwrap();
    assert_eq!(queued(&e), b"d\x1b[201~REPLYNEW");
}
#[tokio::test]
async fn initial_resize_is_noop_and_metrics_preserve_identity() {
    let mut e = engine();
    let root = tempfile::tempdir().unwrap();
    let pty = Pty::spawn(
        root.path().to_str().unwrap(),
        "test",
        size(),
        Some(("/bin/sh", &["-c", "sleep 60"])),
    )
    .unwrap();
    let (send, recv) = oneshot::channel();
    e.attach(send, wire::Appearance::Dark);
    let mut attachment = recv.await.unwrap().unwrap();
    let initial = attachment.frames.recv().await.unwrap();
    let Frame::State(first) = Frame::decode(&initial.bytes).unwrap() else {
        panic!()
    };
    drop(initial);
    let credit = e.budget.take(64, USER_BYTES).unwrap();
    e.command(
        Command {
            attachment: attachment.epoch,
            sequence: 1,
            input: Input::Resize(size()),
        },
        credit,
        &pty,
    )
    .unwrap();
    assert!(!e.dirty, "unchanged resize scheduled duplicate baseline");
    let mut metrics = size();
    metrics.cell_width += 1;
    let credit = e.budget.take(64, USER_BYTES).unwrap();
    e.command(
        Command {
            attachment: attachment.epoch,
            sequence: 2,
            input: Input::Resize(metrics),
        },
        credit,
        &pty,
    )
    .unwrap();
    let next = state(&mut e, false);
    assert_eq!(next.epoch, first.epoch);
    assert_eq!(next.base, first.revision);
    assert_eq!(next.live, first.live);
    assert_eq!(next.rows, [] as [wire::Row; 0]);
    feed(&mut e, b"\x1b[16t");
    assert_eq!(queued(&e), b"\x1b[6;16;9t");
    e.queue.clear();
    let credit = e.budget.take(64, USER_BYTES).unwrap();
    e.command(
        Command {
            attachment: attachment.epoch,
            sequence: 3,
            input: Input::Resize(wire::Size {
                cell_width: 0,
                cell_height: 0,
                ..metrics
            }),
        },
        credit,
        &pty,
    )
    .unwrap();
    feed(&mut e, b"\x1b[16t");
    assert!(
        queued(&e).is_empty(),
        "unknown metrics must not report stale pixel size"
    );
}
#[test]
fn wide_spacer_cache_tracks_next_row_and_history_boundary() {
    for history in [false, true] {
        let mut e = engine();
        e.parser.resize(fux_vt::Size::new(3, 4).unwrap()).unwrap();
        e.size.cols = 4;
        feed(&mut e, "abc界".as_bytes());
        if history {
            feed(&mut e, b"\x1b[3;1H\n");
        }
        let first = state(&mut e, true);
        let id = if history {
            first.history_add[0]
        } else {
            first.live[0]
        };
        assert!(first.rows.iter().find(|r| r.id == id).unwrap().spacer);
        feed(
            &mut e,
            if history {
                b"\x1b[1;1Hx"
            } else {
                b"\x1b[2;1Hx"
            },
        );
        let row = e.parser.screen().rows().next().unwrap();
        assert!(!row.ends_in_spacer());
        let next = state(&mut e, false);
        assert!(
            next.rows.iter().any(|r| r.id == id && !r.spacer),
            "stale spacer at history={history}"
        );
    }
}

#[tokio::test]
async fn an_idle_attachment_answers_a_ping_so_a_viewer_can_tell_it_from_a_dead_path() {
    use futures_util::{SinkExt as _, StreamExt as _};
    use tokio_tungstenite::{
        WebSocketStream,
        tungstenite::{Message, protocol::Role},
    };
    let (wake, _reader) = UnixStream::pair().unwrap();
    let (commands, _requests) = mpsc::sync_channel(1);
    let handle = Arc::new(Handle {
        commands,
        wake,
        budget: Arc::default(),
        closed: AtomicBool::new(false),
        exited: AtomicBool::new(false),
        seen: std::sync::atomic::AtomicU64::new(0),
    });
    // an attachment with no output to send: only the ping moves it.
    let (_sender, frames) = channel::channel(2);
    let (server, client) = tokio::io::duplex(8192);
    let ws = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
    let task = tokio::spawn(super::super::connection(
        ws,
        handle,
        Attachment { epoch: 1, frames },
        super::super::Deflate::new(false),
    ));
    let mut client = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
    client
        .send(Message::Ping(b"alive".to_vec().into()))
        .await
        .unwrap();
    let answer = tokio::time::timeout(Duration::from_secs(5), client.next())
        .await
        .expect("an idle attachment must answer")
        .unwrap()
        .unwrap();
    assert_eq!(answer, Message::Pong(b"alive".to_vec().into()));
    drop(client);
    task.await.unwrap();
}
#[tokio::test]
async fn input_admission_refusal_is_explicit_and_final_for_viewer_only() {
    use futures_util::{SinkExt as _, StreamExt as _};
    use tokio_tungstenite::{
        WebSocketStream,
        tungstenite::{Message, protocol::Role},
    };
    for full_commands in [false, true] {
        let (wake, _reader) = UnixStream::pair().unwrap();
        let (commands, _requests) = mpsc::sync_channel(1);
        let handle = Arc::new(Handle {
            commands,
            wake,
            budget: Arc::default(),
            closed: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            seen: std::sync::atomic::AtomicU64::new(0),
        });
        let _credit = if full_commands {
            let (send, _recv) = oneshot::channel();
            handle
                .commands
                .try_send(Request::Attach(send, wire::Appearance::Dark))
                .unwrap();
            None
        } else {
            Some(handle.budget.take(USER_BYTES, USER_BYTES).unwrap())
        };
        let (_sender, frames) = channel::channel(2);
        let (server, client) = tokio::io::duplex(8192);
        let ws = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
        let task = tokio::spawn(super::super::connection(
            ws,
            handle.clone(),
            Attachment { epoch: 1, frames },
            super::super::Deflate::new(false),
        ));
        let mut client = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        client
            .send(Message::Binary(
                Command {
                    attachment: 1,
                    sequence: 1,
                    input: Input::Text("x".into()),
                }
                .encode()
                .unwrap()
                .into(),
            ))
            .await
            .unwrap();
        let message = client.next().await.unwrap().unwrap();
        let Message::Binary(bytes) = message else {
            panic!()
        };
        let Frame::Error(reason) = Frame::decode(&bytes).unwrap() else {
            panic!()
        };
        assert!(reason.contains("not admitted"), "{reason}");
        task.await.unwrap();
        assert!(!handle.closed.load(Ordering::Acquire));
    }
}
#[tokio::test]
async fn invalid_resize_and_expansion_refuse_without_mutating_or_killing() {
    let root = tempfile::tempdir().unwrap();
    let mut pty = Pty::spawn(
        root.path().to_str().unwrap(),
        "test",
        size(),
        Some(("/bin/sh", &["-c", "sleep 60"])),
    )
    .unwrap();
    let mut e = engine();
    for input in [
        Input::Resize(wire::Size { cols: 0, ..size() }),
        Input::Text("beyond credit".into()),
    ] {
        let (send, recv) = oneshot::channel();
        e.attach(send, wire::Appearance::Dark);
        let mut attachment = recv.await.unwrap().unwrap();
        drop(attachment.frames.recv().await.unwrap());
        let credit = e.budget.take(1, USER_BYTES).unwrap();
        e.command(
            Command {
                attachment: attachment.epoch,
                sequence: 1,
                input,
            },
            credit,
            &pty,
        )
        .unwrap();
        let output = attachment.frames.recv().await.unwrap();
        assert!(matches!(
            Frame::decode(&output.bytes).unwrap(),
            Frame::Error(_)
        ));
        assert_eq!(e.size, size());
        assert!(e.queue.is_empty());
        assert!(pty.exited().unwrap().is_none());
        assert!(e.fault.is_none());
    }
}

#[tokio::test]
async fn sequence_violation_detaches_but_real_shell_reattaches() {
    let root = tempfile::tempdir().unwrap();
    let (handle, task) = spawn(
        root.path().to_string_lossy().into_owned(),
        "test".into(),
        size(),
        wire::Appearance::Dark,
        Some((
            "/bin/sh".into(),
            vec![
                "-c".into(),
                "stty -echo; while IFS= read -r line; do printf '%s\\r\\n' \"$line\"; done".into(),
            ],
        )),
    )
    .unwrap();
    let mut old = handle.attach(wire::Appearance::Dark).await.unwrap();
    handle
        .input(Command {
            attachment: old.epoch,
            sequence: 2,
            input: Input::Text(String::new()),
        })
        .unwrap();
    handle
        .input(Command {
            attachment: old.epoch,
            sequence: 1,
            input: Input::Text("BAD\n".into()),
        })
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let output = old.frames.recv().await.unwrap();
            if let Frame::Error(reason) = Frame::decode(&output.bytes).unwrap() {
                assert!(reason.contains("not admitted"));
                break;
            }
        }
    })
    .await
    .unwrap();
    let mut new = handle.attach(wire::Appearance::Dark).await.unwrap();
    handle
        .input(Command {
            attachment: new.epoch,
            sequence: 1,
            input: Input::Text("STILL_LIVE\n".into()),
        })
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let output = new.frames.recv().await.unwrap();
            if let Frame::State(state) = Frame::decode(&output.bytes).unwrap()
                && state
                    .rows
                    .iter()
                    .flat_map(|r| &r.runs)
                    .any(|r| r.text.contains("STILL_LIVE"))
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(!handle.exited.load(Ordering::Acquire));
    handle.close();
    task.join().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refusal_completes_close_handshake_with_unread_burst() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{Message, protocol::frame::coding::CloseCode};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let root = tempfile::tempdir().unwrap();
    let (handle, task) = spawn(
        root.path().to_string_lossy().into_owned(),
        "test".into(),
        size(),
        wire::Appearance::Dark,
        Some(("/bin/sleep".into(), vec!["60".into()])),
    )
    .unwrap();
    let _credit = handle.budget.take(USER_BYTES, USER_BYTES).unwrap();
    let server_handle = handle.clone();
    let mut server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let ws = tokio_tungstenite::accept_async(socket).await.unwrap();
        let attachment = server_handle.attach(wire::Appearance::Dark).await.unwrap();
        super::super::connection(
            ws,
            server_handle,
            attachment,
            super::super::Deflate::new(false),
        )
        .await;
    });
    let observed = tokio::time::timeout(Duration::from_secs(5), async {
        let (mut ws, _) = tokio_tungstenite::connect_async(url)
            .await
            .map_err(|error| error.to_string())?;
        let epoch = loop {
            let message = ws
                .next()
                .await
                .ok_or("missing baseline")?
                .map_err(|error| error.to_string())?;
            if let Message::Binary(bytes) = message
                && let Frame::State(state) =
                    Frame::decode(&bytes).map_err(|error| error.to_string())?
            {
                break state.attachment;
            }
        };
        for sequence in 1..=3 {
            let bytes = Command {
                attachment: epoch,
                sequence,
                input: Input::Paste("x".repeat(32 << 10)),
            }
            .encode()
            .map_err(|error| error.to_string())?;
            ws.send(Message::Binary(bytes.into()))
                .await
                .map_err(|error| error.to_string())?;
        }
        let mut refused = false;
        while let Some(message) = ws.next().await {
            match message.map_err(|error| error.to_string())? {
                Message::Binary(bytes) => {
                    if let Frame::Error(reason) =
                        Frame::decode(&bytes).map_err(|error| error.to_string())?
                    {
                        refused = reason.contains("not admitted");
                    }
                }
                Message::Close(close) => {
                    ws.flush().await.map_err(|error| error.to_string())?;
                    return Ok::<_, String>(
                        refused && close.is_some_and(|frame| frame.code == CloseCode::Policy),
                    );
                }
                _ => {}
            }
        }
        Ok(false)
    })
    .await;
    let server_result = tokio::time::timeout(Duration::from_secs(3), &mut server).await;
    let timed_out = server_result.is_err();
    let server_ok = matches!(server_result, Ok(Ok(())));
    if timed_out {
        server.abort();
        let _ = server.await;
    }
    let shell_alive = !handle.exited.load(Ordering::Acquire);
    handle.close();
    task.join().unwrap();
    assert!(matches!(observed, Ok(Ok(true))), "{observed:?}");
    assert!(server_ok, "refusal close/drain did not finish");
    assert!(shell_alive, "viewer refusal terminated the shell");
}

#[test]
fn close_kills_owned_ignoring_foreground_job_in_separate_group() {
    use nix::{
        sys::signal::{Signal, killpg},
        unistd::Pid,
    };
    struct GroupGuard(Option<Pid>);
    impl Drop for GroupGuard {
        fn drop(&mut self) {
            if let Some(group) = self.0 {
                let _ = killpg(group, Signal::SIGKILL);
            }
        }
    }
    fn read_marker(pty: &mut Pty, marker: &str) -> Vec<u8> {
        let mut output = Vec::new();
        let mut buffer = [0; 1024];
        let deadline = Instant::now() + Duration::from_secs(5);
        while !String::from_utf8_lossy(&output)
            .lines()
            .any(|line| line == marker)
        {
            match pty.read(&mut buffer) {
                Ok(n) => output.extend_from_slice(&buffer[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                other => panic!("{other:?}"),
            }
            assert!(
                Instant::now() < deadline,
                "fixture did not reach {marker}: {}",
                String::from_utf8_lossy(&output)
            );
        }
        output
    }
    let root = tempfile::tempdir().unwrap();
    let mut pty = Pty::spawn(root.path().to_str().unwrap(), "test", size(), Some(("/bin/sh", &["-c",
        r#"printf 'SHELL_PID:%s\n' "$$"; set -m; /bin/sh -c 'printf "\nJOB_READY\n"; IFS= read -r go; trap "" HUP TERM; printf "\nIGNORING_READY\n"; while :; do sleep 1; done' & fg %1"#
    ]))).unwrap();
    // until the guard is installed, the job has default HUP/TERM handling.
    let output = read_marker(&mut pty, "JOB_READY");
    let text = String::from_utf8_lossy(&output);
    let shell_pid = text
        .lines()
        .find_map(|line| line.strip_prefix("SHELL_PID:"))
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    // the job prints from the background; the shell's `fg` hands it
    // the terminal only after, so wait for the foreground to move.
    let deadline = Instant::now() + Duration::from_secs(5);
    let foreground = loop {
        let group = nix::unistd::tcgetpgrp(pty.master.as_fd()).unwrap();
        if group.as_raw() != shell_pid {
            break group;
        }
        assert!(Instant::now() < deadline, "fg never took the terminal");
        std::thread::sleep(Duration::from_millis(1));
    };
    let mut guard = GroupGuard(Some(foreground));
    println!("owned fixture shell pgid={shell_pid}, foreground pgid={foreground}");
    assert!(killpg(foreground, None).is_ok());
    assert_eq!(pty.write(b"go\n").unwrap(), 3);
    read_marker(&mut pty, "IGNORING_READY");
    pty.cleanup();
    // a killed member not yet reaped answers EPERM on macOS; only ESRCH
    // says the group is gone.
    let gone = Err(nix::errno::Errno::ESRCH);
    let deadline = Instant::now() + Duration::from_secs(5);
    while killpg(foreground, None) != gone && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(killpg(foreground, None), gone);
    guard.0 = None;
    drop(guard);
}

#[test]
fn dim_text_recedes_and_hidden_text_takes_the_color_behind_it() {
    const GRAY: u32 = wire::INDEX + 244;
    const RED: u32 = wire::INDEX + 1;
    const BLUE: u32 = wire::INDEX + 4;
    for (style, fg, bg) in [
        ("2", GRAY, 1),
        ("2;37", GRAY, 1),
        ("2;97", GRAY, 1),
        // a color stays the color the program chose
        ("2;31", RED, 1),
        ("2;38;2;1;2;3", wire::RGB | 0x0001_0203, 1),
        ("2;22", 0, 1),
        ("8", 1, 1),
        ("8;31;44", BLUE, BLUE),
        // in reverse, the color behind the text is its foreground
        ("7;8;31;44", RED, RED),
        ("8;28;31;44", RED, BLUE),
    ] {
        let mut e = engine();
        feed(&mut e, format!("\x1b[{style}mtext").as_bytes());
        let run = state(&mut e, true).rows[0].runs[0].clone();
        assert_eq!((run.fg, run.bg), (fg, bg), "{style}");
        assert!(run.text.starts_with("text"), "{style}: it still copies");
    }
}
#[test]
fn projection_preserves_explicit_space_without_implicit_padding() {
    let mut e = engine();
    feed(&mut e, b"foo ");
    let source = e.parser.screen().rows().next().unwrap();
    assert_eq!(
        source.stored_len(),
        20,
        "fixture must exercise a full-width padded live row"
    );
    assert_eq!(source.cell(3).unwrap().contents(), " ");
    assert_eq!(source.cell(4).unwrap().contents(), "");
    let update = state(&mut e, true);
    let row = update
        .rows
        .iter()
        .find(|row| row.id == update.live[0])
        .unwrap();
    assert_eq!(row.width, 20);
    assert_eq!(row.runs.last().map(|run| run.x + run.width), Some(20));
    assert_eq!(row.copy_width, 4);
    assert_eq!(
        row.runs.iter().map(|r| r.text.as_str()).collect::<String>(),
        format!("foo {}", " ".repeat(16))
    );
    feed(&mut e, b"\r\nnext\r\nlast\r\n");
    let history = state(&mut e, true);
    let first = history
        .rows
        .iter()
        .find(|row| row.id == history.history_add[0])
        .unwrap();
    assert_eq!(
        first.copy_width, 4,
        "history must retain the explicit trailing space too"
    );
    assert!(Frame::decode(&Frame::State(history).encode().unwrap()).is_ok());
}
