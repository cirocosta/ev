//! Nonblocking question cards (#1890): Reply, Later, Resume and Try
//! again, as the iOS client does them. Where a card stands is the
//! journal's, in its row; this holds only what this window is doing about
//! it. An operation is kept on disk before it leaves, and a lost answer, a
//! reconnect or a relaunch sends that same operation again, never a new
//! one: the owner answers a repeated operation with its first receipt.

use std::path::PathBuf;
use std::sync::Arc;

use ev_live::{Command, Fate, RequestError, RequestId, Row, RowBody, SessionKey, Status as Follow};
use ev_protocol::async_question::{Action, Detail, Request, Status};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::app::Desk;
use crate::feed::hit::CardAct;
use crate::feed::model::{Card, Cards, Phase};
use crate::record::CardOperation;
use crate::wiring::Mail;

/// A card: its session and its id.
type CardKey = (SessionKey, Arc<str>);

enum Op {
    /// Reading the card's target, then keeping the operation on disk.
    Preparing,
    Sending(Box<Request>, RequestId),
    /// The answer was lost: Try again, or the session's next connection,
    /// sends it again.
    Uncertain(Box<Request>),
    /// Answered: its file is being removed. The card starts nothing new
    /// until it is, as a new operation is kept in the same file.
    Settling,
}

#[derive(Default)]
pub(crate) struct Questions {
    directory: Option<PathBuf>,
    /// The operations a past launch kept are being read: until they are,
    /// no card starts a new one, which could replace a kept operation
    /// whose outcome is unknown.
    loading: bool,
    ops: FxHashMap<CardKey, Op>,
    notices: FxHashMap<CardKey, Arc<str>>,
    /// Cards put away with Later. Not kept across launches.
    later: FxHashSet<CardKey>,
    /// Sessions whose follow was live at the last look: one that comes
    /// back sends its uncertain operations again.
    live: FxHashSet<SessionKey>,
    /// The follow snapshot each session's liveness was last read from:
    /// an unchanged one is not read again.
    seen: FxHashMap<SessionKey, u64>,
    /// `live` and `seen` follow the tabs: only while an operation is on
    /// its way, so a frame with none does no work.
    tracking: bool,
    /// The row of each card the reader acted on, so a change of its state
    /// repaints that row without walking the feed.
    rows: FxHashMap<CardKey, u64>,
    /// Sessions whose cards' looks are to be rebuilt, once each, when the
    /// current batch of changes ends.
    dirty: Vec<SessionKey>,
    /// What each session's rows paint, shared until it changes.
    looks: FxHashMap<SessionKey, Arc<Cards>>,
    empty: Arc<Cards>,
    /// A test holds each load and settlement until it sends once; none
    /// outside tests.
    hold: Option<Arc<std::sync::Mutex<std::sync::mpsc::Receiver<()>>>>,
}

/// Waits for the test that holds file work, if one does.
fn wait(hold: Option<&Arc<std::sync::Mutex<std::sync::mpsc::Receiver<()>>>>) {
    if let Some(hold) = hold {
        let _ = hold.lock().map(|held| held.recv());
    }
}

impl Questions {
    /// The cards of `session` as its rows paint them; no allocation.
    pub(crate) fn cards(&self, session: &SessionKey) -> Arc<Cards> {
        Arc::clone(self.looks.get(session).unwrap_or(&self.empty))
    }
}

/// Replies travel even if the card's tab has closed.
// one read card at a time travels; boxing it would allocate on the way
#[allow(clippy::large_enum_variant)]
pub enum Event {
    Loaded(Vec<CardOperation>),
    Read {
        key: SessionKey,
        question: Arc<str>,
        action: Action,
        from: Status,
        answer: Result<Detail, RequestError>,
    },
    Kept {
        key: SessionKey,
        request: Box<Request>,
        saved: Result<(), String>,
    },
    Settled {
        key: SessionKey,
        question: Arc<str>,
    },
}

const LOADING: &str = "Saved replies are still being read. Nothing was sent; try again.";
const UNREAD: &str = "The question could not be read. Nothing was sent.";
const MOVED: &str = "The question changed meanwhile. Nothing was sent.";
const UNSAVED: &str = "The reply could not be saved. Nothing was sent.";
const UNCONFIRMED: &str = "The reply was not confirmed. Try again sends the same reply.";

fn card_key(request: &Request, machine: &str) -> CardKey {
    (
        SessionKey::new(machine, &request.target.session),
        request.target.question.as_str().into(),
    )
}

impl Desk {
    fn question_worker(&self, work: impl FnOnce() -> Event + Send + 'static) -> bool {
        let inbox = Arc::clone(&self.inbox);
        let waker = self.cx.waker.clone();
        std::thread::Builder::new()
            .name("question-outbox".into())
            .spawn(move || inbox.push(Mail::Question(work()), &waker))
            .is_ok()
    }

    /// Reads the operations a past launch left on their way.
    pub(crate) fn load_questions(&mut self) {
        let Some(persist) = &self.persist else { return };
        let dir = persist.question_directory();
        self.questions.directory = Some(dir.clone());
        self.questions.loading = true;
        let hold = self.questions.hold.clone();
        let started = self.question_worker(move || {
            wait(hold.as_ref());
            let kept = CardOperation::load_all(&dir)
                .into_iter()
                .filter_map(|(_, entry)| entry.ok())
                .collect();
            Event::Loaded(kept)
        });
        if !started {
            // nothing kept can be read, so nothing new may be kept either
            self.questions.loading = false;
            self.questions.directory = None;
        }
    }

    /// Keeps replies where `main` does. Only a launch reads what is there,
    /// so each window sends its own.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn keep_questions_with(&mut self, main: &Self) {
        self.questions
            .directory
            .clone_from(&main.questions.directory);
    }

    /// What a click on a card's control does.
    pub(crate) fn card_act(&mut self, tab_index: usize, row: &Row, act: CardAct) {
        let RowBody::AsyncQuestion(card) = &*row.body else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        let key = (tab.key.clone(), Arc::clone(&card.id));
        self.questions.rows.insert(key.clone(), row.id.0);
        match act {
            CardAct::Later => {
                self.questions.later.insert(key.clone());
            }
            CardAct::Show => {
                self.questions.later.remove(&key);
            }
            CardAct::Reply => {
                if card.status != Status::Open || self.questions.ops.contains_key(&key) {
                    return;
                }
                // the reader asked for it: only now does the composer
                // become the reply panel and take the keyboard
                let composer = &mut tab.data.composer;
                // a place for the form when the panel leaves the screen
                let drafts = &mut composer.reply_drafts;
                drafts.entry(card.id.to_string()).or_insert(None);
                composer.replying = Some(Arc::new(ev_protocol::Question {
                    id: card.id.to_string(),
                    call_id: String::new(),
                    questions: card
                        .queries
                        .iter()
                        .map(|query| ev_protocol::Query {
                            question: query.question.to_string(),
                            hint: query.hint.to_string(),
                            multiple: query.multiple,
                            options: query
                                .options
                                .iter()
                                .map(|option| ev_protocol::QueryOption {
                                    title: option.title.to_string(),
                                    description: option.description.to_string(),
                                    recommended: option.recommended,
                                })
                                .collect(),
                        })
                        .collect(),
                }));
                composer.form.message_mode = false;
                composer.form.refocus();
                composer.focus();
            }
            CardAct::Resume => {
                if let Some(attempt) = &card.attempt {
                    let action = Action::Resume {
                        interrupted_input: attempt.to_string(),
                    };
                    self.start_card(key.clone(), action, Status::DeliveryInterrupted);
                }
            }
            CardAct::Retry => {
                if let Some(Op::Uncertain(request)) = self.questions.ops.remove(&key) {
                    self.deliver_card(&key, request);
                }
            }
        }
        self.touch(&key.0);
        self.flush_cards();
    }

    /// Sends the reply the panel made for card `question` of `session`.
    pub(crate) fn reply_card(
        &mut self,
        session: SessionKey,
        question: &str,
        answers: Vec<ev_protocol::Reply>,
    ) {
        let key = (session, Arc::from(question));
        self.start_card(key, Action::Reply { answers }, Status::Open);
        self.flush_cards();
    }

    /// Reads the card's target, then keeps and sends a new operation, as
    /// long as the card still stands at `from`.
    fn start_card(&mut self, key: CardKey, action: Action, from: Status) {
        if self.questions.ops.contains_key(&key) {
            return;
        }
        if self.questions.loading {
            self.card_failed(&key, LOADING.into());
            return;
        }
        self.questions.ops.insert(key.clone(), Op::Preparing);
        self.questions.notices.remove(&key);
        self.touch(&key.0);
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let (session, question) = key;
        self.wiring
            .hub()
            .question(&session.clone(), &question.clone(), move |answer| {
                let event = Event::Read {
                    key: session,
                    question,
                    action,
                    from,
                    answer,
                };
                inbox.push(Mail::Question(event), &waker);
            });
    }

    fn deliver_card(&mut self, key: &CardKey, request: Box<Request>) {
        let id = self
            .wiring
            .hub()
            .request(&key.0, Command::QuestionOperation(request.clone()));
        self.questions
            .ops
            .insert(key.clone(), Op::Sending(request, id));
        self.touch(&key.0);
    }

    /// Keeps `request` on disk, then sends it.
    fn keep_card(&mut self, key: &CardKey, request: Box<Request>) {
        let Some(dir) = self.questions.directory.clone() else {
            self.card_failed(key, UNSAVED.into());
            return;
        };
        let machine = key.0.machine.to_string();
        let session = key.0.clone();
        let started = self.question_worker(move || {
            let saved = CardOperation::new(&machine, (*request).clone())
                .save(&dir)
                .map_err(|e| e.to_string());
            Event::Kept {
                key: session,
                request,
                saved,
            }
        });
        if !started {
            self.card_failed(key, UNSAVED.into());
        }
    }

    /// Removes the file of an operation the owner answered; the card waits
    /// for that before it keeps another.
    fn settle_card(&mut self, key: &CardKey, request: Request) {
        let Some(dir) = self.questions.directory.clone() else {
            self.questions.ops.remove(key);
            return;
        };
        let machine = key.0.machine.to_string();
        let (session, question) = key.clone();
        let hold = self.questions.hold.clone();
        let started = self.question_worker(move || {
            wait(hold.as_ref());
            let _ = CardOperation::new(&machine, request).remove(&dir);
            Event::Settled {
                key: session,
                question,
            }
        });
        if started {
            self.questions.ops.insert(key.clone(), Op::Settling);
        } else {
            self.questions.ops.remove(key);
        }
    }

    fn card_failed(&mut self, key: &CardKey, why: Arc<str>) {
        self.questions.ops.remove(key);
        self.questions.notices.insert(key.clone(), why);
        self.touch(&key.0);
    }

    pub(crate) fn question_event(&mut self, event: Event) {
        self.apply_question_event(event);
        self.flush_cards();
    }

    fn apply_question_event(&mut self, event: Event) {
        match event {
            Event::Loaded(kept) => {
                self.questions.loading = false;
                let mut recovered = Vec::with_capacity(kept.len());
                for operation in kept {
                    let key = card_key(&operation.request, &operation.machine);
                    self.questions
                        .ops
                        .entry(key.clone())
                        .or_insert_with(|| Op::Uncertain(Box::new(operation.request)));
                    recovered.push(key);
                }
                self.recover_cards(&recovered);
            }
            Event::Read {
                key,
                question,
                action,
                from,
                answer,
            } => {
                let key = (key, question);
                if !matches!(self.questions.ops.get(&key), Some(Op::Preparing)) {
                    return;
                }
                match answer {
                    Err(_) => self.card_failed(&key, UNREAD.into()),
                    Ok(detail) if detail.card.status != from => {
                        if let Action::Reply { answers } = action
                            && let Some(tab) = self.tabs.iter_mut().find(|tab| tab.key == key.0)
                        {
                            let composer = &mut tab.data.composer;
                            composer.reply_drafts.remove(key.1.as_ref());
                            let text = answers.iter().fold(String::new(), |text, reply| {
                                crate::chrome::composer::join(&text, &reply.text)
                            });
                            composer.return_text(&text);
                        }
                        self.card_failed(&key, MOVED.into());
                    }
                    Ok(detail) => {
                        let request = Box::new(Request {
                            // the owner's own name for the card, sent back verbatim
                            target: detail.target,
                            operation_id: ev_client::new_input_id(),
                            action,
                            take_control: false,
                        });
                        self.keep_card(&key, request);
                    }
                }
            }
            Event::Kept {
                key,
                request,
                saved,
            } => {
                let key = (key, Arc::from(request.target.question.as_str()));
                match saved {
                    Ok(()) => self.deliver_card(&key, request),
                    Err(_) => self.card_failed(&key, UNSAVED.into()),
                }
            }
            Event::Settled { key, question } => {
                let key = (key, question);
                if matches!(self.questions.ops.get(&key), Some(Op::Settling)) {
                    self.questions.ops.remove(&key);
                    self.touch(&key.0);
                }
            }
        }
    }

    /// Sends the recovered operations of sessions that are live now; the
    /// others go when their follow comes. A launch knows no card's row
    /// yet, so this one walk of each such feed finds them.
    fn recover_cards(&mut self, recovered: &[CardKey]) {
        for tab in self.tabs.iter() {
            if !recovered.iter().any(|key| key.0 == tab.key) {
                continue;
            }
            for row in &tab.data.snapshot().rows {
                #[cfg(feature = "probe")]
                VISITED.with(|n| n.set(n.get() + 1));
                if let RowBody::AsyncQuestion(card) = &*row.body {
                    let key = (tab.key.clone(), Arc::clone(&card.id));
                    if recovered.contains(&key) {
                        self.questions.rows.insert(key, row.id.0);
                    }
                }
            }
        }
        let live: Vec<SessionKey> = self
            .tabs
            .iter()
            .filter(|tab| {
                let snap = tab.data.snapshot();
                matches!(snap.status, Follow::Live) && !snap.closed
            })
            .map(|tab| tab.key.clone())
            .collect();
        for key in recovered {
            self.touch(&key.0);
            if live.contains(&key.0)
                && let Some(Op::Uncertain(request)) = self.questions.ops.remove(key)
            {
                self.deliver_card(key, request);
            }
        }
        // the next look at the follows starts over from where they are
        self.questions.tracking = false;
    }

    /// Follows the fates of the cards' operations: when the hub published
    /// new outcomes, not every frame.
    pub(crate) fn observe_question_fates(&mut self) {
        if self.questions.ops.is_empty() {
            return;
        }
        let mut fates = Vec::new();
        for (key, op) in &self.questions.ops {
            if let Op::Sending(request, id) = op {
                let fate = match self.requests.fate(&key.0, *id) {
                    Fate::Waiting => continue,
                    Fate::Accepted => Ok(()),
                    Fate::Failed(error) => Err(Some(error.clone())),
                    Fate::Unknown => Err(None),
                };
                fates.push((key.clone(), request.clone(), *id, fate));
            }
        }
        for (key, mut request, id, fate) in fates {
            self.wiring.hub().acknowledge(&key.0, id);
            match fate {
                Ok(()) => {
                    if matches!(request.action, Action::Reply { .. })
                        && let Some(tab) = self.tabs.iter_mut().find(|tab| tab.key == key.0)
                    {
                        tab.data.composer.reply_drafts.remove(key.1.as_ref());
                    }
                    self.settle_card(&key, *request);
                }
                // nothing was admitted: the same operation goes again,
                // taking control with itself alone, kept that way first
                Err(Some(RequestError::NotController { .. })) if !request.take_control => {
                    request.take_control = true;
                    self.questions.ops.insert(key.clone(), Op::Preparing);
                    self.keep_card(&key, request);
                }
                Err(Some(error)) if !error.is_uncertain() => {
                    self.settle_card(&key, *request);
                    self.questions
                        .notices
                        .insert(key.clone(), error.to_string().into());
                }
                Err(_) => {
                    self.questions
                        .ops
                        .insert(key.clone(), Op::Uncertain(request));
                    self.questions
                        .notices
                        .insert(key.clone(), UNCONFIRMED.into());
                }
            }
            self.touch(&key.0);
        }
        self.flush_cards();
    }

    /// Sends again the uncertain operations of a session whose follow came
    /// back. It reads a tab's follow only when its snapshot changed, and
    /// nothing while no operation is on its way.
    pub(crate) fn observe_question_follows(&mut self) {
        let q = &mut self.questions;
        if q.ops.is_empty() {
            q.tracking = false;
            return;
        }
        // the first look records where the follows are; only later ones
        // see one come back
        let first = !q.tracking;
        q.tracking = true;
        let mut back = Vec::new();
        for tab in self.tabs.iter() {
            let snap = tab.data.snapshot();
            match q.seen.get_mut(&tab.key) {
                Some(seen) if *seen == snap.generation && !first => continue,
                Some(seen) => *seen = snap.generation,
                None => {
                    q.seen.insert(tab.key.clone(), snap.generation);
                }
            }
            let live = matches!(snap.status, Follow::Live) && !snap.closed;
            if live && !q.live.contains(&tab.key) {
                q.live.insert(tab.key.clone());
                if !first {
                    back.push(tab.key.clone());
                }
            } else if !live {
                q.live.remove(&tab.key);
            }
        }
        for session in back {
            let again: Vec<CardKey> = self
                .questions
                .ops
                .iter()
                .filter(|(key, op)| key.0 == session && matches!(op, Op::Uncertain(_)))
                .map(|(key, _)| key.clone())
                .collect();
            for key in again {
                if let Some(Op::Uncertain(request)) = self.questions.ops.remove(&key) {
                    self.questions.notices.remove(&key);
                    self.deliver_card(&key, request);
                }
            }
        }
        self.flush_cards();
    }

    fn touch(&mut self, session: &SessionKey) {
        if !self.questions.dirty.contains(session) {
            self.questions.dirty.push(session.clone());
        }
    }

    /// Rebuilds the looks of the sessions changed since the last call,
    /// once each.
    fn flush_cards(&mut self) {
        while let Some(session) = self.questions.dirty.pop() {
            self.refresh_cards(&session);
        }
    }

    /// Rebuilds what `session`'s cards paint from this window's state of
    /// them, not from the feed: the painter finds a card's look by its id.
    /// The rows of the cards whose looks may have changed paint again.
    fn refresh_cards(&mut self, session: &SessionKey) {
        let q = &self.questions;
        let mut cards = Cards::default();
        let keys = q
            .ops
            .keys()
            .chain(q.notices.keys())
            .chain(q.later.iter())
            .filter(|key| key.0 == *session);
        for key in keys {
            if cards.looks.contains_key(&key.1) {
                continue;
            }
            let look = Card {
                later: q.later.contains(key),
                phase: match q.ops.get(key) {
                    None => Phase::Idle,
                    Some(Op::Uncertain(_)) => Phase::Uncertain,
                    Some(_) => Phase::Busy,
                },
                notice: q.notices.get(key).cloned(),
            };
            if look != Card::default() {
                cards.looks.insert(Arc::clone(&key.1), look);
            }
        }
        let old = q.looks.get(session).map(|old| &old.looks);
        for id in old
            .into_iter()
            .flat_map(|old| old.keys())
            .chain(cards.looks.keys())
        {
            let key = (session.clone(), Arc::clone(id));
            if let Some(&row) = q.rows.get(&key)
                && !cards.rows.contains(&row)
            {
                cards.rows.push(row);
            }
        }
        self.questions
            .looks
            .insert(session.clone(), Arc::new(cards));
        self.again = true;
    }
}

#[cfg(feature = "probe")]
impl Desk {
    /// Holds every load and settlement of card operations started from now
    /// on, each until the returned sender sends once: a test orders them
    /// against the reader's actions.
    pub fn hold_question_files(&mut self) -> std::sync::mpsc::Sender<()> {
        let (send, receive) = std::sync::mpsc::channel();
        self.questions.hold = Some(Arc::new(std::sync::Mutex::new(receive)));
        send
    }

    /// Reads the kept card operations again, as a launch does.
    pub fn reload_questions(&mut self) {
        self.load_questions();
    }
}

#[cfg(feature = "probe")]
thread_local! {
    static VISITED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many feed rows the card code walked on this thread.
#[cfg(feature = "probe")]
pub fn card_rows_visited() -> u64 {
    VISITED.with(std::cell::Cell::get)
}
