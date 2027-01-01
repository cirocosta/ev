//! One owner orders parser work, attachment takeover, input admission and resize.
use super::{
    projection::{Projection, default_color, palette},
    pty::Pty,
};
use ev_protocol::terminal::{self as wire, Command, Frame, Input};
use fux_vt::{Event, Feature, Mode, Options, Parser, Sink};
use nix::poll::{PollFd, PollFlags, poll};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    os::{fd::AsFd, unix::net::UnixStream},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc as channel, oneshot};

const USER_BYTES: usize = 128 << 10;
const TOTAL_BYTES: usize = 256 << 10;
const READ_BYTES: usize = 16 << 10;
/// the output one turn gathers before parsing. macOS returns about a kilobyte
/// per PTY read, so a turn per read would pay a poll for every fragment.
const BURST_BYTES: usize = 64 << 10;
/// the steady interval between states of continuous output: one refresh of a
/// 120 Hz display. Faster states would only be drawn over before they show.
const FRAME: Duration = Duration::from_millis(8);
/// the states a quiet terminal may publish at once, so neither an echo nor
/// a command's output, which arrives as a run of short writes, waits for
/// the frame interval. Only sustained output is held to it.
const FRAME_BURST: u32 = 32;
/// The states that may be published now: one more for each interval that
/// passes, up to a burst.
struct FrameAllowance {
    ready: u32,
    /// when `ready` was last counted.
    counted: Instant,
}
impl FrameAllowance {
    fn full(now: Instant) -> Self {
        Self {
            ready: FRAME_BURST,
            counted: now,
        }
    }
    /// How long until a state may be published; `None` is now.
    fn wait(&mut self, now: Instant) -> Option<Duration> {
        let earned = now.saturating_duration_since(self.counted).as_nanos() / FRAME.as_nanos();
        if earned > 0 {
            self.ready = self
                .ready
                .saturating_add(u32::try_from(earned).unwrap_or(FRAME_BURST))
                .min(FRAME_BURST);
            // a full allowance starts counting afresh; a partial one keeps
            // its phase so the steady rate is exact.
            self.counted = if self.ready == FRAME_BURST {
                now
            } else {
                self.counted + FRAME * u32::try_from(earned).unwrap_or(1)
            };
        }
        (self.ready == 0).then(|| FRAME.saturating_sub(now.saturating_duration_since(self.counted)))
    }
}
/// how long output must pause before a withheld state is sent regardless of
/// the frame interval: the end of a command's output is not a flood.
const QUIET: Duration = Duration::from_millis(1);
/// the fewest and the most states in flight to a viewer, and how long a
/// state may go unreported before the viewer is taken not to report.
const WINDOW: usize = 2;
const UNSEEN: usize = 64;
const UNSEEN_LIMIT: Duration = Duration::from_secs(5);
/// how long a low round trip is believed after it was last measured.
const ROUND_TRIP_WINDOW: Duration = Duration::from_secs(10);
/// how long output must have stopped before history the viewer no longer
/// extends is sent again from its start. During a flood the reader catches
/// up with the PTY between writes; those gaps are not the end of it.
const SETTLE: Duration = Duration::from_millis(20);
/// how long synchronized output may withhold a state.
const HOLD: Duration = Duration::from_millis(150);
#[derive(Default)]
struct Budget(AtomicUsize);
struct Credit {
    budget: Arc<Budget>,
    bytes: usize,
}
impl Budget {
    fn take(self: &Arc<Self>, bytes: usize, limit: usize) -> Result<Credit, String> {
        self.0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                n.checked_add(bytes).filter(|n| *n <= limit)
            })
            .map_err(|_| {
                "terminal input/reply budget exhausted; input was not admitted".to_owned()
            })?;
        Ok(Credit {
            budget: self.clone(),
            bytes,
        })
    }
}
impl Drop for Credit {
    fn drop(&mut self) {
        self.budget.0.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}
/// The least time a state recently took to be reported seen. Two windows,
/// so a path that got longer is believed once its old low has aged out,
/// while delays that are only queueing never raise the estimate.
#[derive(Default)]
struct RoundTrip {
    current: Option<(Duration, Instant)>,
    previous: Option<Duration>,
}
impl RoundTrip {
    fn sample(&mut self, sample: Duration) {
        match &mut self.current {
            Some((least, since)) if since.elapsed() < ROUND_TRIP_WINDOW => {
                *least = (*least).min(sample);
            }
            current => {
                self.previous = current.map(|(least, _)| least);
                *current = Some((sample, Instant::now()));
            }
        }
    }
    fn least(&self) -> Option<Duration> {
        let current = self.current.map(|(least, _)| least);
        current
            .zip(self.previous)
            .map(|(a, b)| a.min(b))
            .or(current)
    }
}
struct Pending {
    bytes: Vec<u8>,
    offset: usize,
    _credit: Credit,
    attachment: Option<u64>,
}
enum Request {
    Attach(
        oneshot::Sender<Result<Attachment, String>>,
        wire::Appearance,
    ),
    Input(Command, Credit),
}
pub(super) struct Output {
    pub bytes: Vec<u8>,
    _credit: Credit,
    state: Option<Arc<AtomicUsize>>,
}
impl Drop for Output {
    fn drop(&mut self) {
        if let Some(states) = &self.state {
            states.fetch_sub(1, Ordering::AcqRel);
        }
    }
}
struct Viewer {
    sender: channel::Sender<Output>,
    budget: Arc<Budget>,
    states: Arc<AtomicUsize>,
    refusal: Option<String>,
}
impl Viewer {
    /// Whether the viewer has as many states outstanding as it may.
    fn saturated(&self) -> bool {
        self.states.load(Ordering::Acquire) >= 2
            || self.sender.capacity() == 0
            || self.budget.0.load(Ordering::Acquire) + wire::MAX_FRAME > 2 * wire::MAX_FRAME
    }
    fn send(&self, bytes: Vec<u8>) -> Result<(), ()> {
        self.enqueue(bytes, false)
    }
    fn enqueue(&self, bytes: Vec<u8>, state: bool) -> Result<(), ()> {
        let credit = self
            .budget
            .take(bytes.len(), 2 * wire::MAX_FRAME + 4096)
            .map_err(|_| ())?;
        let state = state.then(|| {
            self.states.fetch_add(1, Ordering::AcqRel);
            self.states.clone()
        });
        self.sender
            .try_send(Output {
                bytes,
                _credit: credit,
                state,
            })
            .map_err(|_| ())
    }
}
pub(super) struct Attachment {
    pub epoch: u64,
    pub frames: channel::Receiver<Output>,
}
pub(super) struct Handle {
    commands: mpsc::SyncSender<Request>,
    wake: UnixStream,
    budget: Arc<Budget>,
    pub closed: AtomicBool,
    pub exited: AtomicBool,
    /// the newest revision the current viewer reported taking. Only the
    /// newest matters, so reports never wait in the command queue behind
    /// keys, and never count against it.
    seen: std::sync::atomic::AtomicU64,
}
impl Handle {
    /// The viewer of `attachment` took every state up to `revision`.
    pub fn seen(&self, revision: u64) {
        self.seen.fetch_max(revision, Ordering::AcqRel);
        self.wake();
    }
    /// Wakes the owner: a command, a report or room for a frame awaits it.
    pub fn wake(&self) {
        let _ = (&self.wake).write(&[1]);
    }
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.wake();
    }
    /// Takes control for a new viewer, whose `appearance` the terminal
    /// shows from then on.
    pub async fn attach(&self, appearance: wire::Appearance) -> Result<Attachment, String> {
        let (send, recv) = oneshot::channel();
        self.commands
            .try_send(Request::Attach(send, appearance))
            .map_err(|_| "terminal owner unavailable".to_owned())?;
        self.wake();
        tokio::time::timeout(Duration::from_secs(5), recv)
            .await
            .map_err(|_| "terminal attachment timed out".to_owned())?
            .map_err(|_| "terminal owner stopped".to_owned())?
    }
    pub fn input(&self, command: Command) -> Result<(), String> {
        if self.closed.load(Ordering::Acquire) {
            return Err("terminal is closing; input was not admitted".into());
        }
        // charge semantic bytes before queue admission; encoded bytes retain the
        // same credit through partial writes. Paste's bracket adds 12 bytes.
        let n = match &command.input {
            Input::Key(k) => k.name.len() + k.text.len() + 64,
            Input::Text(t) | Input::Paste(t) => t.len() + 64,
            _ => 64,
        };
        let credit = self.budget.take(n, USER_BYTES)?;
        self.commands
            .try_send(Request::Input(command, credit))
            .map_err(|_| "terminal command queue full; input was not admitted".to_owned())?;
        self.wake();
        Ok(())
    }
}
struct ExitFlag<'a>(&'a AtomicBool);
impl Drop for ExitFlag<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
/// Starts a terminal's shell and its owner thread. `shell` replaces the
/// login shell, for tests that must not run a personal profile.
pub(super) fn spawn(
    cwd: String,
    session: String,
    size: wire::Size,
    appearance: wire::Appearance,
    shell: Option<(String, Vec<String>)>,
) -> io::Result<(Arc<Handle>, std::thread::JoinHandle<()>)> {
    let (wake, reader) = UnixStream::pair()?;
    wake.set_nonblocking(true)?;
    reader.set_nonblocking(true)?;
    let (send, commands) = mpsc::sync_channel(64);
    let handle = Arc::new(Handle {
        commands: send,
        wake,
        budget: Arc::default(),
        closed: AtomicBool::new(false),
        exited: AtomicBool::new(false),
        seen: std::sync::atomic::AtomicU64::new(0),
    });
    let owner = handle.clone();
    let (ready, started) = mpsc::sync_channel(1);
    let task = std::thread::Builder::new()
        .name("terminal-owner".into())
        .spawn(move || {
            let _exited = ExitFlag(&owner.exited);
            let args: Vec<_> = shell.as_ref().map_or_else(Vec::new, |(_, args)| {
                args.iter().map(String::as_str).collect()
            });
            let shell = shell
                .as_ref()
                .map(|(program, _)| (program.as_str(), args.as_slice()));
            let start = Pty::spawn(&cwd, &session, size, shell).and_then(|pty| {
                Engine::new(size, appearance, owner.budget.clone()).map(|engine| (pty, engine))
            });
            match start {
                Ok((mut pty, mut engine)) => {
                    let _ = ready.send(Ok(()));
                    let mut reader = reader;
                    let result = run(&owner, &commands, &mut reader, &mut pty, &mut engine);
                    owner.exited.store(true, Ordering::Release);
                    pty.cleanup();
                    engine.queue.clear();
                    let final_frame = match result {
                        Ok(code) => Frame::Exit { code },
                        Err(error) => Frame::Error(error),
                    };
                    finish(&owner, &commands, &mut reader, &mut engine, &final_frame);
                }
                Err(error) => {
                    let _ = ready.send(Err(error));
                }
            }
        })?;
    match started.recv() {
        Ok(Ok(())) => Ok((handle, task)),
        Ok(Err(error)) => {
            let _ = task.join();
            Err(error)
        }
        Err(error) => {
            let _ = task.join();
            Err(io::Error::other(error))
        }
    }
}
struct Engine {
    parser: Parser,
    projection: Projection,
    size: wire::Size,
    queue: VecDeque<Pending>,
    budget: Arc<Budget>,
    title: String,
    fault: Option<String>,
    viewer: Option<Viewer>,
    attachment: u64,
    last_sequence: u64,
    dirty: bool,
    baseline: bool,
    hold: Option<Instant>,
    frames: FrameAllowance,
    /// when the shell last wrote anything.
    output: Instant,
    /// the states the viewer has not reported seeing: revision, and when sent.
    unseen: VecDeque<(u64, Instant)>,
    /// how long the viewer's path takes to report a state when nothing queues.
    round_trip: RoundTrip,
    /// how many states may be unseen at once; `None` until the viewer first
    /// reports, when only history waits for it.
    window: Option<usize>,
    /// the newest state sent when the window last shrank: later reports of
    /// states sent before it describe the same queue.
    shrunk: u64,
}
impl Engine {
    fn new(
        size: wire::Size,
        appearance: wire::Appearance,
        budget: Arc<Budget>,
    ) -> io::Result<Self> {
        let options = [
            Feature::Events,
            Feature::ExtendedReplies,
            Feature::SizeReports,
            Feature::SettingReports,
            Feature::Reflow,
            Feature::Palette,
        ]
        .into_iter()
        .collect::<Options>();
        let mut parser = Parser::with_options(
            fux_vt::Size::new(size.rows, size.cols).map_err(io::Error::other)?,
            1 << 20,
            options,
        )
        .map_err(io::Error::other)?;
        set_host_palette(&mut parser, appearance);
        set_graphics(&mut parser, size);
        let mut projection = Projection::default();
        projection.appearance = appearance;
        Ok(Self {
            parser,
            projection,
            size,
            queue: VecDeque::new(),
            budget,
            title: String::new(),
            fault: None,
            viewer: None,
            attachment: 0,
            last_sequence: 0,
            dirty: true,
            baseline: true,
            hold: None,
            frames: FrameAllowance::full(Instant::now()),
            output: Instant::now(),
            unseen: VecDeque::new(),
            round_trip: RoundTrip::default(),
            window: None,
            shrunk: 0,
        })
    }
    fn parse(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let mut sink = Replies {
            appearance: self.projection.appearance,
            queue: &mut self.queue,
            budget: &self.budget,
            title: &mut self.title,
            fault: &mut self.fault,
        };
        let used = match self.parser.process_until_stop(bytes, &mut sink) {
            Ok(Some((used, _))) => used,
            Ok(None) => bytes.len(),
            // Capacity has consumed this input. Fault, never replay it.
            Err(error) => return Err(error.to_string()),
        };
        if let Some(fault) = self.fault.take() {
            return Err(fault);
        }
        if self.parser.screen().mode(Mode::SynchronizedOutput) {
            self.hold.get_or_insert_with(Instant::now);
        } else {
            self.hold = None;
        }
        self.dirty = true;
        self.output = Instant::now();
        Ok(used)
    }
    fn attach(
        &mut self,
        answer: oneshot::Sender<Result<Attachment, String>>,
        appearance: wire::Appearance,
    ) {
        if answer.is_closed() {
            return;
        }
        self.appear(appearance);
        self.attachment += 1;
        self.last_sequence = 0;
        self.unseen.clear();
        self.round_trip = RoundTrip::default();
        self.window = None;
        self.shrunk = 0;
        // complete only the started front intent: cutting a paste/escape in half
        // would let the next controller's bytes change its meaning.
        let mut front = true;
        self.queue.retain(|p| {
            let keep = p.attachment.is_none() || (front && p.offset > 0);
            front = false;
            keep
        });
        let (send, frames) = channel::channel(64);
        self.viewer = Some(Viewer {
            sender: send,
            budget: Arc::default(),
            states: Arc::default(),
            refusal: None,
        });
        self.baseline = true;
        self.dirty = true;
        self.publish(true);
        let _ = answer.send(Ok(Attachment {
            epoch: self.attachment,
            frames,
        }));
    }
    fn command(&mut self, command: Command, credit: Credit, pty: &Pty) -> Result<(), String> {
        // this is owner admission, after any queued takeover, not WS receipt.
        if command.attachment != self.attachment
            || self
                .viewer
                .as_ref()
                .is_none_or(|v| v.sender.is_closed() || v.refusal.is_some())
        {
            return Ok(());
        }
        if command.sequence <= self.last_sequence {
            self.refuse("duplicate or out-of-order terminal input; input was not admitted");
            return Ok(());
        }
        self.last_sequence = command.sequence;
        let bytes = match command.input {
            Input::Key(key) => key
                .encode(
                    self.parser.screen().mode(Mode::ApplicationCursor),
                    self.parser.screen().mode(Mode::ApplicationKeypad),
                )
                .unwrap_or_default(),
            Input::Text(text) => text.into_bytes(),
            Input::Paste(text) => {
                let text = text.replace(['\x1b', '\u{9b}'], "");
                if self.parser.screen().mode(Mode::BracketedPaste) {
                    format!("\x1b[200~{text}\x1b[201~").into_bytes()
                } else {
                    text.into_bytes()
                }
            }
            Input::Resize(size) => {
                if !size.valid() {
                    self.refuse("invalid terminal size; input was not admitted");
                    return Ok(());
                }
                if size == self.size {
                    return Ok(());
                }
                let grid_changed = size.cols != self.size.cols || size.rows != self.size.rows;
                pty.resize(size).map_err(|e| e.to_string())?;
                if grid_changed {
                    self.parser
                        .resize(fux_vt::Size::new(size.rows, size.cols).map_err(|e| e.to_string())?)
                        .map_err(|e| e.to_string())?;
                    self.projection.reset();
                    self.baseline = true;
                }
                set_graphics(&mut self.parser, size);
                self.size = size;
                self.dirty = true;
                self.hold = None;
                Vec::new()
            }
            Input::Resync => {
                self.baseline = true;
                self.dirty = true;
                Vec::new()
            }
            // a report reaches the owner through its handle, never this queue.
            Input::Seen(_) => return Ok(()),
            Input::Appearance(appearance) => {
                self.appear(appearance);
                Vec::new()
            }
        };
        if bytes.len() > credit.bytes {
            self.refuse(
                "terminal input expansion exceeded admission credit; input was not admitted",
            );
            return Ok(());
        }
        if !bytes.is_empty() {
            self.queue.push_back(Pending {
                bytes,
                offset: 0,
                _credit: credit,
                attachment: Some(self.attachment),
            });
        }
        Ok(())
    }
    /// Shows `appearance`'s default colors: in query replies from now on,
    /// and in the next state's palette. Rows name colors symbolically, so
    /// none is sent again.
    fn appear(&mut self, appearance: wire::Appearance) {
        if appearance == self.projection.appearance {
            return;
        }
        self.projection.appearance = appearance;
        set_host_palette(&mut self.parser, appearance);
        self.dirty = true;
    }
    /// The viewer took every state up to `revision`. How long the one it names
    /// took, against the least any took lately, says whether states queue on
    /// the way: on time, one more may be in flight; late, half as many.
    fn seen(&mut self, revision: u64) {
        let newest = self.unseen.back().map_or(revision, |(sent, _)| *sent);
        while let Some(&(sent, at)) = self.unseen.front() {
            if sent > revision {
                break;
            }
            self.unseen.pop_front();
            if sent != revision {
                continue;
            }
            let took = at.elapsed();
            self.round_trip.sample(took);
            let least = self.round_trip.least().unwrap_or(took);
            let window = self.window.get_or_insert(WINDOW);
            if took <= least + least / 4 + FRAME / 2 {
                *window = (*window + 1).min(UNSEEN);
            } else if took > least + least / 2 + FRAME && sent > self.shrunk {
                *window = (*window / 2).max(WINDOW);
                self.shrunk = newest;
            }
        }
    }
    /// Whether another state would only queue behind those in flight. A
    /// socket accepts far more than a slow link delivers, so what was written
    /// says nothing about what arrived: only the viewer's reports do. The
    /// window they set keeps the newest screen close behind the viewer, and
    /// history, which nothing waits for, from getting ahead of the screen.
    fn congested(&mut self) -> bool {
        // a viewer that stopped reporting must not stop the terminal for good.
        while self
            .unseen
            .front()
            .is_some_and(|(_, at)| at.elapsed() > UNSEEN_LIMIT)
        {
            self.unseen.pop_front();
        }
        let window = match self.window {
            Some(window) => window,
            // until its first report, a viewer's screen is not held back.
            None if self.dirty => UNSEEN,
            None => WINDOW,
        };
        self.unseen.len() >= window
    }
    fn refuse(&mut self, reason: &str) {
        if let Some(viewer) = &mut self.viewer {
            viewer.refusal = Some(reason.into());
        }
        self.publish(true);
    }
    fn publish(&mut self, force: bool) {
        if let Some(viewer) = &self.viewer
            && let Some(reason) = &viewer.refusal
        {
            // retain the final refusal until capacity wakes us; never kill PTY.
            if let Ok(bytes) = Frame::Error(reason.clone()).encode()
                && viewer.send(bytes).is_ok()
            {
                self.viewer = None;
            }
            return;
        }
        // history the viewer lacks is owed even when the screen is unchanged,
        // and is all there is to send then.
        if !(self.dirty || self.projection.behind) {
            return;
        }
        // the frame interval paces what a reader watches. History alone is a
        // transfer nobody watches, and the viewer's reports already pace it.
        let screen = self.dirty;
        let history = self.history_due(force);
        if !screen && !history {
            return;
        }
        if self.viewer.is_none() || self.congested() || (!force && screen && self.wait().is_some())
        {
            return;
        }
        let Some(viewer) = &self.viewer else {
            return;
        };
        if viewer.sender.is_closed() {
            self.viewer = None;
            return;
        }
        // coalesce before projection constructs a patch. A queued dependent
        // patch is never replaced or dropped. A slow socket cannot stop parsing.
        if viewer.saturated() {
            return;
        }
        let state = self.projection.state(
            self.parser.screen(),
            self.size,
            self.attachment,
            &self.title,
            self.baseline,
            history,
        );
        let revision = state.revision;
        let Ok(bytes) = Frame::State(state).encode() else {
            self.fault = Some("terminal render frame exceeded its bound".into());
            self.dirty = false;
            return;
        };
        if viewer.enqueue(bytes, true).is_ok() {
            self.dirty = false;
            self.baseline = false;
            if screen {
                self.frames.ready = self.frames.ready.saturating_sub(1);
            }
            self.unseen.push_back((revision, Instant::now()));
        }
    }
    /// Whether the next state may carry backlogged history: only one that
    /// has no changed screen to carry, so history never delays what a reader
    /// watches. It follows at once when it extends what the viewer holds.
    /// Once output has evicted the viewer's newest row, any chunk would be
    /// evicted before the next, so the backlog starts over only when output
    /// has settled.
    fn history_due(&self, force: bool) -> bool {
        !self.dirty
            && (force
                || self.projection.anchored(self.parser.screen())
                || self.output.elapsed() >= SETTLE)
    }
    /// How long until this terminal can publish with no further output: a
    /// withheld state, or history the viewer still lacks. `None` when there
    /// is nothing to publish, or when only the viewer's capacity is awaited,
    /// which wakes the owner by itself.
    fn due(&mut self) -> Option<Duration> {
        if !(self.dirty || self.projection.behind)
            || self.viewer.as_ref().is_none_or(Viewer::saturated)
            || self.congested()
        {
            return None;
        }
        if self.dirty {
            Some(self.wait().unwrap_or_default())
        } else if self.history_due(false) {
            Some(Duration::ZERO)
        } else {
            Some(SETTLE.saturating_sub(self.output.elapsed()))
        }
    }
    /// How long a pending state must still wait: for synchronized output to
    /// end, and for the frame interval to allow another. `None` is now.
    fn wait(&mut self) -> Option<Duration> {
        let now = Instant::now();
        let frame = self.frames.wait(now);
        let hold = self
            .hold
            .and_then(|start| HOLD.checked_sub(now.saturating_duration_since(start)));
        hold.max(frame).filter(|left| !left.is_zero())
    }
    fn write(&mut self, pty: &mut Pty) -> io::Result<()> {
        let mut remaining = READ_BYTES;
        for _ in 0..16 {
            if remaining == 0 {
                break;
            }
            let Some(front) = self.queue.front_mut() else {
                break;
            };
            let end = (front.offset + remaining).min(front.bytes.len());
            match pty.write(&front.bytes[front.offset..end]) {
                Ok(0) => return Err(io::Error::other("terminal PTY write returned zero")),
                Ok(n) => {
                    front.offset += n;
                    remaining -= n;
                    if front.offset == front.bytes.len() {
                        self.queue.pop_front();
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}
fn attach(
    owner: &Handle,
    engine: &mut Engine,
    answer: oneshot::Sender<Result<Attachment, String>>,
    appearance: wire::Appearance,
) {
    // a report belongs to the viewer that made it: left in place, one too
    // high would stand for every later viewer and switch their flow control
    // off.
    owner.seen.store(0, Ordering::Release);
    engine.attach(answer, appearance);
}
#[allow(clippy::too_many_lines)] // one bounded turn makes parser/input/write/read ordering explicit
fn run(
    owner: &Handle,
    commands: &mpsc::Receiver<Request>,
    wake: &mut UnixStream,
    pty: &mut Pty,
    engine: &mut Engine,
) -> Result<Option<i32>, String> {
    let mut buffer = [0u8; READ_BYTES];
    let mut input = Vec::new();
    let mut offset = 0;
    let mut ended = None;
    let mut drained = false;
    let mut final_bytes = 0usize;
    loop {
        if owner.closed.load(Ordering::Acquire) {
            return Ok(None);
        }
        // parser owed work runs even with empty input. One bounded parser call
        // per turn yields to commands and writes, including a zero-byte Budget.
        if offset < input.len() || engine.parser.has_work_left() {
            offset += engine.parse(&input[offset..])?;
            if offset == input.len() {
                input.clear();
                offset = 0;
            }
        }
        for _ in 0..16 {
            match commands.try_recv() {
                Ok(Request::Attach(answer, appearance)) => {
                    attach(owner, engine, answer, appearance);
                }
                Ok(Request::Input(command, credit)) => engine.command(command, credit, pty)?,
                Err(_) => break,
            }
        }
        engine.seen(owner.seen.load(Ordering::Acquire));
        if let Err(error) = engine.write(pty) {
            if error.raw_os_error() != Some(nix::libc::EIO) {
                return Err(error.to_string());
            }
            if ended.is_none() {
                ended = pty.exited().map_err(|e| e.to_string())?;
            }
            if ended.is_none() {
                return Err(error.to_string());
            }
            // final parsed queries can outlive the slave. Preserve its actual
            // exit status and drain remaining output; replies have no reader.
            engine.queue.clear();
        }
        if input.is_empty() && !engine.parser.has_work_left() {
            while input.len() < BURST_BYTES {
                match pty.read(&mut buffer) {
                    Ok(0) => {
                        drained = true;
                        break;
                    }
                    Ok(n) => {
                        drained = false;
                        if ended.is_some() {
                            final_bytes += n;
                            if final_bytes > 64 << 10 {
                                return Err("terminal final output exceeded bounded drain".into());
                            }
                        }
                        input.extend_from_slice(&buffer[..n]);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        if ended.is_some() {
                            drained = true;
                        }
                        break;
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) if e.raw_os_error() == Some(nix::libc::EIO) => {
                        drained = true;
                        break;
                    }
                    Err(e) => return Err(e.to_string()),
                }
            }
        }
        engine.publish(false);
        if let Some(fault) = engine.fault.take() {
            return Err(fault);
        }
        if ended.is_none() {
            ended = pty.exited().map_err(|e| e.to_string())?;
            if ended.is_some() {
                pty.cleanup();
            }
        }
        if let Some(status) = ended
            && drained
            && input.is_empty()
            && !engine.parser.has_work_left()
        {
            engine.publish(true);
            return Ok(status.code());
        }
        // output gathered before the slave closed is parsed before this wait.
        if drained && ended.is_none() && input.is_empty() && !engine.parser.has_work_left() {
            let mut fds = [PollFd::new(wake.as_fd(), PollFlags::POLLIN)];
            match poll(&mut fds, 25u16) {
                Ok(_) => {}
                Err(nix::errno::Errno::EINTR) => continue,
                Err(error) => return Err(error.to_string()),
            }
            while wake.read(&mut buffer).is_ok_and(|n| n > 0) {}
            continue;
        }
        let mut flags = PollFlags::POLLIN;
        if !engine.queue.is_empty() {
            flags |= PollFlags::POLLOUT;
        }
        let mut fds = [
            PollFd::new(pty.master.as_fd(), flags),
            PollFd::new(wake.as_fd(), PollFlags::POLLIN),
        ];
        let busy = !input.is_empty() || engine.parser.has_work_left();
        let due = if busy { None } else { engine.due() };
        // a state withheld for the frame interval goes out as soon as output
        // pauses; synchronized output and deferred history wait in full.
        let pausing = due.is_some() && engine.dirty && engine.hold.is_none();
        let timeout = if busy {
            nix::poll::PollTimeout::ZERO
        } else if let Some(left) = due {
            // poll counts whole milliseconds: round a deadline up, but not
            // the pause, which is already the least it can wait.
            let left = if left.is_zero() || (pausing && left > QUIET) {
                left.min(QUIET)
            } else {
                left + Duration::from_millis(1)
            };
            u16::try_from(left.as_millis()).unwrap_or(250).into()
        } else {
            // PTY/commands/capacity changes wake immediately. This deadline
            // only reaps shells whose quiet descendants retain the slave.
            1000u16.into()
        };
        match poll(&mut fds, timeout) {
            // nothing arrived while a state waited: the output has paused.
            Ok(0) if pausing => engine.frames.ready = engine.frames.ready.max(1),
            Ok(_) => {}
            Err(nix::errno::Errno::EINTR) => continue,
            Err(error) => return Err(error.to_string()),
        }
        while wake.read(&mut buffer).is_ok_and(|n| n > 0) {}
    }
}
// An exited terminal remains inspectable/attachable until explicit close. Reliable
// final status follows its last state, never a best-effort send into a full queue.
fn finish(
    owner: &Handle,
    commands: &mpsc::Receiver<Request>,
    wake: &mut UnixStream,
    engine: &mut Engine,
    final_frame: &Frame,
) {
    let bytes = final_frame.encode().unwrap_or_default();
    let mut sent = false;
    while !owner.closed.load(Ordering::Acquire) {
        for _ in 0..16 {
            match commands.try_recv() {
                Ok(Request::Attach(answer, appearance)) => {
                    attach(owner, engine, answer, appearance);
                    sent = false;
                }
                Ok(Request::Input(_, credit)) => drop(credit),
                Err(_) => break,
            }
        }
        // an exited terminal still owes its viewer the last screen and the
        // history it lacks, at the pace the viewer's reports allow.
        engine.seen(owner.seen.load(Ordering::Acquire));
        engine.publish(true);
        engine.publish(true);
        if !engine.dirty
            && !engine.projection.behind
            && !sent
            && let Some(viewer) = &engine.viewer
            && viewer.send(bytes.clone()).is_ok()
        {
            sent = true;
            engine.viewer = None;
        }
        if engine.fault.take().is_some() {
            engine.dirty = false;
        }
        let mut fds = [PollFd::new(wake.as_fd(), PollFlags::POLLIN)];
        // reports and sent frames wake this; the deadline only covers a
        // viewer that stopped reporting, whose unseen states then expire.
        let owed = engine.viewer.is_some() && (engine.dirty || engine.projection.behind);
        let timeout = if owed {
            1000u16.into()
        } else {
            nix::poll::PollTimeout::NONE
        };
        match poll(&mut fds, timeout) {
            Ok(_) => {}
            Err(nix::errno::Errno::EINTR) => continue,
            Err(_) => return,
        }
        let mut buffer = [0; 128];
        while wake.read(&mut buffer).is_ok_and(|n| n > 0) {}
    }
}

struct Replies<'a> {
    appearance: wire::Appearance,
    queue: &'a mut VecDeque<Pending>,
    budget: &'a Arc<Budget>,
    title: &'a mut String,
    fault: &'a mut Option<String>,
}
impl Sink for Replies<'_> {
    fn reply(&mut self, bytes: &[u8]) {
        match self.budget.take(bytes.len(), TOTAL_BYTES) {
            Ok(credit) => self.queue.push_back(Pending {
                bytes: bytes.to_vec(),
                offset: 0,
                _credit: credit,
                attachment: None,
            }),
            Err(error) => *self.fault = Some(error),
        }
    }
    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Title(title) => {
                let text = String::from_utf8_lossy(title.bytes);
                text[..text.floor_char_boundary(4096.min(text.len()))].clone_into(self.title);
            }
            Event::ColorQuery { number, bel } => {
                let color = default_color(self.appearance, number);
                let end = if bel { "\x07" } else { "\x1b\\" };
                self.reply(
                    format!(
                        "\x1b]{number};rgb:{:04x}/{:04x}/{:04x}{end}",
                        ((color >> 16) & 255) * 257,
                        ((color >> 8) & 255) * 257,
                        (color & 255) * 257
                    )
                    .as_bytes(),
                );
            }
            // clipboard, bell and notifications are deliberately suppressed.
            _ => {}
        }
    }
}
/// Tells the parser the ANSI colors of `appearance`, which answer a
/// program's query of an entry it has not set.
fn set_host_palette(parser: &mut Parser, appearance: wire::Appearance) {
    parser.set_host_palette(std::array::from_fn(|i| {
        let [_, r, g, b] = palette(appearance, u8::try_from(i).unwrap_or(0)).to_be_bytes();
        Some(fux_vt::Rgb { r, g, b })
    }));
}
fn set_graphics(parser: &mut Parser, size: wire::Size) {
    parser.set_host_graphics(
        fux_vt::CellSize::new(size.cell_width, size.cell_height)
            .map_or(fux_vt::Graphics::Text, fux_vt::Graphics::Cell),
    );
}

#[cfg(test)]
mod tests;
