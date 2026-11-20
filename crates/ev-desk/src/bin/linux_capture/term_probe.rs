//! Existing synthetic terminal through the real Desk terminal pane.
use std::io;
use std::time::{Duration, Instant};

use ev_desk::app::Desk;
use ev_host::{Host, Script, WindowId};
use ev_ui::Driver;

use super::presenter::Backend;

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub publications: u64,
    pub taken: Instant,
    pub cols: u16,
    pub rows: u16,
    pub visible: u32,
    pub built: u64,
    pub shaped: u64,
}

pub fn sample(desk: &Desk) -> Option<Sample> {
    let tab = desk.terms().shown_tab()?;
    let snap = tab.snapshot();
    if !snap.status.is_live() || !tab.watched() {
        return None;
    }
    let grid = tab.view().stats();
    Some(Sample {
        publications: tab.published(),
        taken: snap.published,
        cols: snap.size.cols,
        rows: snap.size.rows,
        visible: grid.visible,
        built: grid.built,
        shaped: grid.shaped,
    })
}

pub fn prepare(
    script: &mut Script<Driver<Desk, Backend>>,
    window: WindowId,
    busy: bool,
) -> io::Result<Sample> {
    until(script, window, |script| {
        script
            .handler_mut()
            .app_mut()
            .feed()
            .is_some_and(|f| f.snapshot().status == ev_live::Status::Live)
    })?;
    script.handler_mut().app_mut().open_terminal();
    until(script, window, |script| {
        let desk = script.handler().app();
        desk.terms().grid_focused() && sample(desk).is_some_and(|s| s.visible > 0)
    })?;
    let command = if busy { "top\n" } else { "boxes\ncolors\n" };
    script
        .handler()
        .app()
        .terms()
        .shown_tab()
        .expect("ready terminal")
        .send_text(command)
        .map_err(|e| io::Error::other(format!("synthetic input refused: {e:?}")))?;
    until(script, window, |script| {
        let Some(tab) = script.handler().app().terms().shown_tab() else {
            return false;
        };
        let snap = tab.snapshot();
        if busy {
            snap.live()
                .first()
                .is_some_and(|line| line.text.starts_with("top - "))
        } else {
            snap.lines().any(|line| line.text.contains("┌"))
                && snap.lines().any(|line| line.text.contains("colors"))
        }
    })?;
    sample(script.handler().app())
        .ok_or_else(|| io::Error::other("synthetic terminal did not settle"))
}

fn until(
    script: &mut Script<Driver<Desk, Backend>>,
    id: WindowId,
    mut ready: impl FnMut(&mut Script<Driver<Desk, Backend>>) -> bool,
) -> io::Result<()> {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        script.wake_pending();
        if let Some(w) = script.host_mut().window(id) {
            w.request_frame();
        }
        script.frame_now(id);
        if ready(script) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Err(io::Error::other("synthetic terminal setup timed out"))
}
