//! Cases for `ev-view perf` on the window's sidebar: 300 sessions on
//! three machines, folded or with ancestry branches open, a
//! hover card.

use ev_gui::{App, AppContext as _, WindowHandle, px};

use super::card::Card;
use super::fixture::{PROJECTS, at, machines, machines_with};
use super::listing::entries;
use super::{Root, Seen};
use crate::bench::{self, Case, Sample, Timer};
use crate::feed::MachineSessions;
use crate::placement;

pub const CASES: &[Case] = &[
    // a frame after the root changed, which draws the sidebar again.
    Case::new("sidebar.folded", 6_000, |cx| changes(cx, false)),
    // some 600 rows in both sections, of which the list draws those in
    // view: about 1 ms.
    Case::new("sidebar.open", 4_000, |cx| changes(cx, true)),
    Case::new("sidebar.card", 4_000, card),
    Case::new("sidebar.plan", 4_000, |cx| card_for(cx, 3)),
    // the open sidebar over 1000 sessions: each frame lays its rows out
    // again from the listing.
    Case::new("sidebar.thousand", 4_000, thousand),
    // the same over 2000 sessions created in another order than they
    // were last active in: each frame sorts them by creation.
    Case::new("sidebar.two_thousand", 6_000, two_thousand),
    // the open sidebar over 300 sessions in branches, every one unfolded:
    // a live chain 100 deep, then fans of subagents and forks under it.
    Case::new("sidebar.ancestry", 6_000, ancestry),
    // two_thousand with about 30% of the sessions in branches.
    Case::new(
        "sidebar.ancestry_two_thousand",
        6_000,
        ancestry_two_thousand,
    ),
    Case::new("sidebar.first_frame", 80_000, first_frame),
    // tens of thousands of sessions, a third of them subagents or forks
    // of others, every project and archive open: a frame after the root
    // changed (as hovering a row does), and a 5 s listing in which 64
    // sessions changed.
    Case::new("scale.10k.frame", 16_667, |cx| scale_frames(cx, 10_000)),
    Case::new("scale.10k.listing", 16_667, |cx| {
        scale_listing(cx, 10_000, true)
    }),
    Case::new("scale.50k.frame", 16_667, |cx| scale_frames(cx, 50_000)),
    Case::new("scale.50k.listing", 16_667, |cx| {
        scale_listing(cx, 50_000, true)
    }),
    // the same with every branch folded, as a reader who unfolds a few
    // keeps them.
    Case::new("scale.50k.folded_listing", 16_667, |cx| {
        scale_listing(cx, 50_000, false)
    }),
    // the 50k root frame with 12 tabs open: the tab strip names and
    // marks each tab from the listing.
    Case::new("scale.50k.tabs", 16_667, scale_tabs),
    // opening sessions over tens of thousands in the open sidebar.
    Case::new("scale.10k.switch", 50_000, |cx| {
        let root = root_with(cx, scale_machines(10_000), true);
        switch_in(cx, &root)
    }),
    Case::new("scale.50k.switch", 50_000, |cx| {
        let root = root_with(cx, scale_machines(50_000), true);
        switch_in(cx, &root)
    }),
    // a frame after the reader saw an unread session among 50k, as
    // opening one in an active window marks it.
    Case::new("scale.50k.seen", 16_667, scale_seen),
    // a listing of idle machines: the same sessions heard again.
    Case::new("scale.50k.relisting", 16_667, scale_relisting),
    // stress: 16 windows, each over a session of some 800 events, with
    // an answer streaming into the first; each frame applies a delta and
    // draws every window, as a change that every window shows would.
    Case::new("stress.windows_stream", 16_667, windows_stream),
    // the same 16 windows drawn again with nothing changed: what a frame
    // costs when every view could be reused.
    Case::new("stress.windows_idle", 16_667, windows_idle),
    // an answer streaming at the end of a session of some 100k events.
    Case::new("stress.huge_stream", 12_000, huge_stream),
    // scrolling up from the end of that session.
    Case::new("stress.huge_scroll", 8_333, huge_scroll),
    // 64 sessions streaming at once, over 2000 in the open sidebar: each
    // frame takes a listing in which those 64 changed, applies a delta
    // to each of their views, and draws the window.
    Case::new("stress.sessions_stream", 16_667, sessions_stream),
    // the 5 s listing over 2000 sessions with the long session open, 64
    // of them running and a new one every minute (12 listings): the
    // window draws what changed, which is the sidebar, not the transcript.
    Case::new("listing.tick", 16_667, listing_tick),
    Case::new("sidebar.scroll", 4_000, scroll),
    // scrolling the long session in the whole window, sidebar open: a
    // frame draws what the scroll changed, as the app does.
    Case::new("window.scroll", 8_333, window_scroll),
    // switching sessions from the open sidebar: the sidebar, the
    // inspector and the transcript of the session replayed so far.
    Case::new("window.switch", 50_000, switch),
    // cycling through 12 open tabs over 2000 sessions, as Cmd-Shift-] does:
    // each draws the tab strip and a session view drawn before.
    Case::new("window.tabs", 50_000, tabs),
    // retained live transcripts in peer columns, drawn through the real root.
    Case::new("workbench.two_peers", 16_667, |cx| peer_scroll(cx, 2)),
    Case::new("workbench.three_peers", 16_667, |cx| peer_scroll(cx, 3)),
    // focus changes the one inspector, not the mounted transcript owners.
    Case::new("workbench.focus", 16_667, workbench_focus),
    Case::new("workbench.resize", 16_667, workbench_resize),
    Case::new("workbench.companion", 16_667, companion_scroll),
    // a terminal tab in the real root, where its frame also pays for the
    // window around it: one echoed character a frame.
    Case::new("workbench.terminal", 8_333, workbench_terminal),
    // actual pointer movement after the drag threshold, over retained peers.
    // refresh is a same-binary mechanism control, not a historical revision.
    Case::new("workbench.tab_drag.dirty", 8_333, |cx| {
        tab_drag(cx, false, false)
    }),
    Case::new("workbench.tab_drag.refresh", 8_333, |cx| {
        tab_drag(cx, true, false)
    }),
    Case::new("workbench.tab_drag.crossing.dirty", 8_333, |cx| {
        tab_drag(cx, false, true)
    }),
    Case::new("workbench.tab_drag.crossing.refresh", 8_333, |cx| {
        tab_drag(cx, true, true)
    }),
    // Cmd-K over 2000 sessions: the frame that opens the palette, and
    // then keys typed into its query, each filtering every item.
    Case::new("palette.open", 16_667, palette_open),
    Case::new("palette.type", 8_333, palette_type),
    // dragging the inspector's edge over the long session: each frame
    // lays the transcript out at a new width.
    Case::new("window.resize", 8_333, window_resize),
    // the same drag beside 4 large answers: an answer in view is laid
    // out whole at each new width (the live window, resized beside a
    // 300 KB answer, drew 10 frames a second).
    Case::new("window.resize_answers", 16_667, window_resize_answers),
    // the same beside one 300 KB answer of prose, code, tables and
    // diagrams: 10 frames a second live before answers laid out at
    // estimated heights while the width moves.
    Case::new("window.resize_300k", 16_667, window_resize_300k),
    // keys typed in the box below 4 large answers, in the whole window:
    // the transcript above the box stays as it was drawn.
    Case::new("window.type", 8_333, window_type),
    // frames of an overlay rendered off the screen beside an open session,
    // for the GPU's time on the whole window: sidebar, transcript and
    // inspector over the ground.
    Case::new("render.window", 3_000, render_window),
    // dragging the sidebar's edge, every project open, beside the long
    // session: both lay out again at their new widths.
    Case::new("sidebar.resize", 8_333, sidebar_resize),
    // where every project's new session runs, from one listing: once per
    // listing, every few seconds, never on a click.
    Case::new("placement.all", 2_000, place_all),
    // a toast that comes and goes over the open sidebar: it redraws the
    // root and the toasts, and reuses the sidebar and the session view.
    Case::new("notify.toast", 3_000, toast),
    Case::new("notify.question.maximum", 3_000, maximum_question),
    Case::new("sidebar.question.context", 4_000, question_context),
    // the notification center over 120 notifications, opening and
    // closing: a long list draws only the cards in view.
    Case::new("notify.center", 3_000, center),
    // a notification that arrives: the inbox applies it, and the bell,
    // the toasts, and the center (closed) redraw.
    Case::new("notify.arrive", 3_000, arrive),
    // window-local feedback (Cmd-J with nothing waiting, a refused
    // deletion) over 120 notifications and a full local history.
    Case::new("notify.report", 3_000, report),
];

const FRAMES: usize = 60;
const SCROLL_FRAMES: usize = 100;
const SCROLL_STEP: f32 = 40.;

/// Open every ancestry branch in the synthetic activity feed.
fn unfold(root: &mut Root) {
    if let Ok(machines) = &root.machines {
        root.unfolded = entries(machines)
            .into_iter()
            .map(|(m, s)| (m.to_string(), s.id.clone()))
            .collect();
    }
}

fn open(cx: &mut App, unfolded: bool) -> WindowHandle<Root> {
    let root = root(cx, unfolded);
    bench::window(cx, |_, _| root)
}

fn root(cx: &mut App, unfolded: bool) -> ev_gui::Entity<Root> {
    root_with(cx, machines(), unfolded)
}

fn root_with(cx: &mut App, machines: Vec<MachineSessions>, unfolded: bool) -> ev_gui::Entity<Root> {
    let (tx, rx) = async_channel::bounded(1);
    // the feed stays open while the window lives.
    std::mem::forget(tx);
    cx.new(|cx| {
        // half the finished turns ended before the record started.
        let mut root = Root::with_feed(rx, Seen::new(at(150)), cx);
        root.machines = Ok(hosted(machines));
        root.place_projects();
        if unfolded {
            unfold(&mut root);
        }
        root
    })
}

/// The machines with host facts: loads, memory, and a checkout of every
/// project, as servers that scan their directory report.
fn hosted(mut machines: Vec<MachineSessions>) -> Vec<MachineSessions> {
    for (i, m) in machines.iter_mut().enumerate() {
        let checkouts = (0..PROJECTS)
            .map(|p| ev_client::Checkout {
                dir: format!("/home/x/dev/project-{p}"),
                repo: format!("github.com/x/project-{p}"),
            })
            .collect();
        m.server.host = Some(ev_client::Host {
            cpus: 8,
            load1: f64::from(u32::try_from(i).unwrap_or(0)),
            mem_total: 16 << 30,
            mem_available: 8 << 30,
            checkouts: Some(checkouts),
            ..ev_client::Host::default()
        });
    }
    machines
}

/// Frames that each follow a change of the root.
fn frames(
    cx: &mut App,
    window: WindowHandle<Root>,
    mut change: impl FnMut(&mut Root, usize),
) -> Vec<Sample> {
    bench::draw(cx, window);
    let frames = (0..FRAMES)
        .map(|i| {
            window
                .update(cx, |root, _, cx| {
                    change(root, i);
                    cx.notify();
                })
                .unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

fn changes(cx: &mut App, unfolded: bool) -> Vec<Sample> {
    let window = open(cx, unfolded);
    frames(cx, window, |_, _| {})
}

fn thousand(cx: &mut App) -> Vec<Sample> {
    let root = root_with(cx, machines_with(1000), true);
    let window = bench::window(cx, |_, _| root);
    frames(cx, window, |_, _| {})
}

/// 2000 sessions on three machines, created in an order unrelated to
/// their last activity, as the sidebar sorts them.
fn two_thousand_machines() -> Vec<MachineSessions> {
    let mut machines = machines_with(2000);
    for m in &mut machines {
        for s in m.sessions_mut().unwrap() {
            let i = i64::from_str_radix(&s.id, 16).unwrap_or(0);
            s.created = Some(at((i * 7919) % 2000 + 1));
        }
    }
    machines
}

fn two_thousand(cx: &mut App) -> Vec<Sample> {
    let root = root_with(cx, two_thousand_machines(), true);
    let window = bench::window(cx, |_, _| root);
    frames(cx, window, |_, _| {})
}

fn ancestry(cx: &mut App) -> Vec<Sample> {
    let mut sessions: Vec<_> = (0..super::fixture::SESSIONS)
        .map(super::fixture::session)
        .collect();
    for i in 1..sessions.len() {
        // an archived link would start a new tree: the chain stays live.
        if i < 100 && sessions[i].status == ev_client::SESSION_CLOSED {
            sessions[i].status = "idle".into();
        }
        let origin = sessions[if i < 100 { i - 1 } else { i % 100 }].id.clone();
        link(&mut sessions[i], origin, i % 5 == 0);
    }
    let root = root_with(cx, super::fixture::listing(sessions.into_iter()), true);
    let window = bench::window(cx, |_, _| root);
    frames(cx, window, |_, _| {})
}

fn ancestry_two_thousand(cx: &mut App) -> Vec<Sample> {
    let mut machines = two_thousand_machines();
    for m in &mut machines {
        let machine = m.server.machine.clone();
        let sessions = m.sessions_mut().unwrap();
        for i in (1..sessions.len()).filter(|i| i % 10 < 3) {
            let origin = sessions[i / 2].id.clone();
            link(&mut sessions[i], origin, i % 10 == 2);
            if let Some(parent) = &mut sessions[i].parent {
                parent.machine.clone_from(&machine);
            }
        }
    }
    let root = root_with(cx, machines, true);
    let window = bench::window(cx, |_, _| root);
    frames(cx, window, |_, _| {})
}

/// Makes `s` a fork of `origin`, or a subagent it delegated.
fn link(s: &mut ev_client::SessionInfo, origin: String, fork: bool) {
    if fork {
        s.fork = Some(ev_protocol::Fork {
            session: origin,
            seq: 3,
        });
    } else {
        s.parent = Some(ev_protocol::Parent {
            session: origin,
            machine: "mac".into(),
            call: format!("c{}", s.id),
        });
    }
}

/// Frames as the reader cycles through 12 tabs, each a session of some
/// 800 events drawn once before, over 2000 sessions.
fn tabs(cx: &mut App) -> Vec<Sample> {
    let root = root_with(cx, two_thousand_machines(), true);
    let picks: Vec<(String, String, ev_client::Client)> = root.read_with(cx, |root, _| {
        let machines = root.machines.as_ref().unwrap();
        (0..super::tabs::MAX_TABS)
            .map(|i| {
                let m = &machines[i % machines.len()];
                let s = &m.sessions.as_deref().unwrap()[i];
                (
                    m.server.machine.clone(),
                    s.id.clone(),
                    m.server.client.clone(),
                )
            })
            .collect()
    });
    let window = bench::window(cx, |_, _| root.clone());
    let events = crate::session::perf::long_session(20);
    for (machine, id, client) in picks {
        let view = crate::session::perf::replayed_view(cx, &events);
        root.update(cx, |root, cx| {
            root.retained.insert((machine.clone(), id.clone()), view);
            root.select(&(machine, id), &client, cx);
        });
        bench::draw(cx, window);
    }
    let frames = (0..2 * super::tabs::MAX_TABS)
        .map(|_| {
            let start = Timer::start();
            root.update(cx, |root, cx| {
                root.cycle_tab(super::workbench::Direction::Next, cx);
            });
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// The window over 2000 sessions with the long session shown.
fn palette_window(cx: &mut App) -> WindowHandle<Root> {
    let session = crate::session::perf::session_view(cx, &crate::session::perf::long_session(20));
    let root = root_with(cx, two_thousand_machines(), true);
    root.update(cx, |root, _| root.session = Some(session));
    let window = bench::window(cx, |_, _| root);
    bench::draw(cx, window);
    window
}

/// Frames that open the palette and close it again.
fn palette_open(cx: &mut App) -> Vec<Sample> {
    let window = palette_window(cx);
    let frames = (0..20)
        .map(|_| {
            let start = Timer::start();
            window
                .update(cx, |root, _, cx| root.toggle_palette(cx))
                .unwrap();
            bench::draw(cx, window);
            let took = start.stop();
            window
                .update(cx, |root, _, cx| root.toggle_palette(cx))
                .unwrap();
            bench::draw(cx, window);
            took
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames that each follow a key typed into the open palette: a query
/// that narrows to a few sessions, then is cleared and typed again.
fn palette_type(cx: &mut App) -> Vec<Sample> {
    let window = palette_window(cx);
    window
        .update(cx, |root, _, cx| root.toggle_palette(cx))
        .unwrap();
    bench::draw(cx, window);
    let keys = "session 1999 trunc";
    let frames = (0..120)
        .map(|i| {
            let n = i % keys.len();
            let start = Timer::start();
            window
                .update(cx, |root, window, cx| {
                    if n == 0 {
                        root.type_palette("", window, cx);
                    }
                    root.type_palette(&keys[n..=n], window, cx);
                })
                .unwrap();
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames with a hover card that opens and closes.
fn card(cx: &mut App) -> Vec<Sample> {
    card_for(cx, 0)
}

fn card_for(cx: &mut App, session: usize) -> Vec<Sample> {
    let window = open(cx, true);
    let key: super::Key = ("mac".into(), format!("{session:032x}"));
    frames(cx, window, |root, i| {
        root.card = (i % 2 == 0).then(|| Card::new(key.clone()));
    })
}

fn first_frame(cx: &mut App) -> Vec<Sample> {
    bench::first_frames(cx, 5, |cx| root(cx, true))
}

/// Frames as the reader scrolls the open sidebar from the top.
fn scroll(cx: &mut App) -> Vec<Sample> {
    let window = open(cx, true);
    bench::draw(cx, window);
    let frames = (0..SCROLL_FRAMES)
        .map(|_| {
            window
                .update(cx, |root, _, cx| {
                    root.sidebar_list.scroll_by(px(SCROLL_STEP));
                    // a scroll wheel event draws the scrolled view again.
                    root.sidebar_view.update(cx, |_, cx| cx.notify());
                })
                .unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Placing every project of the fixture's listing.
fn place_all(_: &mut App) -> Vec<Sample> {
    let machines = hosted(machines());
    let preferred = std::collections::HashMap::from([(
        "github.com/x/project-1".to_string(),
        "xps".to_string(),
    )]);
    (0..FRAMES)
        .map(|_| {
            let start = Timer::start();
            let placed = placement::all(&machines, &preferred);
            let took = start.stop();
            assert!(placed.projects.contains_key(super::listing::GENERAL_KEY));
            took
        })
        .collect()
}

/// A window whose inbox holds 120 notifications on one machine.
fn noticed(cx: &mut App) -> WindowHandle<Root> {
    let window = open(cx, true);
    window
        .update(cx, |root, _, cx| {
            root.inbox.update(cx, |inbox, _| {
                inbox.insert("mac", bench::offline_client(), crate::notify::fixture(120));
            });
        })
        .unwrap();
    window
}

/// Frames as a toast comes and goes.
fn toast(cx: &mut App) -> Vec<Sample> {
    let window = noticed(cx);
    bench::draw(cx, window);
    let frames = (0..FRAMES)
        .map(|i| {
            window
                .update(cx, |root, _, cx| {
                    let key = ("mac".to_string(), format!("session/{:032x}", i % 6));
                    root.toasts.update(cx, |toasts, cx| {
                        if i % 2 == 0 {
                            toasts.raise(key, cx);
                        } else {
                            toasts.clear(cx);
                        }
                    });
                })
                .unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames as the notification center opens and closes.
fn center(cx: &mut App) -> Vec<Sample> {
    let window = noticed(cx);
    bench::draw(cx, window);
    let frames = (0..FRAMES)
        .map(|_| {
            window
                .update(cx, |root, _, cx| {
                    root.inbox.update(cx, crate::notify::Inbox::toggle_center);
                })
                .unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames that each follow a notification's arrival.
fn arrive(cx: &mut App) -> Vec<Sample> {
    let window = noticed(cx);
    bench::draw(cx, window);
    let mut fresh = crate::notify::fixture(FRAMES);
    let frames = (0..FRAMES)
        .map(|i| {
            let mut n = fresh.remove(0);
            n.id = format!("session/new{i}");
            n.read = false;
            window
                .update(cx, |root, _, cx| {
                    root.inbox.update(cx, |inbox, cx| inbox.push("mac", n, cx));
                })
                .unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames that each follow a window-local report.
fn report(cx: &mut App) -> Vec<Sample> {
    let window = noticed(cx);
    window
        .update(cx, |root, _, cx| {
            root.inbox.update(cx, |inbox, cx| {
                for _ in 0..100 {
                    inbox.report("info", "Nothing needs you", String::new(), cx);
                }
            });
        })
        .unwrap();
    bench::draw(cx, window);
    let frames = (0..FRAMES)
        .map(|i| {
            let start = Timer::start();
            window
                .update(cx, |root, _, cx| {
                    root.inbox.update(cx, |inbox, cx| {
                        let kind = if i % 2 == 0 { "info" } else { "failed" };
                        inbox.report(
                            kind,
                            "Deletion blocked",
                            "Archive the parent first".into(),
                            cx,
                        );
                    });
                })
                .unwrap();
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames as the reader drags the inspector wider and back, 4 pixels a
/// frame, beside the long session.
fn window_resize(cx: &mut App) -> Vec<Sample> {
    let session = crate::session::perf::session_view(cx, &crate::session::perf::long());
    let root = root(cx, true);
    root.update(cx, |root, _| root.session = Some(session.clone()));
    let window = bench::window(cx, |_, _| root);
    bench::draw(cx, window);
    drag_inspector(cx, window)
}

/// Frames as the reader drags the inspector's edge beside 4 large
/// answers, the last of them in view.
fn window_resize_answers(cx: &mut App) -> Vec<Sample> {
    let (window, _) = answers_window(cx);
    drag_inspector(cx, window)
}

/// Frames as the reader drags the inspector's edge beside a 300 KB
/// answer.
fn window_resize_300k(cx: &mut App) -> Vec<Sample> {
    let events = crate::session::perf::big_session();
    let session = crate::session::perf::session_view(cx, &events);
    let root = root(cx, true);
    root.update(cx, |root, _| root.session = Some(session.clone()));
    let window = bench::window(cx, |_, _| root);
    bench::draw(cx, window);
    drag_inspector(cx, window)
}

/// Frames as the inspector's edge moves 4 pixels a frame, wider and
/// back, then closes the window.
fn drag_inspector(cx: &mut App, window: WindowHandle<Root>) -> Vec<Sample> {
    let from = crate::layout::INSPECTOR;
    let frames = (0..SCROLL_FRAMES)
        .map(|i| {
            #[allow(clippy::cast_precision_loss)] // a few hundred frames
            let step = (i % 100) as f32;
            let width = from + 4. * if step < 50. { step } else { 100. - step };
            let start = Timer::start();
            crate::layout::Panes::drag_to(width, 1168., from, cx);
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    crate::layout::Panes::reset(cx);
    bench::close(cx, window);
    frames
}

/// The whole window, sidebar open, beside a session of 4 large answers.
fn answers_window(
    cx: &mut App,
) -> (
    WindowHandle<Root>,
    ev_gui::Entity<crate::session::SessionView>,
) {
    let events = crate::session::perf::answers();
    let session = crate::session::perf::session_view(cx, &events);
    let root = root(cx, true);
    root.update(cx, |root, _| root.session = Some(session.clone()));
    let window = bench::window(cx, |_, _| root);
    bench::draw(cx, window);
    (window, session)
}

/// Frames that each follow a key typed into the box.
fn window_type(cx: &mut App) -> Vec<Sample> {
    let (window, session) = answers_window(cx);
    let frames = (0..120)
        .map(|i| {
            let key = if i % 12 == 11 { " " } else { "x" };
            let start = Timer::start();
            window
                .update(cx, |_, window, cx| {
                    session.update(cx, |view, cx| view.type_key(key, window, cx));
                })
                .unwrap();
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames of an overlay alone, beside the session, rendered off the screen.
fn render_window(cx: &mut App) -> Vec<Sample> {
    let (window, _) = answers_window(cx);
    let frames = (0..FRAMES)
        .map(|_| {
            window
                .update(cx, |root, _, cx| {
                    root.toasts.update(cx, |_, cx| cx.notify());
                })
                .unwrap();
            bench::render(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames as the reader drags the sidebar wider and back, 4 pixels a
/// frame, with every project open, beside the long session.
fn sidebar_resize(cx: &mut App) -> Vec<Sample> {
    let session = crate::session::perf::session_view(cx, &crate::session::perf::long());
    let root = root(cx, true);
    root.update(cx, |root, _| root.session = Some(session.clone()));
    let window = bench::window(cx, |_, _| root);
    bench::draw(cx, window);
    let from = crate::layout::SIDEBAR;
    let frames = (0..SCROLL_FRAMES)
        .map(|i| {
            #[allow(clippy::cast_precision_loss)] // a few hundred frames
            let step = (i % 50) as f32;
            let width = from + 4. * if step < 25. { step } else { 50. - step };
            let start = Timer::start();
            crate::layout::Panes::drag_sidebar_to(width, from, cx);
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    crate::layout::Panes::reset_sidebar(cx);
    bench::close(cx, window);
    frames
}

/// Frames as the reader scrolls the long session's transcript in the
/// whole window, with every project open in the sidebar.
fn window_scroll(cx: &mut App) -> Vec<Sample> {
    let session = crate::session::perf::session_view(cx, &crate::session::perf::long());
    session.update(cx, crate::session::perf::at_end);
    let root = root(cx, true);
    root.update(cx, |root, _| root.session = Some(session.clone()));
    let window = bench::window(cx, |_, _| root);
    bench::draw(cx, window);
    let mut moving = crate::session::perf::Moving::default();
    let frames = (0..SCROLL_FRAMES)
        .map(|_| {
            let start = Timer::start();
            session.update(cx, |view, cx| moving.step(view, px(-SCROLL_STEP), cx));
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames that switch between two sessions of the open sidebar, each a
/// view fed the long session, as it shows once its replay arrived.
fn switch(cx: &mut App) -> Vec<Sample> {
    let root = root(cx, true);
    switch_in(cx, &root)
}

/// Frames that open two sessions of `root`'s open sidebar in turn, each a
/// view fed the long session.
fn switch_in(cx: &mut App, root: &ev_gui::Entity<Root>) -> Vec<Sample> {
    let picks: Vec<(String, String, ev_client::Client)> = root.read_with(cx, |root, _| {
        let machines = root.machines.as_ref().unwrap();
        machines
            .iter()
            .take(2)
            .map(|m| {
                let s = &m.sessions.as_deref().unwrap()[0];
                (
                    m.server.machine.clone(),
                    s.id.clone(),
                    m.server.client.clone(),
                )
            })
            .collect()
    });
    let window = bench::window(cx, |_, _| root.clone());
    bench::draw(cx, window);
    let events = crate::session::perf::long();
    (0..10)
        .map(|i| {
            let (machine, id, client) = picks[i % picks.len()].clone();
            let view = crate::session::perf::replayed_view(cx, &events);
            root.update(cx, |root, _| {
                root.retained.insert((machine.clone(), id.clone()), view);
            });
            let start = Timer::start();
            root.update(cx, |root, cx| root.select(&(machine, id), &client, cx));
            bench::draw(cx, window);
            start.stop()
        })
        .collect()
}

/// Protocol limits from ev-session question validation; supporting copy stays in context.
fn maximum_query() -> ev_protocol::Query {
    ev_protocol::Query {
        question: "Choose the best approach. ".repeat(20),
        hint: "Supporting context. ".repeat(200),
        options: (0..5)
            .map(|i| ev_protocol::QueryOption {
                title: format!("Option {i}: {}", "word ".repeat(18)),
                description: "Detailed explanation. "
                    .repeat(50)
                    .chars()
                    .take(1000)
                    .collect(),
                recommended: i == 0,
            })
            .collect(),
        ..Default::default()
    }
}

/// Maximum-size structured question rendered over the busy sidebar.
fn maximum_question(cx: &mut App) -> Vec<Sample> {
    let window = open(cx, true);
    window
        .update(cx, |root, _, cx| {
            let query = maximum_query();
            let mut n = crate::notify::fixture(1).remove(0);
            n.id = "maximum-question".into();
            n.kind = "question".into();
            n.read = false;
            n.actions = query
                .options
                .iter()
                .enumerate()
                .map(|(i, option)| ev_client::Action {
                    id: i.to_string(),
                    label: option.title.clone(),
                    effect: "answer".into(),
                    question: "maximum".into(),
                    option: i,
                    primary: option.recommended,
                    ..Default::default()
                })
                .collect();
            n.question = Some(ev_protocol::Question {
                id: "maximum".into(),
                questions: vec![query],
                ..Default::default()
            });
            root.inbox.update(cx, |inbox, cx| {
                inbox.insert("mac", bench::offline_client(), Vec::new());
                inbox.set_focus(true, None, cx);
                inbox.push("mac", n, cx);
            });
        })
        .unwrap();
    bench::draw(cx, window);
    let samples = (0..FRAMES)
        .map(|_| {
            window
                .update(cx, |root, _, cx| {
                    root.toasts.update(cx, |_, cx| cx.notify());
                })
                .unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    samples
}

/// Opening and closing the maximum sidebar context includes popup layout.
fn question_context(cx: &mut App) -> Vec<Sample> {
    let window = open(cx, true);
    window
        .update(cx, |root, _, cx| {
            let key = ("mac".into(), format!("{:032x}", 0));
            let session = root.listed_mut(&key).unwrap();
            session.approval = None;
            session.status = "question".into();
            session.question = Some(ev_protocol::Question {
                id: "maximum".into(),
                questions: vec![maximum_query()],
                ..Default::default()
            });
            root.card = Some(Card::new(key));
            cx.notify();
        })
        .unwrap();
    bench::draw(cx, window);
    let samples = (0..FRAMES)
        .map(|_| {
            let start = Timer::start();
            window
                .update(cx, |root, window, cx| {
                    let context = root.card.as_ref().unwrap().context.as_ref();
                    let context = context.unwrap().upgrade().unwrap();
                    context.update(cx, |state, cx| state.toggle(window, cx));
                })
                .unwrap();
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    samples
}

/// Retained views with replay complete before any measured frame. The live
/// marker opens the arrived-to history, rather than timing folded replay rows.
fn workbench_window(cx: &mut App, count: usize) -> (WindowHandle<Root>, Vec<super::Key>) {
    let root = root(cx, true);
    let keys: Vec<super::Key> = root.read_with(cx, |root, _| {
        let machine = &root.machines.as_ref().unwrap()[0];
        machine
            .sessions
            .as_ref()
            .unwrap()
            .iter()
            .take(count)
            .map(|session| (machine.server.machine.clone(), session.id.clone()))
            .collect()
    });
    let mut events = crate::session::perf::long_session(20);
    let seq = events.last().map_or(0, |event| event.seq) + 1;
    events.push(
        serde_json::from_value(serde_json::json!({
            "type": "live", "seq": seq, "time": "2026-10-18T12:00:00Z", "live": {}
        }))
        .unwrap(),
    );
    for key in &keys {
        let view = crate::session::perf::replayed_view(cx, &events);
        root.update(cx, |root, cx| {
            root.retained.insert(key.clone(), view);
            root.select_tab(key, cx);
        });
    }
    // every peer must be in view: clipping a third column would undercount its frame.
    let width = if count > 2 { 2232. } else { 1672. };
    let bounds = ev_gui::Bounds::centered(None, ev_gui::size(px(width), px(900.)), cx);
    let window = cx
        .open_window(
            ev_gui::WindowOptions {
                window_bounds: Some(ev_gui::WindowBounds::Windowed(bounds)),
                show: false,
                focus: false,
                ..Default::default()
            },
            |_, _| root,
        )
        .expect("open the workbench performance window");
    (window, keys)
}

/// Puts each of `keys` in its own column, left to right. `beside` would
/// put a third key in the second key's column, as a hidden tab.
fn side_by_side(root: &mut Root, keys: &[super::Key]) {
    for pair in keys.windows(2) {
        root.workbench.open_right(&pair[0], &pair[1]);
    }
    assert_eq!(
        root.workbench.columns.len(),
        keys.len(),
        "one column a peer"
    );
}

/// Scroll one transcript at a time while the other peer surfaces stay mounted.
fn peer_scroll(cx: &mut App, count: usize) -> Vec<Sample> {
    let (window, keys) = workbench_window(cx, count);
    window
        .update(cx, |root, _, cx| {
            side_by_side(root, &keys);
            root.select_tab(&keys[0], cx);
        })
        .unwrap();
    scroll_workbench(cx, window, &keys)
}

fn scroll_workbench(cx: &mut App, window: WindowHandle<Root>, keys: &[super::Key]) -> Vec<Sample> {
    bench::draw(cx, window);
    let mut moving: Vec<_> = keys
        .iter()
        .map(|_| crate::session::perf::Moving::default())
        .collect();
    let samples = (0..SCROLL_FRAMES)
        .map(|i| {
            let start = Timer::start();
            window
                .update(cx, |root, _, cx| {
                    let view = root.retained.get(&keys[i % keys.len()]).unwrap().clone();
                    let moving = &mut moving[i % keys.len()];
                    view.update(cx, |view, cx| moving.step(view, px(-SCROLL_STEP), cx));
                })
                .unwrap();
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    samples
}

fn workbench_terminal(cx: &mut App) -> Vec<Sample> {
    use ev_view_terminal::{Metrics, Origin, Terminal, screen::Size};
    let (window, keys) = workbench_window(cx, 1);
    let (cols, rows) = (120, 40);
    let terminal = window
        .update(cx, |root, _, cx| {
            let terminal = cx.new(|cx| {
                Terminal::remote(
                    cx,
                    Origin {
                        session_machine: "fixture".into(),
                        directory: "/synthetic-terminal".into(),
                    },
                    Size::new(cols, rows),
                    Metrics::default(),
                )
            });
            terminal.update(cx, |terminal, cx| {
                let update = crate::bench::terminal::baseline(1, cols, rows, false);
                terminal.apply_remote(update, "fixture".into(), cx);
            });
            let id = "f".repeat(32);
            root.terminals.insert(id.clone(), terminal.clone());
            let surface = root.workbench.open_terminal(&keys[0], id);
            root.activate_surface(&surface, cx);
            terminal
        })
        .unwrap();
    bench::draw(cx, window);
    bench::draw(cx, window);
    let samples = (0..SCROLL_FRAMES)
        .map(|i| {
            let update = crate::bench::terminal::echo(i as u64 + 2, cols, rows);
            let start = Timer::start();
            terminal.update(cx, |terminal, cx| {
                terminal.apply_remote(update, "fixture".into(), cx);
            });
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    samples
}

/// The same path as clicking another surface: selection also moves the single
/// inspector and the column reveal, without recreating retained views.
fn workbench_focus(cx: &mut App) -> Vec<Sample> {
    let (window, keys) = workbench_window(cx, 3);
    window
        .update(cx, |root, _, cx| {
            side_by_side(root, &keys);
            root.select_tab(&keys[0], cx);
        })
        .unwrap();
    bench::draw(cx, window);
    let samples = (0..FRAMES)
        .map(|i| {
            let start = Timer::start();
            window
                .update(cx, |root, _, cx| {
                    root.select_tab(&keys[(i + 1) % keys.len()], cx);
                })
                .unwrap();
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    samples
}

/// Apply the divider handler's width change, including transcript relayout at
/// each new width; pointer dispatch itself is outside this frame benchmark.
fn workbench_resize(cx: &mut App) -> Vec<Sample> {
    let (window, keys) = workbench_window(cx, 2);
    window
        .update(cx, |root, _, cx| {
            root.workbench.beside(&keys[1]);
            root.select_tab(&keys[0], cx);
        })
        .unwrap();
    bench::draw(cx, window);
    let samples = (0..SCROLL_FRAMES)
        .map(|i| {
            #[allow(clippy::cast_precision_loss)] // at most fifty steps
            let step = ((i + 1) % 50) as f32;
            let start = Timer::start();
            window
                .update(cx, |root, _, cx| {
                    root.workbench.columns[0].width =
                        560. + 4. * if step < 25. { step } else { 50. - step };
                    cx.notify();
                })
                .unwrap();
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    samples
}

/// Times movement only: setup, threshold crossing, warmup and drop stay outside
/// samples. Both coordinates must start the expected real tab drag before use.
fn tab_drag(cx: &mut App, refresh: bool, crossing: bool) -> Vec<Sample> {
    use super::workbench::Surface;
    use super::workbench_ui::PaneTab;
    use ev_gui::point;

    let panes = crate::layout::Panes::of(cx);
    cx.set_global(crate::layout::Panes::default());
    let (window, keys) = workbench_window(cx, 2);
    let target_column = window
        .update(cx, |root, _, cx| {
            side_by_side(root, &keys);
            root.select_tab(&keys[0], cx);
            root.workbench.columns[1].id
        })
        .unwrap();
    bench::draw(cx, window);
    bench::draw(cx, window);

    // the fixed 1672 px fixture leaves two 560 px peers between the default
    // sidebar and inspector. identity checks below reject any layout drift.
    let y = crate::theme::BAR + crate::theme::TABS / 2.;
    let source = point(px(crate::layout::SIDEBAR + 60.), px(y));
    let target = point(source.x + px(560.), source.y);
    let expected = Surface::Session(keys[0].clone());
    // verify the target too, then release in its own column (a no-op drop).
    // this prevents a guessed target from silently timing an inactive gesture.
    for (position, surface) in [
        (target, Surface::Session(keys[1].clone())),
        (source, expected.clone()),
    ] {
        tab_drag_move(cx, window, position, false, false);
        tab_drag_down(cx, window, position);
        tab_drag_move(
            cx,
            window,
            point(position.x + px(20.), position.y),
            true,
            false,
        );
        assert_eq!(
            cx.active_drag::<PaneTab>().map(|tab| &tab.0),
            Some(&surface),
            "verified tab coordinates must cross the drag threshold"
        );
        bench::draw(cx, window);
        tab_drag_up(cx, window, position);
    }

    tab_drag_down(cx, window, source);
    tab_drag_move(cx, window, point(source.x + px(20.), source.y), true, false);
    assert_eq!(
        cx.active_drag::<PaneTab>().map(|tab| &tab.0),
        Some(&expected)
    );
    bench::draw(cx, window);
    // pair within-target reuse with source/target crossings on the same fixture.
    // every point sits in a column's middle third, where a drop moves the tab
    // and never splits: the case times one destination, not a mix of zones.
    // source and target are 60 px into 560 px columns, so +150..+250 is the
    // middle third of each.
    let within = [
        point(target.x + px(150.), target.y + px(120.)),
        point(target.x + px(250.), target.y + px(160.)),
    ];
    let positions = [
        within[0],
        within[1],
        point(source.x + px(150.), source.y + px(120.)),
        point(source.x + px(250.), source.y + px(160.)),
    ];
    let count = if crossing { 4 } else { 2 };
    for i in 0..10 {
        tab_drag_move(cx, window, positions[i % count], true, refresh);
        bench::draw(cx, window);
    }
    let samples = (0..SCROLL_FRAMES)
        .map(|i| {
            assert_eq!(
                cx.active_drag::<PaneTab>().map(|tab| &tab.0),
                Some(&expected)
            );
            let start = Timer::start();
            tab_drag_move(cx, window, positions[i % count], true, refresh);
            bench::draw(cx, window);
            let sample = start.stop();
            window
                .update(cx, |root, _, _| {
                    assert_eq!(
                        root.tab_destination,
                        (i % count < 2).then_some(super::TabDestination::Column(target_column))
                    );
                })
                .unwrap();
            assert_eq!(
                cx.active_drag::<PaneTab>().map(|tab| &tab.0),
                Some(&expected)
            );
            sample
        })
        .collect();
    tab_drag_move(cx, window, target, true, false);
    bench::draw(cx, window);
    tab_drag_up(cx, window, target);
    assert_tab_drag_drop(cx, window, target_column, &expected, &keys[1]);
    bench::close(cx, window);
    cx.set_global(panes);
    samples
}

fn tab_drag_down(
    cx: &mut App,
    window: WindowHandle<Root>,
    position: ev_gui::Point<ev_gui::Pixels>,
) {
    // event listeners update Root themselves; do not hold its entity lease.
    ev_gui::AnyWindowHandle::from(window)
        .update(cx, |_, window, cx| {
            window.dispatch_event(
                ev_gui::PlatformInput::MouseDown(ev_gui::MouseDownEvent {
                    button: ev_gui::MouseButton::Left,
                    position,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
        })
        .unwrap();
}

fn tab_drag_up(cx: &mut App, window: WindowHandle<Root>, position: ev_gui::Point<ev_gui::Pixels>) {
    ev_gui::AnyWindowHandle::from(window)
        .update(cx, |_, window, cx| {
            window.dispatch_event(
                ev_gui::PlatformInput::MouseUp(ev_gui::MouseUpEvent {
                    button: ev_gui::MouseButton::Left,
                    position,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
        })
        .unwrap();
    assert!(
        cx.active_drag::<super::workbench_ui::PaneTab>().is_none(),
        "mouse up ends drag"
    );
    bench::draw(cx, window);
}

fn assert_tab_drag_drop(
    cx: &mut App,
    window: WindowHandle<Root>,
    target_column: u64,
    expected: &super::workbench::Surface,
    peer: &super::Key,
) {
    use super::workbench::Surface;
    window
        .update(cx, |root, _, _| {
            assert_eq!(
                root.workbench.columns.len(),
                1,
                "empty source column closes"
            );
            let column = &root.workbench.columns[0];
            assert_eq!(column.id, target_column, "drop reaches the verified peer");
            assert!(column.tabs.contains(expected));
            assert!(column.tabs.contains(&Surface::Session(peer.clone())));
            assert_eq!(column.active.as_ref(), Some(expected));
            assert_eq!(root.workbench.focused.as_ref(), Some(expected));
            assert_eq!(root.retained.len(), 2, "drop preserves retained owners");
        })
        .unwrap();
}

fn tab_drag_move(
    cx: &mut App,
    window: WindowHandle<Root>,
    position: ev_gui::Point<ev_gui::Pixels>,
    pressed: bool,
    refresh: bool,
) {
    ev_gui::AnyWindowHandle::from(window)
        .update(cx, |_, window, cx| {
            window.dispatch_event(
                ev_gui::PlatformInput::MouseMove(ev_gui::MouseMoveEvent {
                    position,
                    pressed_button: pressed.then_some(ev_gui::MouseButton::Left),
                    modifiers: ev_gui::Modifiers::default(),
                }),
                cx,
            );
            if refresh {
                window.refresh();
            }
        })
        .unwrap();
}

/// A right pane reuses the retained transcript without creating a conversation.
fn companion_scroll(cx: &mut App) -> Vec<Sample> {
    let (window, keys) = workbench_window(cx, 2);
    window
        .update(cx, |root, _, cx| {
            root.select_tab(&keys[0], cx);
            root.workbench.open_right(&keys[0], &keys[1]);
            cx.notify();
        })
        .unwrap();
    scroll_workbench(cx, window, &keys)
}

/// How many windows the many-window stress cases open.
const STRESS_WINDOWS: usize = 16;
/// How many sessions stream at once in `stress.sessions_stream`.
const STRESS_SESSIONS: usize = 64;
/// Repeats of the recorded session in the huge one: some 100k events.
const HUGE_REPEATS: usize = 2500;
/// Frames each stress case times.
const STRESS_FRAMES: usize = 60;

/// The streamed text frame that adds `delta` at `offset` of `turn`.
fn text_frame(
    turn: &str,
    offset: usize,
    delta: &str,
    time: chrono::DateTime<chrono::FixedOffset>,
) -> crate::feed::Followed {
    let frame: ev_protocol::Event = serde_json::from_value(serde_json::json!({
        "time": time.to_rfc3339(),
        "type": "text",
        "text": {"turn": turn, "offset": offset, "delta": delta},
    }))
    .unwrap();
    crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(frame)))
}

/// The end of the next piece of `answer` after `offset`, at a character
/// boundary.
fn next_piece(answer: &str, offset: usize) -> usize {
    answer.ceil_char_boundary(offset + crate::session::perf::STREAM_BYTES)
}

/// `STRESS_WINDOWS` windows, each over its own copy of a streaming
/// session of some 800 events, drawn once.
fn stress_windows(
    cx: &mut App,
) -> (
    Vec<WindowHandle<crate::session::SessionView>>,
    &'static str,
    chrono::DateTime<chrono::FixedOffset>,
) {
    let (events, turn, last) = crate::session::perf::streaming_session(20);
    let windows: Vec<_> = (0..STRESS_WINDOWS)
        .map(|_| {
            let view = crate::session::perf::watching_view(cx, &events);
            bench::window(cx, |_, _| view)
        })
        .collect();
    for window in &windows {
        bench::draw(cx, *window);
    }
    (windows, turn, last)
}

fn windows_stream(cx: &mut App) -> Vec<Sample> {
    let (windows, turn, last) = stress_windows(cx);
    let answer = crate::session::perf::long_answer(30);
    let mut offset = 0;
    let frames = (0..STRESS_FRAMES)
        .map(|_| {
            let end = next_piece(&answer, offset);
            let frame = text_frame(turn, offset, &answer[offset..end], last);
            offset = end;
            let start = Timer::start();
            // a reader follows the answer, so each frame draws new text.
            windows[0]
                .update(cx, |view, _, cx| {
                    view.apply_sync(vec![frame], cx);
                    crate::session::perf::at_end(view, cx);
                })
                .unwrap();
            for window in &windows {
                bench::draw(cx, *window);
            }
            start.stop()
        })
        .collect();
    for window in windows {
        bench::close(cx, window);
    }
    frames
}

fn windows_idle(cx: &mut App) -> Vec<Sample> {
    let (windows, _, _) = stress_windows(cx);
    let frames = (0..STRESS_FRAMES)
        .map(|_| {
            let start = Timer::start();
            for window in &windows {
                bench::draw(cx, *window);
            }
            start.stop()
        })
        .collect();
    for window in windows {
        bench::close(cx, window);
    }
    frames
}

fn huge_window(
    cx: &mut App,
) -> (
    WindowHandle<crate::session::SessionView>,
    &'static str,
    chrono::DateTime<chrono::FixedOffset>,
) {
    let (events, turn, last) = crate::session::perf::streaming_session(HUGE_REPEATS);
    let view = crate::session::perf::watching_view(cx, &events);
    let window = bench::window(cx, |_, _| view);
    bench::draw(cx, window);
    (window, turn, last)
}

fn huge_stream(cx: &mut App) -> Vec<Sample> {
    let (window, turn, last) = huge_window(cx);
    let answer = crate::session::perf::long_answer(30);
    let mut offset = 0;
    let frames = (0..STRESS_FRAMES)
        .map(|_| {
            let end = next_piece(&answer, offset);
            let frame = text_frame(turn, offset, &answer[offset..end], last);
            offset = end;
            let start = Timer::start();
            window
                .update(cx, |view, _, cx| {
                    view.apply_sync(vec![frame], cx);
                    crate::session::perf::at_end(view, cx);
                })
                .unwrap();
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    frames
}

fn huge_scroll(cx: &mut App) -> Vec<Sample> {
    let (window, _, _) = huge_window(cx);
    let mut moving = crate::session::perf::Moving::default();
    let frames = (0..STRESS_FRAMES)
        .map(|_| {
            window
                .update(cx, |view, _, cx| moving.step(view, px(-90.), cx))
                .unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

fn sessions_stream(cx: &mut App) -> Vec<Sample> {
    let listing = two_thousand_machines();
    let root = root_with(cx, listing.clone(), true);
    let (events, turn, last) = crate::session::perf::streaming_session(5);
    // the sessions that stream, spread over the machines.
    let streaming: Vec<(usize, usize)> = (0..STRESS_SESSIONS)
        .map(|i| (i % listing.len(), i / listing.len()))
        .collect();
    let mut views = Vec::with_capacity(STRESS_SESSIONS);
    for &(m, s) in &streaming {
        let machine = &listing[m];
        let session = &machine.sessions.as_deref().unwrap()[s];
        let view = crate::session::perf::watching_view(cx, &events);
        let (name, id, client) = (
            machine.server.machine.clone(),
            session.id.clone(),
            machine.server.client.clone(),
        );
        let first = views.is_empty();
        root.update(cx, |root, cx| {
            root.retained
                .insert((name.clone(), id.clone()), view.clone());
            if first {
                root.select(&(name, id), &client, cx);
            }
        });
        views.push(view);
    }
    let window = bench::window(cx, |_, _| root.clone());
    bench::draw(cx, window);
    let answer = crate::session::perf::long_answer(30);
    let mut offset = 0;
    let frames = (0..STRESS_FRAMES)
        .map(|i| {
            let mut update = listing.clone();
            for &(m, s) in &streaming {
                let session = &mut update[m].sessions_mut().unwrap()[s];
                session.updated = at(0) + chrono::Duration::seconds(i64::try_from(i).unwrap_or(0));
                session.status = if i % 2 == 0 { "running" } else { "idle" }.into();
            }
            let end = next_piece(&answer, offset);
            let piece = answer[offset..end].to_string();
            let from = offset;
            offset = end;
            let start = Timer::start();
            root.update(cx, |root, cx| root.take_listing(Ok(update), cx));
            for view in &views {
                let frame = text_frame(turn, from, &piece, last);
                view.update(cx, |view, cx| {
                    view.apply_sync(vec![frame], cx);
                    crate::session::perf::at_end(view, cx);
                });
            }
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    frames
}

fn listing_tick(cx: &mut App) -> Vec<Sample> {
    let mut listing = two_thousand_machines();
    let root = root_with(cx, listing.clone(), true);
    let view = crate::session::perf::session_view(cx, &crate::session::perf::long());
    let (name, id, client) = {
        let m = &listing[0];
        let s = &m.sessions.as_deref().unwrap()[0];
        (
            m.server.machine.clone(),
            s.id.clone(),
            m.server.client.clone(),
        )
    };
    root.update(cx, |root, cx| {
        root.retained
            .insert((name.clone(), id.clone()), view.clone());
        root.select(&(name, id), &client, cx);
    });
    let window = bench::window(cx, |_, _| root.clone());
    bench::draw(cx, window);
    let frames = (0..STRESS_FRAMES)
        .map(|i| {
            for s in 0..STRESS_SESSIONS {
                let m = &mut listing[s % 3];
                let session = &mut m.sessions_mut().unwrap()[1 + s / 3];
                session.updated = at(0) + chrono::Duration::seconds(i64::try_from(i).unwrap_or(0));
                session.status = if i % 2 == 0 { "running" } else { "idle" }.into();
            }
            if i % 12 == 0 {
                let sessions = listing[i % 3].sessions_mut().unwrap();
                let mut new = super::fixture::session(5000 + i);
                new.updated = at(0);
                sessions.push(new);
            }
            let update = listing.clone();
            let start = Timer::start();
            root.update(cx, |root, cx| root.take_listing(Ok(update), cx));
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// `n` sessions on three machines, created in an order unrelated to their
/// last activity, with about 30% of them subagents or forks of others.
fn scale_machines(n: usize) -> Vec<MachineSessions> {
    let mut machines = machines_with(n);
    for m in &mut machines {
        let machine = m.server.machine.clone();
        let sessions = m.sessions_mut().unwrap();
        for s in sessions.iter_mut() {
            let i = i64::from_str_radix(&s.id, 16).unwrap_or(0);
            s.created = Some(at((i * 7919) % 2000 + 1));
        }
        for i in (1..sessions.len()).filter(|i| i % 10 < 3) {
            let origin = sessions[i / 2].id.clone();
            link(&mut sessions[i], origin, i % 10 == 2);
            if let Some(parent) = &mut sessions[i].parent {
                parent.machine.clone_from(&machine);
            }
        }
    }
    machines
}

fn scale_frames(cx: &mut App, n: usize) -> Vec<Sample> {
    let root = root_with(cx, scale_machines(n), true);
    let window = bench::window(cx, |_, _| root);
    frames(cx, window, |_, _| {})
}

fn scale_listing(cx: &mut App, n: usize, unfolded: bool) -> Vec<Sample> {
    let mut listing = scale_machines(n);
    let root = root_with(cx, listing.clone(), unfolded);
    let window = bench::window(cx, |_, _| root.clone());
    bench::draw(cx, window);
    let frames = (0..STRESS_FRAMES / 4)
        .map(|i| {
            for s in 0..STRESS_SESSIONS {
                let m = &mut listing[s % 3];
                let session = &mut m.sessions_mut().unwrap()[1 + s / 3];
                session.updated = at(0) + chrono::Duration::seconds(i64::try_from(i).unwrap_or(0));
                session.status = if i % 2 == 0 { "running" } else { "idle" }.into();
            }
            let update = listing.clone();
            let start = Timer::start();
            root.update(cx, |root, cx| root.take_listing(Ok(update), cx));
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    frames
}

fn scale_relisting(cx: &mut App) -> Vec<Sample> {
    let listing = scale_machines(50_000);
    let root = root_with(cx, listing.clone(), true);
    let window = bench::window(cx, |_, _| root.clone());
    bench::draw(cx, window);
    let frames = (0..STRESS_FRAMES / 4)
        .map(|_| {
            let update = listing.clone();
            let start = Timer::start();
            root.update(cx, |root, cx| root.take_listing(Ok(update), cx));
            bench::draw(cx, window);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    frames
}

fn scale_tabs(cx: &mut App) -> Vec<Sample> {
    let root = root_with(cx, scale_machines(50_000), true);
    let picks: Vec<(String, String, ev_client::Client)> = root.read_with(cx, |root, _| {
        let machines = root.machines.as_ref().unwrap();
        (0..super::tabs::MAX_TABS)
            .map(|i| {
                // the oldest sessions, at the end of each listing.
                let m = &machines[i % machines.len()];
                let sessions = m.sessions.as_deref().unwrap();
                let s = &sessions[sessions.len() - 1 - i];
                (
                    m.server.machine.clone(),
                    s.id.clone(),
                    m.server.client.clone(),
                )
            })
            .collect()
    });
    let window = bench::window(cx, |_, _| root.clone());
    let events = crate::session::perf::long_session(2);
    for (machine, id, client) in picks {
        let view = crate::session::perf::replayed_view(cx, &events);
        root.update(cx, |root, cx| {
            root.retained.insert((machine.clone(), id.clone()), view);
            root.select(&(machine, id), &client, cx);
        });
        bench::draw(cx, window);
    }
    frames(cx, window, |_, _| {})
}

fn scale_seen(cx: &mut App) -> Vec<Sample> {
    let root = root_with(cx, scale_machines(50_000), true);
    let unread: Vec<(String, ev_client::SessionInfo)> = root.read_with(cx, |root, _| {
        let machines = root.machines.as_ref().unwrap();
        let mut unread = Vec::new();
        for m in machines {
            let name = &m.server.machine;
            for s in m.sessions.as_deref().unwrap() {
                if unread.len() < FRAMES && root.seen.unread(name, s) {
                    unread.push((name.clone(), s.clone()));
                }
            }
        }
        unread
    });
    let window = bench::window(cx, |_, _| root.clone());
    frames(cx, window, |root, i| {
        if let Some((machine, session)) = unread.get(i) {
            root.seen.mark(machine, session);
        }
    })
}

#[cfg(test)]
mod tests {
    /// Every timed frame of a scroll case moves the transcript it scrolls.
    #[ev_gui::test]
    fn scroll_cases_move_every_frame(cx: &mut ev_gui::TestAppContext) {
        cx.update(|cx| {
            assert!(!super::window_scroll(cx).is_empty());
            assert!(!super::peer_scroll(cx, 3).is_empty());
            assert!(!super::companion_scroll(cx).is_empty());
            assert!(!super::huge_scroll(cx).is_empty());
        });
    }

    /// The drag cases assert where each timed frame's pointer lands; run
    /// them once so a change to the drop zones fails here, not in a perf run.
    #[ev_gui::test]
    fn tab_drag_cases_land_where_they_say(cx: &mut ev_gui::TestAppContext) {
        cx.update(|cx| {
            for (refresh, crossing) in [(false, false), (true, false), (false, true), (true, true)]
            {
                assert!(!super::tab_drag(cx, refresh, crossing).is_empty());
            }
        });
    }
}
