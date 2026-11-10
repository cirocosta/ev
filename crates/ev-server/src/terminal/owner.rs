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
/// how long output must pause before a withheld state is sent regardless of
/// the frame interval: the end of a command's output is not a flood.
const QUIET: Duration = Duration::from_millis(1);
/// the least time between two chunks of backlogged history while the screen
/// is also changing. Output that scrolls past faster than the viewer can
/// follow sends the visible rows each frame; the scrollback follows chunk
/// by chunk at this interval, and without it once the screen is still.
const HISTORY: Duration = Duration::from_millis(250);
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
    Attach(oneshot::Sender<Result<Attachment, String>>),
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
        self.kick();
    }
    fn kick(&self) {
        let _ = (&self.wake).write(&[1]);
    }
    pub fn frame_sent(&self) {
        self.kick();
    }
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.kick();
    }
    pub async fn attach(&self) -> Result<Attachment, String> {
        let (send, recv) = oneshot::channel();
        self.commands
            .try_send(Request::Attach(send))
            .map_err(|_| "terminal owner unavailable".to_owned())?;
        self.kick();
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
        self.kick();
        Ok(())
    }
}
#[cfg(not(test))]
pub(super) fn spawn(
    cwd: String,
    session: String,
    size: wire::Size,
) -> io::Result<(Arc<Handle>, std::thread::JoinHandle<()>)> {
    spawn_with_shell(cwd, session, size, None)
}
struct ExitFlag<'a>(&'a AtomicBool);
impl Drop for ExitFlag<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
pub(super) fn spawn_with_shell(
    cwd: String,
    session: String,
    size: wire::Size,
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
                Engine::new(size, owner.budget.clone()).map(|engine| (pty, engine))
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
                    owner.exited.store(true, Ordering::Release);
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
    /// the states that may be published now, and when that was last counted.
    frames: (u32, Instant),
    /// when a state last carried backlogged history.
    history: Instant,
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
    fn new(size: wire::Size, budget: Arc<Budget>) -> io::Result<Self> {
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
        parser.set_host_palette(std::array::from_fn(|i| {
            let n = palette(u8::try_from(i).unwrap_or(0));
            let [_, r, g, b] = n.to_be_bytes();
            Some(fux_vt::Rgb { r, g, b })
        }));
        set_graphics(&mut parser, size);
        Ok(Self {
            parser,
            projection: Projection::default(),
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
            frames: (FRAME_BURST, Instant::now()),
            history: Instant::now(),
            output: Instant::now(),
            unseen: VecDeque::new(),
            round_trip: RoundTrip::default(),
            window: None,
            shrunk: 0,
        })
    }
    fn parse(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let mut sink = Replies {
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
    fn attach(&mut self, answer: oneshot::Sender<Result<Attachment, String>>) {
        if answer.is_closed() {
            return;
        }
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
            // reports reach the owner through its handle, not this queue.
            Input::Seen(revision) => {
                self.seen(revision);
                return Ok(());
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
                self.frames.0 = self.frames.0.saturating_sub(1);
            }
            self.unseen.push_back((revision, Instant::now()));
            if history {
                self.history = Instant::now();
            }
        }
    }
    /// Whether the next state may carry backlogged history. One that extends
    /// what the viewer holds may: every 250 ms while the screen changes, at
    /// once while it is still. Once output has evicted the viewer's newest
    /// row, any chunk would be evicted before the next, so the backlog
    /// starts over only when output has settled.
    fn history_due(&self, force: bool) -> bool {
        let anchored = self.projection.anchored(self.parser.screen());
        if self.dirty {
            anchored && self.history.elapsed() >= HISTORY
        } else {
            force || anchored || self.output.elapsed() >= SETTLE
        }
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
        let (frames, counted) = &mut self.frames;
        let earned = now.saturating_duration_since(*counted).as_nanos() / FRAME.as_nanos();
        if earned > 0 {
            *frames = frames
                .saturating_add(u32::try_from(earned).unwrap_or(FRAME_BURST))
                .min(FRAME_BURST);
            // a full allowance starts counting afresh; a partial one keeps
            // its phase so the steady rate is exact.
            *counted = if *frames == FRAME_BURST {
                now
            } else {
                *counted + FRAME * u32::try_from(earned).unwrap_or(1)
            };
        }
        let frame =
            (*frames == 0).then(|| FRAME.saturating_sub(now.saturating_duration_since(*counted)));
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
                Ok(Request::Attach(answer)) => engine.attach(answer),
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
            Ok(0) if pausing => engine.frames.0 = engine.frames.0.max(1),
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
                Ok(Request::Attach(answer)) => {
                    engine.attach(answer);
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
                let color = default_color(number);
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
fn set_graphics(parser: &mut Parser, size: wire::Size) {
    parser.set_host_graphics(
        fux_vt::CellSize::new(size.cell_width, size.cell_height)
            .map_or(fux_vt::Graphics::Text, fux_vt::Graphics::Cell),
    );
}

#[cfg(test)]
mod tests {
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
        Engine::new(size(), Arc::default()).unwrap()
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
    fn parser_budget_and_synchronized_output_continue_to_answer_queries() {
        let mut e = engine();
        let bytes = format!(
            "{}\x1b[?2026hinside\x1b[6n{}\x1b[?2026l",
            "line\r\n".repeat(8000),
            "\x1b[9999b".repeat(8)
        );
        feed(&mut e, bytes.as_bytes());
        assert!(!e.parser.has_work_left());
        assert!(!e.parser.screen().mode(Mode::SynchronizedOutput));
        assert_ne!(queued(&e), [] as [u8; 0]);
    }
    #[test]
    fn history_identity_is_intrinsic_for_identical_lines_and_append_is_not_full_resend() {
        let mut e = engine();
        feed(&mut e, b"same\r\nsame\r\nsame\r\nsame\r\n");
        let first = state(&mut e, true);
        assert!(first.history_add.len() >= 2);
        assert_ne!(first.history_add[0], first.history_add[1]);
        let ids = first.history_add.clone();
        let scans = e.projection.reconciliations;
        feed(&mut e, b"same\r\n");
        let next = state(&mut e, false);
        assert_eq!(next.base, first.revision);
        assert_eq!(next.history_drop, 0);
        assert_eq!(next.history_add.len(), 1);
        assert!(next.rows.len() <= 4);
        assert_eq!(e.projection.reconciliations, scans);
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
        let scans = e.projection.reconciliations;
        feed(&mut e, b"identical-wide-\xe6\x97\xa5\r\n");
        let b = state(&mut e, false);
        assert!(b.history_drop > 0);
        assert!(b.history_add.len() <= 2);
        assert_eq!(scans, e.projection.reconciliations);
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
        e.attach(send);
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
        e.attach(send);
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
    #[tokio::test]
    async fn final_output_survives_short_lived_child_and_reattach() {
        let (handle, task) = spawn_with_shell(
            std::env::temp_dir().to_string_lossy().into_owned(),
            "test".into(),
            size(),
            Some((
                "/bin/sh".into(),
                vec!["-c".into(), "printf FINAL_MARKER; exit 7".into()],
            )),
        )
        .unwrap();
        let mut attachment = handle.attach().await.unwrap();
        let mut found = false;
        let mut ended = false;
        while let Some(output) =
            tokio::time::timeout(Duration::from_secs(5), attachment.frames.recv())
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
                _ => {}
            }
        }
        assert!(found && ended);
        drop(attachment);
        let mut again = handle.attach().await.unwrap();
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
    fn pending_partial_input_retains_credit_until_written_or_discarded() {
        let budget = Arc::new(Budget::default());
        let credit = budget.take(100, USER_BYTES).unwrap();
        let mut pending = Pending {
            bytes: vec![0; 100],
            offset: 0,
            _credit: credit,
            attachment: Some(1),
        };
        pending.offset = 99;
        assert_eq!(budget.0.load(Ordering::Acquire), 100);
        drop(pending);
        assert_eq!(budget.0.load(Ordering::Acquire), 0);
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
        e.attach(send);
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
        // the loop may end on the turn that published.
        feed(&mut e, b"\rowed");
        e.publish(false);
        states += take(&mut e, &mut attachment);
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
        e.attach(send);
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
    #[tokio::test]
    async fn slow_viewer_coalesces_before_patch_construction_without_blocking_parser() {
        let mut e = engine();
        let (send, recv) = oneshot::channel();
        e.attach(send);
        let mut attachment = recv.await.unwrap().unwrap();
        let initial = attachment.frames.recv().await.unwrap();
        let Frame::State(first) = Frame::decode(&initial.bytes).unwrap() else {
            panic!()
        };
        drop(initial);
        let projected = e.projection.projected_rows;
        let viewer = e.viewer.as_ref().unwrap();
        for sequence in 0..64 {
            viewer
                .send(
                    Frame::Ack {
                        attachment: 1,
                        sequence,
                    }
                    .encode()
                    .unwrap(),
                )
                .unwrap();
        }
        feed(&mut e, b"obsolete");
        e.publish(true);
        feed(&mut e, b"\rlatest");
        e.publish(true);
        assert_eq!(e.projection.projected_rows, projected);
        while attachment.frames.try_recv().is_ok() {}
        e.publish(true);
        let output = attachment.frames.recv().await.unwrap();
        let Frame::State(last) = Frame::decode(&output.bytes).unwrap() else {
            panic!()
        };
        assert_eq!(last.base, first.revision);
        assert!(
            last.rows
                .iter()
                .flat_map(|r| &r.runs)
                .any(|r| r.text.contains("latest"))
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
    fn transport_capacity_release_wakes_owner_without_a_display_tick() {
        let (wake, reader) = UnixStream::pair().unwrap();
        let (commands, _) = mpsc::sync_channel(1);
        let handle = Handle {
            commands,
            wake,
            budget: Arc::default(),
            closed: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            seen: std::sync::atomic::AtomicU64::new(0),
        };
        let mut fds = [PollFd::new(reader.as_fd(), PollFlags::POLLIN)];
        assert_eq!(poll(&mut fds, 0u16).unwrap(), 0);
        handle.frame_sent();
        assert_eq!(poll(&mut fds, 0u16).unwrap(), 1);
        assert!(fds[0].revents().unwrap().contains(PollFlags::POLLIN));
    }
    #[test]
    fn wide_wrap_spacer_is_authoritative_metadata_not_text_matching() {
        let mut e = engine();
        e.parser.resize(fux_vt::Size::new(3, 4).unwrap()).unwrap();
        e.size.cols = 4;
        e.projection.reset();
        feed(&mut e, "abc界".as_bytes());
        let s = state(&mut e, true);
        let first = s.rows.iter().find(|r| r.id == s.live[0]).unwrap();
        assert!(first.continues && first.spacer);
    }
    #[test]
    fn cancelled_attachment_does_not_fence_a_healthy_controller() {
        let mut e = engine();
        let (send, recv) = oneshot::channel();
        drop(recv);
        e.attach(send);
        assert_eq!(e.attachment, 0);
        assert!(e.viewer.is_none());
    }
    #[tokio::test]
    async fn review_saturated_states_keep_controller_and_coalesce_final_state() {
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
        e.attach(send);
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
        for sequence in 1..100 {
            let credit = e.budget.take(64, USER_BYTES).unwrap();
            e.command(
                Command {
                    attachment: attachment.epoch,
                    sequence,
                    input: Input::Text("\x03".into()),
                },
                credit,
                &pty,
            )
            .unwrap();
        }
        assert!(e.viewer.is_some(), "ack saturation detached controller");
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
    async fn review_takeover_completes_only_partially_started_front_paste() {
        let mut e = engine();
        let (send, recv) = oneshot::channel();
        e.attach(send);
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
        e.attach(send);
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
    async fn review_initial_resize_is_noop_and_metrics_preserve_identity() {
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
        e.attach(send);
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
    fn review_wide_spacer_cache_tracks_next_row_and_history_boundary() {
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
    async fn review_bad_sequence_refuses_viewer_without_faulting_owner() {
        let root = tempfile::tempdir().unwrap();
        let mut pty = Pty::spawn(
            root.path().to_str().unwrap(),
            "test",
            size(),
            Some(("/bin/sh", &["-c", "sleep 60"])),
        )
        .unwrap();
        let mut e = engine();
        let (send, recv) = oneshot::channel();
        e.attach(send);
        let old = recv.await.unwrap().unwrap();
        for sequence in [2, 2, 1] {
            let credit = e.budget.take(64, USER_BYTES).unwrap();
            assert!(
                e.command(
                    Command {
                        attachment: old.epoch,
                        sequence,
                        input: Input::Text("x".into())
                    },
                    credit,
                    &pty
                )
                .is_ok(),
                "viewer error must not exit owner loop"
            );
        }
        let (send, recv) = oneshot::channel();
        e.attach(send);
        let new = recv.await.unwrap().unwrap();
        let credit = e.budget.take(64, USER_BYTES).unwrap();
        e.command(
            Command {
                attachment: new.epoch,
                sequence: 1,
                input: Input::Text("LIVE".into()),
            },
            credit,
            &pty,
        )
        .unwrap();
        assert_eq!(queued(&e), b"LIVE");
        assert!(pty.exited().unwrap().is_none());
    }

    #[tokio::test]
    async fn review_megabyte_baseline_allows_continuous_slow_progress() {
        use tokio::io::AsyncReadExt as _;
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
        let mut e = engine();
        let mut baseline = state(&mut e, true);
        baseline.size.cols = 500;
        baseline.history_add = (100..2100).collect();
        baseline.rows.extend((100..2100).map(|id| wire::Row {
            id,
            version: 1,
            width: 500,
            copy_width: 500,
            continues: false,
            spacer: false,
            runs: vec![wire::Run {
                x: 0,
                width: 500,
                text: "x".repeat(500),
                fg: 0,
                bg: 1,
                flags: 0,
                glyphs: Vec::new(),
            }],
        }));
        let bytes = Frame::State(baseline).encode().unwrap();
        assert!(bytes.len() > 1_000_000);
        let expected = bytes.len() + 10; // unmasked binary WS header with u64 length
        let (sender, frames) = channel::channel(2);
        let budget = Arc::new(Budget::default());
        sender
            .send(Output {
                _credit: budget.take(bytes.len(), 2 * wire::MAX_FRAME).unwrap(),
                bytes,
                state: None,
            })
            .await
            .unwrap();
        drop(sender);
        let (io, mut client) = tokio::io::duplex(8192);
        let ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
            io,
            tokio_tungstenite::tungstenite::protocol::Role::Server,
            None,
        )
        .await;
        let task = tokio::spawn(super::super::connection(
            ws,
            handle,
            Attachment { epoch: 1, frames },
            super::super::Deflate::new(false),
        ));
        let mut received = 0;
        let mut buffer = [0; 8192];
        loop {
            let n = client.read(&mut buffer).await.unwrap();
            if n == 0 {
                break;
            }
            received += n;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        task.await.unwrap();
        assert_eq!(received, expected, "progressing baseline was cut short");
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
    async fn review_input_admission_refusal_is_explicit_and_final_for_viewer_only() {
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
                handle.commands.try_send(Request::Attach(send)).unwrap();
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
    async fn review_invalid_resize_and_expansion_refuse_without_mutating_or_killing() {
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
            e.attach(send);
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
    async fn review_sequence_violation_detaches_but_real_shell_reattaches() {
        let root = tempfile::tempdir().unwrap();
        let (handle, task) = spawn_with_shell(
            root.path().to_string_lossy().into_owned(),
            "test".into(),
            size(),
            Some((
                "/bin/sh".into(),
                vec![
                    "-c".into(),
                    "stty -echo; while IFS= read -r line; do printf '%s\\r\\n' \"$line\"; done"
                        .into(),
                ],
            )),
        )
        .unwrap();
        let mut old = handle.attach().await.unwrap();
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
        let mut new = handle.attach().await.unwrap();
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

    #[tokio::test]
    async fn review_final_query_preserves_clean_exit_code() {
        let root = tempfile::tempdir().unwrap();
        let (handle, task) = spawn_with_shell(
            root.path().to_string_lossy().into_owned(),
            "test".into(),
            size(),
            Some((
                "/bin/sh".into(),
                vec!["-c".into(), "printf 'FINAL\\033[6n'; exit 3".into()],
            )),
        )
        .unwrap();
        let mut attachment = handle.attach().await.unwrap();
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            let mut found = false;
            loop {
                let output = attachment.frames.recv().await.unwrap();
                match Frame::decode(&output.bytes).unwrap() {
                    Frame::State(s) => {
                        found |= s
                            .rows
                            .iter()
                            .flat_map(|r| &r.runs)
                            .any(|r| r.text.contains("FINAL"));
                    }
                    Frame::Exit { code } => break (found, code, None),
                    Frame::Error(error) => break (found, None, Some(error)),
                    Frame::Ack { .. } => {}
                }
            }
        })
        .await
        .unwrap();
        handle.close();
        task.join().unwrap();
        assert_eq!(result, (true, Some(3), None));
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn review_burst_input_preserves_exhausted_budget_reason_over_tcp() {
        let root = tempfile::tempdir().unwrap();
        let (handle, task) = spawn_with_shell(
            root.path().to_string_lossy().into_owned(),
            "test".into(),
            size(),
            Some(("/bin/sh".into(), vec!["-c".into(), "sleep 60".into()])),
        )
        .unwrap();
        let _credit = handle.budget.take(USER_BYTES, USER_BYTES).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = ev_client::Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let server_handle = handle.clone();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(socket).await.unwrap();
            let attachment = server_handle.attach().await.unwrap();
            super::super::connection(
                ws,
                server_handle,
                attachment,
                super::super::Deflate::new(false),
            )
            .await;
        });
        let connection = client.attach_terminal(&"a".repeat(32)).unwrap();
        loop {
            if matches!(
                connection.frames.recv().await.unwrap().unwrap(),
                Frame::State(_)
            ) {
                break;
            }
        }
        for _ in 0..3 {
            connection
                .input
                .send(Input::Paste("x".repeat(32 << 10)))
                .unwrap();
        }
        let frame = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let frame = connection.frames.recv().await.unwrap();
                if !matches!(frame, Ok(Frame::State(_))) {
                    break frame;
                }
            }
        })
        .await
        .unwrap();
        server.await.unwrap();
        handle.close();
        task.join().unwrap();
        assert!(
            matches!(frame,Ok(Frame::Error(ref reason)) if reason.contains("not admitted")),
            "{frame:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn review_refusal_completes_close_handshake_with_unread_burst() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::{Message, protocol::frame::coding::CloseCode};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let root = tempfile::tempdir().unwrap();
        let (handle, task) = spawn_with_shell(
            root.path().to_string_lossy().into_owned(),
            "test".into(),
            size(),
            Some(("/bin/sleep".into(), vec!["60".into()])),
        )
        .unwrap();
        let _credit = handle.budget.take(USER_BYTES, USER_BYTES).unwrap();
        let server_handle = handle.clone();
        let mut server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(socket).await.unwrap();
            let attachment = server_handle.attach().await.unwrap();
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
    fn review_close_kills_owned_ignoring_foreground_job_in_separate_group() {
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
        let foreground = nix::unistd::tcgetpgrp(pty.master.as_fd()).unwrap();
        let mut guard = GroupGuard(Some(foreground));
        let text = String::from_utf8_lossy(&output);
        let shell_pid = text
            .lines()
            .find_map(|line| line.strip_prefix("SHELL_PID:"))
            .unwrap()
            .trim()
            .parse::<i32>()
            .unwrap();
        assert_ne!(
            foreground.as_raw(),
            shell_pid,
            "job must not share shell's process group"
        );
        println!("owned fixture shell pgid={shell_pid}, foreground pgid={foreground}");
        assert!(killpg(foreground, None).is_ok());
        assert_eq!(pty.write(b"go\n").unwrap(), 3);
        read_marker(&mut pty, "IGNORING_READY");
        pty.cleanup();
        let deadline = Instant::now() + Duration::from_secs(5);
        while killpg(foreground, None).is_ok() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(killpg(foreground, None), Err(nix::errno::Errno::ESRCH));
        guard.0 = None;
        drop(guard);
    }

    #[test]
    fn review_projection_preserves_explicit_space_without_implicit_padding() {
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
}
