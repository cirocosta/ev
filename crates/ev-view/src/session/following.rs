//! Following the session's stream: applying its events and frames, and
//! following the children of its subagent calls that the transcript
//! shows.

use ev_client::Signal;
use ev_gui::{AppContext as _, Context, Task};
use ev_protocol::{
    ACTIVITY_COMPACTING, Item, SUBAGENT_TOOL, TYPE_APPROVAL, TYPE_CONTROL, TYPE_DECISION,
    TYPE_DELEGATION, TYPE_INPUT, TYPE_LIVE, TYPE_META, TYPE_PLANNING, TYPE_STATUS, TYPE_TEXT,
    TYPE_TURN_END, TYPE_TURN_START, TYPE_WORKSPACE_BASE, TYPE_WORKSPACE_ERROR,
    TYPE_WORKSPACE_READY, Transcript,
};

use super::rows::{Folds, Row, wanted_children};
use super::{Connection, Key, Named, OpenSession, SessionView};
use crate::feed::Followed;
use crate::markdown::Growing;
use crate::memory;
use crate::subagent::{Child, linked_machine};
use crate::summary;
use crate::timeline;

impl SessionView {
    #[cfg(test)]
    pub(crate) fn stage_inline_child(
        &mut self,
        cx: &mut Context<Self>,
    ) -> async_channel::Sender<()> {
        let events: Vec<ev_protocol::Event> =
            include_str!("../../../ev-protocol/tests/fixtures/subagent.jsonl")
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
        self.transcript = Transcript::from_events(&events);
        // opening Changes would hide a file this fixture keeps.
        let file = self.files.visible;
        self.open_changes(cx);
        self.files.visible = file;
        self.sync_children(cx);
        assert_eq!(self.children.len(), 1);
        let child = self.children.values_mut().next().unwrap();
        assert_eq!(child.machine, "xps");
        child.transcript = Transcript::from_events(&events);
        child.hold_feed_for_test(cx)
    }

    #[cfg(test)]
    pub(crate) fn assert_inline_child_reconnected(&mut self, cx: &mut Context<Self>) {
        let child = self.children.values().next().unwrap();
        assert!(!child.waiting());
        assert!(
            child.transcript.entries.is_empty(),
            "a new feed must replay from zero"
        );
        assert!(
            !self.sync_children(cx),
            "an unchanged endpoint must not restart twice"
        );
    }

    #[cfg(test)]
    pub(crate) fn hold_inline_child(
        &mut self,
        cx: &mut Context<Self>,
    ) -> async_channel::Sender<()> {
        self.children
            .values_mut()
            .next()
            .unwrap()
            .hold_feed_for_test(cx)
    }

    /// Reconnects a retained view without replacing its composer or queued work.
    pub(crate) fn refresh_client(&mut self, client: &ev_client::Client, cx: &mut Context<Self>) {
        if self.initial.is_some() {
            return;
        }
        if self.client.endpoint() == client.endpoint() {
            return;
        }
        let machine = self.machine.clone();
        self.refresh_file_client(&machine, client, cx);
        // discovery has its own identity; keep this view's control identity.
        self.client = ev_client::Client::new(client.endpoint().clone(), self.client.id());
        self.refresh_explorer_client(&machine, client, cx);
        if let Some((panel, _)) = &self.memory {
            panel.update(cx, |panel, cx| panel.refresh_client(&self.client, cx));
        }
        // the new follow replays the whole log; a fold under way and what
        // waits for it belong to the old follow.
        self.prefolding = None;
        self.apply(vec![Followed::Signal(Signal::Reset)], cx);
        self.refresh_services(cx);
        self.connection = Connection::Connecting;
        self.follow_task = Self::follow_session(self.client.clone(), self.id.clone(), cx);
        cx.notify();
    }

    pub(crate) fn refresh_machine_client(
        &mut self,
        machine: &str,
        client: &ev_client::Client,
        cx: &mut Context<Self>,
    ) {
        if self.machine == machine {
            self.refresh_client(client, cx);
        } else {
            self.refresh_file_client(machine, client, cx);
            self.refresh_explorer_client(machine, client, cx);
        }
        if self.sync_children(cx) {
            self.strip.drop_model();
            self.relayout(false);
            cx.notify();
        }
    }

    /// Follows session `id`, its first replay folded on the follow's
    /// thread as it is read.
    pub(super) fn follow_session(
        client: ev_client::Client,
        id: String,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let folded = FoldedReplay::default();
        let replay = ReplayFolder {
            folder: Some(Prefolder::default()),
            folded: folded.clone(),
        };
        Self::follow_folded(
            crate::feed::follow_folding(client, id, replay),
            Some(folded),
            cx,
        )
    }

    /// Applies what `rx` brings, everything already waiting in one update,
    /// taking the first replay's fold from `folded` once the replay arrives.
    pub(super) fn follow_folded(
        rx: async_channel::Receiver<Followed>,
        mut folded: Option<FoldedReplay>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Some(batch) = crate::feed::next_batch(&rx).await {
                // the follow leaves the fold before it sends the replay.
                let prefolded = folded
                    .take()
                    .and_then(|folded| folded.lock().ok()?.take())
                    .filter(|_| matches!(batch.first(), Some(Followed::Replay(_))));
                let applied = this.update(cx, |view, cx| match prefolded {
                    Some(prefolded) => view.apply_replay(batch, prefolded, cx),
                    None => view.apply(batch, cx),
                });
                if applied.is_err() {
                    return;
                }
            }
        })
    }

    /// Applies a batch that starts with a first replay folded already
    /// as `prefolded`. A follow starts on a new or reset view, so its
    /// first replay has the view to itself.
    pub(super) fn apply_replay(
        &mut self,
        batch: Vec<Followed>,
        mut prefolded: Prefolded,
        cx: &mut Context<Self>,
    ) {
        let (replay, rest) = replay_prefix(Followed::flatten(batch));
        prefolded.batch = replay;
        self.apply_prefolded(prefolded, cx);
        if !rest.is_empty() {
            self.apply(rest, cx);
        }
    }

    /// Applies a batch of the feed. A long first replay folds away from
    /// the drawing thread; batches that arrive meanwhile wait their turn.
    pub(super) fn apply(&mut self, batch: Vec<Followed>, cx: &mut Context<Self>) {
        let batch = Followed::flatten(batch);
        if let Some((waiting, _)) = &mut self.prefolding {
            waiting.push(batch);
            return;
        }
        if !self.pristine() {
            self.apply_with(batch, Fold::Here, cx);
            return;
        }
        let (replay, rest) = replay_prefix(batch);
        if replay.len() < PREFOLD_FROM {
            let mut batch = replay;
            batch.extend(rest);
            self.apply_with(batch, Fold::Here, cx);
            return;
        }
        let waiting = if rest.is_empty() {
            Vec::new()
        } else {
            vec![rest]
        };
        let folding = cx
            .background_executor()
            .spawn(async move { prefold(replay) });
        let finish = cx.spawn(async move |this, cx| {
            let prefolded = folding.await;
            let _ = this.update(cx, |view, cx| view.finish_prefold(prefolded, cx));
        });
        self.prefolding = Some((waiting, finish));
    }

    /// Applies a batch as [`SessionView::apply`] does, but folds a long
    /// first replay here, so the view holds all of it on return.
    #[cfg(feature = "perf")]
    pub(crate) fn apply_sync(&mut self, batch: Vec<Followed>, cx: &mut Context<Self>) {
        let (replay, rest) = replay_prefix(Followed::flatten(batch));
        if self.prefolding.is_none() && self.pristine() && replay.len() >= PREFOLD_FROM {
            self.apply_prefolded(prefold(replay), cx);
            self.apply(rest, cx);
        } else {
            let mut batch = replay;
            batch.extend(rest);
            self.apply(batch, cx);
        }
    }

    /// Whether nothing has reached the transcript yet, so a folded
    /// replay can take its place.
    fn pristine(&self) -> bool {
        !self.replayed && self.transcript.state.last_seq == 0 && self.transcript.entries.is_empty()
    }

    fn finish_prefold(&mut self, prefolded: Prefolded, cx: &mut Context<Self>) {
        // this runs inside the task it held: let it finish rather than drop it.
        let waiting = (self.prefolding.take())
            .map(|(waiting, finish)| {
                finish.detach();
                waiting
            })
            .unwrap_or_default();
        self.apply_prefolded(prefolded, cx);
        for batch in waiting {
            self.apply(batch, cx);
        }
    }

    /// Applies a replay folded away from the drawing thread; the view
    /// ends as applying its batch here would leave it.
    pub(super) fn apply_prefolded(&mut self, prefolded: Prefolded, cx: &mut Context<Self>) {
        let Prefolded {
            batch,
            transcript,
            folded,
            summary_memo,
        } = prefolded;
        // a fold under way holds back everything else, a new follow drops
        // one, and none of the log folds here first. a voice line can have
        // landed meanwhile: it goes with this transcript, and shows when
        // the log records it, as a replay that holds it already does.
        debug_assert!(
            self.prefolding.is_none() && !self.replayed && self.transcript.state.last_seq == 0
        );
        self.transcript = transcript;
        self.summary_memo = summary_memo;
        self.apply_with(batch, Fold::Done(folded.into_iter()), cx);
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one batch coordinates folding, streaming, and the reader's anchor"
    )]
    pub(super) fn apply_with(
        &mut self,
        batch: Vec<Followed>,
        mut fold: Fold,
        cx: &mut Context<Self>,
    ) {
        let _trace = crate::perf::span(c"apply");
        let reading = self.reading_before_batch(&batch);
        let mut reset = false;
        let was_replayed = self.replayed;
        // ordinary rows change only at the current end of history.
        let mut terminal_entries = rustc_hash::FxHashSet::default();
        // trailing separators do not stop the latest turn's verdict changing.
        let last = self
            .latest_turn_entry()
            .unwrap_or_else(|| self.transcript.entries.len().saturating_sub(1));
        // a child's lifecycle can change any earlier spawn card; without
        // children, approvals stay as cheap as before.
        let children = !self.transcript.state.delegations.is_empty();
        let mut lifecycle = false;
        // workspace lifecycle events update the first entry, even when
        // unreadable events have added notes after it; forks and mail too.
        let mut rewind = false;
        let mut streamed = false;
        let mut scope = None;
        // compaction and the timeline make activity change transcript content.
        let plain_activity = self.replayed
            && self.connection == Connection::Live
            && self.activity != ACTIVITY_COMPACTING
            && !self.strip.open;
        let mut ended = false;
        let mut check_plan = false;
        let mut spent = Spent::default();
        // a text frame can lay out the rows as it opens its answer, so what
        // shows is taken before any frame applies.
        let last_row = |view: &Self| {
            let mut rows = view.rows.iter().rev();
            rows.find(|(row, _)| matches!(row, Row::Stream(..)))
                .copied()
        };
        let before = (last_row(self), self.at_tail.get());
        // one pass over the batch: a long replay's events do not stay in
        // cache between passes.
        for message in batch {
            let this = if let Followed::Signal(Signal::Event(e)) = &message {
                let kind = e.kind.as_str();
                check_plan |= (kind == TYPE_LIVE && !self.replayed)
                    || (self.replayed
                        && matches!(
                            kind,
                            TYPE_PLANNING
                                | ev_protocol::TYPE_FILE_EDIT
                                | TYPE_TURN_END
                                | TYPE_WORKSPACE_BASE
                                | TYPE_WORKSPACE_READY
                                | TYPE_WORKSPACE_ERROR
                        ));
                lifecycle |= kind == TYPE_DELEGATION
                    || children && matches!(kind, TYPE_APPROVAL | TYPE_DECISION);
                rewind |= matches!(
                    kind,
                    TYPE_WORKSPACE_BASE
                        | TYPE_WORKSPACE_READY
                        | TYPE_WORKSPACE_ERROR
                        | ev_protocol::TYPE_FORK_CREATED
                ) || e.message.as_ref().is_some_and(|m| !m.mail.is_empty());
                ended |= kind == TYPE_TURN_END;
                streamed |= self.apply_stream(e);
                let compacting = e
                    .status
                    .as_ref()
                    .is_some_and(|s| s.activity == ACTIVITY_COMPACTING);
                match kind {
                    TYPE_TEXT => Scope::Text,
                    TYPE_META => Scope::Meta,
                    TYPE_STATUS if plain_activity && !compacting => Scope::Activity,
                    _ => Scope::All,
                }
            } else {
                Scope::All
            };
            scope = Some(scope.filter(|s| *s != this).map_or(this, |_| Scope::All));
            if this == Scope::Text {
                continue;
            }
            let stream = super::rows::stream_key(&self.transcript);
            let entries = self.transcript.entries.len();
            match message {
                Followed::Signal(Signal::Connected) => self.connection = Connection::Live,
                Followed::Signal(Signal::Lost(why)) => {
                    self.activity.clear();
                    self.compaction = None;
                    self.connection = Connection::Lost(why);
                }
                Followed::Signal(Signal::Reset) => {
                    self.invalidate_plan();
                    check_plan = false;
                    streamed |= self.forget();
                    reset = true;
                }
                // a folded replay's transcript noted it already.
                Followed::Signal(Signal::Unreadable(seq, why)) if matches!(fold, Fold::Here) => {
                    self.transcript.unreadable(seq, why);
                }
                // the feed keeps keep-alives to itself.
                Followed::Signal(Signal::KeepAlive | Signal::Unreadable(..)) => {}
                Followed::Signal(Signal::Event(e)) => {
                    let (left, entry) = self.event(e, &mut fold);
                    spent.0.extend(left);
                    terminal_entries.extend(entry);
                }
                Followed::Ended(why) => self.ended(why),
                Followed::Missing(why) => self.ended(Some(why)),
                // `apply` spreads replays out before they get here.
                Followed::Replay(_) => debug_assert!(false, "a replay reached apply_with whole"),
            }
            self.carry_stream_folds(stream);
            // a refused meta event leaves a note, which needs its row.
            if this == Scope::Meta
                && (entries, stream)
                    != (
                        self.transcript.entries.len(),
                        super::rows::stream_key(&self.transcript),
                    )
            {
                scope = Some(Scope::All);
            }
        }
        self.settle_plan_attempt();
        if check_plan && self.replayed {
            self.refresh_plan(cx);
        }
        // a live turn end may leave files changed; replayed ones are history.
        if ended && was_replayed {
            self.refresh_visible_explorer(cx);
        }
        // completing replay opens earlier turns, not just the last entry; a
        // folded replay's entries are all new, live frame or not.
        let from = if lifecycle
            || rewind
            || (!was_replayed && self.replayed)
            || matches!(fold, Fold::Done(_))
        {
            0
        } else {
            last
        };
        if lifecycle {
            self.summary_memo.children_changed();
            self.forget_spawn_views();
        }
        if self.streamed.text.is_empty() {
            self.stream_markdown = Growing::default();
            // the next answer streams in while this view shows it.
            self.stream_reveal.borrow_mut().fresh();
        }
        // any ordinary session may be previewed; text-only frames must update its dock.
        cx.emit(super::context_dock::Updated);
        // an empty batch changed nothing, as text frames with no text.
        match scope.unwrap_or(Scope::Text) {
            Scope::Text => {
                self.sync_search_sources(from, reset, cx);
                if streamed {
                    // text under a folded turn or a preview's fold changes
                    // no row; only the first such frame shows the jump.
                    self.restream();
                    self.mark_latest_unseen();
                    if (last_row(self), self.at_tail.get()) != before {
                        self.panes.redraw_transcript(cx);
                    }
                }
            }
            Scope::Meta => {
                self.tell_named(cx);
                self.panes.redraw_chrome(cx);
            }
            Scope::Activity => self.refresh_after_status(last, cx),
            Scope::All => {
                self.sync_search_sources(from, reset, cx);
                self.reading_after_batch(reading, reset);
                self.refresh_after_events(reset, from, &terminal_entries, cx);
                self.apply_restored_anchor(cx);
                self.apply_message_reveal(cx);
            }
        }
    }

    fn apply_stream(&mut self, event: &ev_protocol::Event) -> bool {
        let changed = self.streamed.apply(event);
        if event.kind == TYPE_TEXT
            && self.replayed
            && !self.streamed.text.trim().is_empty()
            && let Some(key) = super::rows::stream_key(&self.transcript)
        {
            self.auto_expand_answer(key);
        }
        changed
    }

    /// Refreshes derived rows and panes after a batch, beyond the text
    /// and metadata paths that change just one part of the view.
    fn refresh_after_events(
        &mut self,
        reset: bool,
        from: usize,
        terminal_entries: &rustc_hash::FxHashSet<usize>,
        cx: &mut Context<Self>,
    ) {
        self.sync_compaction_clock(cx);
        self.steering.settle(&self.transcript.state);
        self.sync_question(cx);
        let from = self
            .sync_goal_verdicts()
            .map_or(from, |entry| from.min(entry));
        // a child followed or dropped changes the rows of its call.
        let from = if self.sync_children(cx) { 0 } else { from };
        self.relayout_after_events(reset, from);
        for &entry in terminal_entries {
            if entry < from && !reset {
                self.refresh_terminal_entry(entry);
            }
        }
        self.strip.drop_model();
        self.summarize();
        self.sync_placeholder(cx);
        self.tell_named(cx);
        self.load_thumbs(cx);
        self.sync_memory(cx);
        self.mark_latest_unseen();
        cx.notify();
    }

    /// Refreshes what an ordinary status frame changes: the chrome's status
    /// and elapsed summary. A verdict from a listing yields to the goal's
    /// here, and a child the reader's last action left can still go.
    fn refresh_after_status(&mut self, last: usize, cx: &mut Context<Self>) {
        let verdict = self.verdict_shape(Row::TurnEnd(last));
        let changed = self.sync_goal_verdicts();
        self.summarize();
        if self.sync_children(cx) {
            self.relayout_after_events(false, 0);
            self.mark_latest_unseen();
            cx.notify();
            return;
        }
        if changed.is_some() || verdict != self.verdict_shape(Row::TurnEnd(last)) {
            self.relayout_after_events(false, changed.map_or(last, |entry| last.min(entry)));
            self.panes.redraw_transcript(cx);
        }
        self.panes.redraw_chrome(cx);
    }

    fn summarize(&mut self) {
        let _trace = crate::perf::span(c"summarize");
        let now = chrono::Utc::now().fixed_offset();
        self.summary = summary::summarize_with(&self.transcript, now, &mut self.summary_memo);
    }

    /// Drops the cards of this session's subagent calls, which show their
    /// delegation's latest state; the other cards stay as they were.
    fn forget_spawn_views(&mut self) {
        let spawn = |key: &Key| {
            key.call.is_none()
                && (self.transcript.tool(key.entry, key.item))
                    .is_some_and(|tool| tool.call.name == SUBAGENT_TOOL)
        };
        self.tool_views.retain(|key| !spawn(key));
    }

    /// Forgets the log, which the stream replays from its start; true
    /// when that drops streamed text.
    fn forget(&mut self) -> bool {
        self.activity.clear();
        self.compaction = None;
        self.transcript = Transcript::default();
        self.strip.forget();
        self.summary_memo = summary::Memo::default();
        self.folds = Folds {
            compact: self.folds.compact,
            ..Folds::default()
        };
        self.stream_anchor.set(None);
        self.replayed = false;
        self.markdown.borrow_mut().clear();
        self.goal_markdown = crate::inspector::GoalMarkdown::default();
        self.answer_texts.borrow_mut().clear();
        self.refs.borrow_mut().clear();
        self.tool_views.clear();
        self.terminal_surfaces.clear();
        self.children.clear();
        self.panel = timeline::Panel::default();
        self.reviewing.placed_for = None;
        self.reviewing.composing = None;
        self.changing.forget();
        self.streamed.clear()
    }

    /// The stream ended: nothing more will arrive to settle what waits.
    fn ended(&mut self, why: Option<String>) {
        self.activity.clear();
        self.compaction = None;
        self.connection = Connection::Ended(why);
        self.sending.clear();
        self.steering.stopping = None;
        self.steering.deciding = None;
        if let Some(draft) = self.asking.draft.as_mut() {
            draft.sending = false;
        }
    }

    /// Applies one event or live frame of the stream; returns what the
    /// transcript left of it and the earlier entry whose shell run it
    /// changed, as an observation can invalidate its original command in
    /// an earlier turn.
    fn event(
        &mut self,
        e: Box<ev_protocol::Event>,
        fold: &mut Fold,
    ) -> (Option<Box<ev_protocol::Event>>, Option<usize>) {
        match e.kind.as_str() {
            TYPE_STATUS => {
                let status = e.status.unwrap_or_default();
                self.compaction = (status.activity == ACTIVITY_COMPACTING)
                    .then_some(status.compaction)
                    .flatten();
                self.activity = status.activity;
                (None, None)
            }
            TYPE_LIVE => {
                let live = e.live.unwrap_or_default();
                self.compaction = (live.status.activity == ACTIVITY_COMPACTING)
                    .then_some(live.status.compaction)
                    .flatten();
                self.activity = live.status.activity;
                self.steering.set_controller(live.controller);
                if !self.replayed {
                    self.replayed = true;
                    // open history once; later frames respect the reader's folds.
                    self.folds.open.extend(self.turn_entries());
                    self.auto_expand_latest_answer();
                }
                (None, None)
            }
            TYPE_CONTROL => {
                self.steering
                    .set_controller(e.control.map(|c| c.client).unwrap_or_default());
                (None, None)
            }
            _ => {
                if e.kind == TYPE_INPUT
                    && let Some(input) = &e.input
                {
                    self.sending.retain(|s| s.id != input.id);
                }
                if let Some(m) = &e.message
                    && m.role != ev_protocol::ROLE_TOOL
                {
                    self.attaching.want(&m.attachments);
                }
                let tool_images = e
                    .message
                    .as_ref()
                    .is_some_and(|m| m.role == ev_protocol::ROLE_TOOL && !m.attachments.is_empty());
                let answer = (self.replayed
                    && e.message.as_ref().is_some_and(|message| {
                        message.role == ev_protocol::ROLE_ASSISTANT
                            && !message.text.trim().is_empty()
                    }))
                .then(|| super::rows::stream_key(&self.transcript))
                .flatten();
                let started = e.kind == TYPE_TURN_START;
                if started || e.kind == TYPE_TURN_END {
                    self.activity.clear();
                    self.compaction = None;
                }
                let (spent, folded) = match fold {
                    Fold::Here => {
                        let revision = self.transcript.shells.revision();
                        let observation = e.kind == ev_protocol::TYPE_OBSERVATION;
                        let spent = self.transcript.fold_owned(e);
                        (
                            spent,
                            Folded::after(&self.transcript, revision, observation),
                        )
                    }
                    // the transcript holds this event already; all of it is spent.
                    Fold::Done(folded) => (e, folded.next().unwrap_or_default()),
                };
                if let Some(label) = folded.label
                    && self
                        .label
                        .as_ref()
                        .is_none_or(|current| current.through <= label.through)
                {
                    self.label = Some(label);
                }
                if let Some(key) = answer
                    && matches!(
                        self.transcript.item(key.entry, key.item),
                        Some(Item::Assistant { .. })
                    )
                {
                    self.auto_expand_answer(key);
                }
                if tool_images {
                    self.want_tool_thumbs();
                }
                if started && self.replayed {
                    let last = self.transcript.entries.len().saturating_sub(1);
                    self.folds.open.insert(last);
                }
                (Some(spent), folded.entry)
            }
        }
    }

    /// The machine and id of every child the transcript links, whether or
    /// not it is followed.
    pub(crate) fn direct_child_keys(&self) -> Vec<crate::SessionKey> {
        wanted_children(&self.transcript, &self.folds, true, true, true)
            .into_iter()
            .map(|(_, link)| {
                (
                    linked_machine(&link.machine, &self.machine).to_owned(),
                    link.session,
                )
            })
            .collect()
    }

    pub(crate) fn set_full_surfaces(
        &mut self,
        mounted: &std::rc::Rc<std::collections::HashSet<crate::SessionKey>>,
        cx: &mut Context<Self>,
    ) {
        if &self.full_surfaces == mounted {
            return;
        }
        self.full_surfaces = std::rc::Rc::clone(mounted);
        if self.sync_children(cx) {
            self.relayout(false);
            cx.notify();
        }
    }

    /// Follows the children the transcript shows, folded while they run
    /// or open, and every child while Changes shows; says whether the
    /// followed set changed or a child restarted.
    pub(super) fn sync_children(&mut self, cx: &mut Context<Self>) -> bool {
        if self.showcase.offline() {
            return false;
        }
        let mut wanted = wanted_children(
            &self.transcript,
            &self.folds,
            self.replayed,
            self.strip.open,
            // every child is followed only while Changes shows: a session
            // with many subagents would otherwise replay them all on open.
            self.changing.open(),
        );
        if !self.changing.open() && !self.strip.open {
            wanted.retain(|(_, link)| {
                let machine = linked_machine(&link.machine, &self.machine);
                !self
                    .full_surfaces
                    .contains(&(machine.to_owned(), link.session.clone()))
            });
            // inline cards are previews; full surfaces and Changes own deeper inspection.
            wanted.truncate(4);
        }
        let followed = self.children.len();
        self.children
            .retain(|call, _| wanted.iter().any(|(c, _)| c == call));
        let mut changed = self.children.len() != followed;
        // call-scoped caches fill only for followed children.
        if changed {
            self.retain_call_caches(|key| {
                key.call.is_none_or(|c| wanted.iter().any(|(w, _)| *w == c))
            });
            // whoever stopped following a child, its rows go with it.
            let stale = self.rows.iter().find_map(|(row, _)| match row {
                Row::Child(call, _) if !self.children.contains_key(call) => Some(call.0),
                _ => None,
            });
            if let Some(entry) = stale {
                self.relayout_after_events(false, entry);
            }
        }
        for (call, link) in wanted {
            let machine = linked_machine(&link.machine, &self.machine).to_owned();
            let client = if machine == self.machine {
                Some(self.client.clone())
            } else {
                self.clients.borrow().get(&machine).cloned()
            };
            let terminal = self.child_delegation_terminal(call);
            // only a 404 observed by a terminal follow is final at this endpoint.
            if client.as_ref().is_some_and(|client| {
                self.children
                    .get(&call)
                    .is_some_and(|child| child.final_missing() && child.follows_client(client))
            }) {
                continue;
            }
            let child = self.children.entry(call).or_insert_with(|| {
                changed = true;
                Child::new(machine, link.session)
            });
            if let Some(client) = client
                && (child.needs_client(&client) || (terminal && child.missing()))
            {
                // starting only spawns the follow, which reads no cache.
                child.start(call, client, terminal, cx);
                self.retain_call_caches(|key| key.call != Some(call));
                changed = true;
            }
        }
        changed
    }

    fn child_delegation_terminal(&self, call: (usize, usize)) -> bool {
        let Some(Item::Tool(tool)) = self.transcript.item(call.0, call.1) else {
            return false;
        };
        self.transcript
            .state
            .delegations
            .iter()
            .any(|d| d.call == tool.call.id && d.terminal())
    }

    /// Keeps what the markdown, refs, tool and terminal caches hold for `keep`.
    fn retain_call_caches(&self, keep: impl Fn(&Key) -> bool) {
        self.markdown.borrow_mut().retain(|key, _| keep(key));
        self.refs.borrow_mut().retain(|key, _| keep(key));
        self.tool_views.retain(&keep);
        // these keys are call-scoped: any item stands for its call.
        self.tool_views.retain_sections(|call| {
            keep(&Key {
                call,
                entry: 0,
                item: 0,
            })
        });
        self.terminal_surfaces.retain(&keep);
    }

    /// Takes what the follow of a child reported.
    pub fn child_changed(
        &mut self,
        call: (usize, usize),
        batch: Vec<Followed>,
        cx: &mut Context<Self>,
    ) {
        let Some(child) = self.children.get_mut(&call) else {
            return;
        };
        let reset = child.apply(batch);
        self.child_applied(call, reset, cx);
    }

    /// Takes what a child's long first replay folds into, to fold it away
    /// from the drawing thread.
    pub fn take_child_replay(
        &mut self,
        call: (usize, usize),
        batch: &[Followed],
    ) -> Option<crate::subagent::Fold> {
        self.children.get_mut(&call)?.take_replay(batch)
    }

    /// Hands a child back what its replay folded into away from the
    /// drawing thread.
    pub fn child_folded(
        &mut self,
        call: (usize, usize),
        fold: crate::subagent::Fold,
        reset: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(child) = self.children.get_mut(&call) else {
            return;
        };
        child.put_fold(fold);
        self.child_applied(call, reset, cx);
    }

    fn child_applied(&mut self, call: (usize, usize), reset: bool, cx: &mut Context<Self>) {
        let Some(child) = self.children.get(&call) else {
            return;
        };
        self.strip.drop_model();
        if child.missing() && !child.final_missing() {
            // its server did not know the child yet: follow it again soon,
            // even if nothing else happens in the meantime.
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::subagent::RETRY_AFTER)
                    .await;
                let _ = this.update(cx, |view, cx| {
                    view.sync_children(cx);
                    cx.notify();
                });
            })
            .detach();
        }
        if reset {
            self.retain_call_caches(|key| key.call != Some(call));
        }
        if self.folds.calls.iter().any(|key| key.call == Some(call)) {
            self.want_tool_thumbs();
            self.load_thumbs(cx);
        }
        // a child's rows sit under its call: entries before it keep theirs.
        self.relayout_after_events(false, call.0);
        self.mark_latest_unseen();
        // its rows and the files it changed show in the transcript, the
        // bar and the inspector, never in the box: leave that laid out.
        self.panes.redraw_transcript(cx);
        self.panes.redraw_chrome(cx);
    }

    /// Hands the memory panel what the log says of the facts the session
    /// met; the panel starts once the replay is in, so a reconnect does
    /// not list facts for an empty log.
    fn sync_memory(&mut self, cx: &mut Context<Self>) {
        if !self.replayed {
            return;
        }
        let panel = if let Some((panel, _)) = &self.memory {
            panel.clone()
        } else {
            let scope = memory::Scope::Session(self.id.clone());
            let client = self.client.clone();
            let panel = cx.new(|cx| memory::MemoryPanel::new(client, scope, cx));
            let events = [
                cx.subscribe(&panel, |view, _, jump: &memory::JumpTo, cx| {
                    view.jump((jump.0, jump.1), cx);
                }),
                cx.subscribe(&panel, |_, _, open: &memory::OpenSource, cx| {
                    cx.emit(OpenSession {
                        machine: open.machine.clone(),
                        session: open.session.clone(),
                    });
                }),
            ];
            self.memory = Some((panel.clone(), events));
            panel
        };
        let uses = &self.transcript.memory;
        panel.update(cx, |panel, cx| panel.set_uses(uses, cx));
    }

    /// Tells the window of a new title or description, once the replay
    /// is in: a reconnect starts from an empty log, which is no edit.
    fn tell_named(&mut self, cx: &mut Context<Self>) {
        if self.replayed && self.transcript.state.meta != self.named {
            self.named = self.transcript.state.meta.clone();
            cx.emit(Named(self.named.clone()));
        }
        if self.replayed
            && let Some((field, surface)) = self.pending_naming.take()
        {
            self.start_naming(field, surface, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_client::{Client, Endpoint};
    use serde_json::json;

    fn apply(view: &mut SessionView, cx: &mut Context<SessionView>, value: serde_json::Value) {
        let mut value = value;
        value["seq"] = (view.transcript.state.last_seq + 1).into();
        value["time"] = "2026-10-18T12:00:00Z".into();
        view.apply(
            vec![Followed::Signal(Signal::Event(Box::new(
                serde_json::from_value(value).unwrap(),
            )))],
            cx,
        );
    }

    #[test]
    fn provisional_missing_child_gets_one_terminal_follow() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = cx.new(|cx| {
            let mut view = crate::session::closed_view("local", "parent", cx);
            for event in [
                json!({"type":"session","session":{"id":"parent","cwd":"/tmp"}}),
                json!({"type":"turn.start","turn_start":{"id":"t"}}),
                json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"c","name":"subagent","arguments":{"task":"go"}}]}}),
            ] {
                apply(&mut view, cx, event);
            }
            view.strip.open = true;
            view.transcript.state.delegations = vec![ev_protocol::DelegationState {
                call: "c".into(), child: ev_protocol::child_id("parent", "c"), status: "starting".into(),
                ..Default::default()
            }];
            assert!(view.sync_children(cx));
            let _held = view.children.get_mut(&(0, 0)).unwrap().hold_feed_for_test(cx);
            view.child_changed((0, 0), vec![Followed::Missing("no such session (404)".into())], cx);
            assert!(view.children[&(0, 0)].follows_client(&view.client));
            view.transcript.state.delegations[0].status = "done".into();
            view
        });
        cx.run_until_parked();
        cx.background_executor
            .advance_clock(crate::subagent::RETRY_AFTER);
        cx.run_until_parked();
        view.update(&mut cx, |view, cx| {
            assert!(
                !view.children[&(0, 0)].missing(),
                "the retry callback must start one final follow"
            );
            let _held = view
                .children
                .get_mut(&(0, 0))
                .unwrap()
                .hold_feed_for_test(cx);
            view.child_changed(
                (0, 0),
                vec![Followed::Missing("no such session (404)".into())],
                cx,
            );
            assert!(
                !view.sync_children(cx),
                "a final 404 must suppress another cycle"
            );
        });
        cx.background_executor
            .advance_clock(crate::subagent::RETRY_AFTER);
        cx.run_until_parked();
        view.update(&mut cx, |view, cx| {
            assert!(view.children[&(0, 0)].missing());
            assert!(!view.sync_children(cx));
        });
    }

    #[test]
    fn terminal_first_follow_missing_is_final() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = cx.new(|cx| {
            let mut view = crate::session::closed_view("local", "parent", cx);
            for event in [
                json!({"type":"session","session":{"id":"parent","cwd":"/tmp"}}),
                json!({"type":"turn.start","turn_start":{"id":"t"}}),
                json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"c","name":"subagent","arguments":{"task":"go"}}]}}),
            ] {
                apply(&mut view, cx, event);
            }
            view.strip.open = true;
            view.transcript.state.delegations = vec![ev_protocol::DelegationState {
                call: "c".into(), child: ev_protocol::child_id("parent", "c"), status: "error".into(),
                ..Default::default()
            }];
            assert!(view.sync_children(cx));
            let _held = view.children.get_mut(&(0, 0)).unwrap().hold_feed_for_test(cx);
            view.child_changed((0, 0), vec![Followed::Missing("no such session (404)".into())], cx);
            assert!(view.children[&(0, 0)].missing());
            assert!(!view.sync_children(cx), "capacity refusal must not cost another follow");
            view
        });
        cx.run_until_parked();
        cx.background_executor
            .advance_clock(crate::subagent::RETRY_AFTER + std::time::Duration::from_millis(1));
        cx.run_until_parked();
        view.update(&mut cx, |view, cx| {
            assert!(view.children[&(0, 0)].missing());
            assert!(!view.sync_children(cx));
        });
    }

    #[test]
    fn terminal_missing_child_is_not_restarted() {
        let mut cx = ev_gui::TestAppContext::single();
        cx.new(|cx| {
            let mut view = crate::session::closed_view("local", "parent", cx);
            for event in [
                json!({"type":"session","session":{"id":"parent","cwd":"/tmp"}}),
                json!({"type":"turn.start","turn_start":{"id":"t"}}),
                json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"c","name":"subagent","arguments":{"task":"go"}}]}}),
            ] {
                apply(&mut view, cx, event);
            }
            view.strip.open = true;
            for status in ["done", "error", "interrupted"] {
                view.transcript.state.delegations = vec![ev_protocol::DelegationState {
                    call: "c".into(), child: ev_protocol::child_id("parent", "c"), status: status.into(),
                    ..Default::default()
                }];
                let mut child = Child::new("local".into(), ev_protocol::child_id("parent", "c"));
                child.start((0, 0), view.client.clone(), true, cx);
                child.apply(vec![Followed::Missing("no such session (404)".into())]);
                view.children.insert((0, 0), child);
                assert!(!view.sync_children(cx), "a terminal missing child must not restart: {status}");
                assert!(view.children[&(0, 0)].missing());
            }
            // a nonterminal launch can still create its session after the 404.
            view.transcript.state.delegations[0].status = "starting".into();
            let mut child = Child::new("local".into(), ev_protocol::child_id("parent", "c"));
            child.apply(vec![Followed::Missing("no such session (404)".into())]);
            view.children.insert((0, 0), child);
            assert!(view.sync_children(cx));
            assert!(!view.children[&(0, 0)].missing());
            view
        });
    }

    #[test]
    fn terminal_missing_remote_child_restarts_at_new_endpoint() {
        let mut cx = ev_gui::TestAppContext::single();
        cx.new(|cx| {
            let mut view = crate::session::closed_view("local", "parent", cx);
            for event in [
                json!({"type":"session","session":{"id":"parent","cwd":"/tmp"}}),
                json!({"type":"turn.start","turn_start":{"id":"t"}}),
                json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"c","name":"subagent","arguments":{"machine":"remote","task":"go"}}]}}),
            ] {
                apply(&mut view, cx, event);
            }
            view.strip.open = true;
            view.transcript.state.delegations = vec![ev_protocol::DelegationState {
                call: "c".into(), child: ev_protocol::child_id("parent", "c"), machine: "remote".into(), status: "error".into(),
                ..Default::default()
            }];
            let original = Client::new(Endpoint::Socket("/old/s".into()), "viewer");
            view.clients.borrow_mut().insert("remote".into(), original.clone());
            assert!(view.sync_children(cx));
            let child = view.children.get_mut(&(0, 0)).unwrap();
            let _held = child.hold_feed_for_test(cx);
            child.apply(vec![Followed::Missing("no such session (404)".into())]);
            assert!(!view.children[&(0, 0)].waiting());
            assert!(!view.sync_children(cx), "the same endpoint must not retry a terminal 404");
            assert!(view.children[&(0, 0)].missing());
            let replacement = Client::new(Endpoint::Socket("/new/s".into()), "viewer");
            view.clients.borrow_mut().insert("remote".into(), replacement.clone());
            assert!(view.sync_children(cx), "a replacement endpoint must restart a terminal missing child");
            let child = &view.children[&(0, 0)];
            assert!(!child.missing());
            assert!(!child.needs_client(&replacement));
            assert!(child.needs_client(&original));
            view
        });
    }

    #[test]
    fn terminal_existing_child_still_replays() {
        let mut cx = ev_gui::TestAppContext::single();
        cx.new(|cx| {
            let mut view = crate::session::closed_view("local", "parent", cx);
            for event in [
                json!({"type":"session","session":{"id":"parent","cwd":"/tmp"}}),
                json!({"type":"turn.start","turn_start":{"id":"t"}}),
                json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"c","name":"subagent","arguments":{"task":"go"}}]}}),
            ] {
                apply(&mut view, cx, event);
            }
            view.transcript.state.delegations = vec![ev_protocol::DelegationState {
                call: "c".into(), child: ev_protocol::child_id("parent", "c"), status: "done".into(),
                ..Default::default()
            }];
            view.strip.open = true;
            assert!(view.sync_children(cx), "the timeline must start the first replay even when done");
            let child = view.children.get_mut(&(0, 0)).unwrap();
            child.apply(crate::session::fixture::batch(crate::session::fixture::diff_session(1, 1)));
            let _held = child.hold_feed_for_test(cx);
            assert!(!view.sync_children(cx));
            assert_ne!(view.children[&(0, 0)].transcript.entries.len(), 0);
            view.open_changes(cx);
            assert!(!view.children[&(0, 0)].transcript.entries.is_empty(), "Changes keeps completed child steps");
            view
        });
    }

    #[test]
    fn endpoint_refresh_keeps_unsent_input_and_identity() {
        let mut cx = ev_gui::TestAppContext::single();
        let (sent, received) = std::sync::mpsc::channel();
        let view = cx.new(|cx| {
            let (_tx, rx) = async_channel::unbounded();
            let original = Client::new(Endpoint::Socket("/old/s".into()), "retained-viewer");
            let mut view = SessionView::with_feed(
                "ssh:mini".into(),
                "test".into(),
                original,
                crate::subagent::Clients::default(),
                rx,
                cx,
            );
            view.set_box("unsent draft", cx);
            view.unsent = Some(ev_protocol::Input {
                id: "retry-id".into(),
                text: "unsent draft".into(),
                ..Default::default()
            });
            // a queued call must resolve its client when it runs, not at tab creation.
            view.run(
                false,
                move |client, _| {
                    sent.send(client.endpoint().clone()).unwrap();
                    Ok(())
                },
                |_, result, _| {
                    assert!(result.is_ok());
                },
            );
            for path in ["/retry/s", "/restarted-daemon/s"] {
                let replacement = Client::new(Endpoint::Socket(path.into()), "listing-client");
                view.refresh_client(&replacement, cx);
                assert_eq!(view.client.endpoint(), &Endpoint::Socket(path.into()));
                assert_eq!(view.client.id(), "retained-viewer");
                assert_eq!(view.editor.read(cx).text(), "unsent draft");
                assert!(view.has_local_work(cx));
                assert_eq!(view.unsent.as_ref().unwrap().id, "retry-id");
            }
            view
        });
        cx.run_until_parked();
        assert_eq!(
            received.try_recv().unwrap(),
            Endpoint::Socket("/restarted-daemon/s".into())
        );
        drop(view);
    }

    #[test]
    fn a_child_no_longer_followed_leaves_no_rows() {
        let mut cx = ev_gui::TestAppContext::single();
        cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            let calls: Vec<_> = (0..5)
                .map(|n| json!({"id": format!("c{n}"), "name": "subagent", "arguments": {"machine": "xps", "task": "go"}}))
                .collect();
            for event in [
                json!({"type":"session","session":{"id":"s","cwd":"/tmp"}}),
                json!({"type":"turn.start","turn_start":{"id":"t"}}),
                json!({"type":"message","message":{"role":"assistant","tool_calls":calls}}),
            ] {
                apply(&mut view, cx, event);
            }
            view.folds.open.insert(0);
            view.folds.calls.extend((0..5).map(|n| Key::top(0, n)));
            // the timeline follows them all; inline cards follow four.
            view.toggle_timeline(cx);
            for child in view.children.values_mut() {
                child.transcript =
                    Transcript::from_events(&crate::session::fixture::diff_session(1, 1));
            }
            view.relayout(false);
            let shows = |view: &SessionView| {
                view.rows
                    .iter()
                    .any(|(row, _)| matches!(row, Row::Child((0, 4), _)))
            };
            assert!(shows(&view));
            view.toggle_timeline(cx);
            assert!(!view.children.contains_key(&(0, 4)));
            assert!(!shows(&view), "{:?}", view.rows);
            view
        });
    }

    #[test]
    fn replay_opens_completed_turns_without_following_tail() {
        let mut cx = ev_gui::TestAppContext::single();
        cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            apply(
                &mut view,
                cx,
                json!({"type":"session","session":{"id":"s","cwd":"/tmp"}}),
            );
            for id in ["first", "second"] {
                apply(
                    &mut view,
                    cx,
                    json!({"type":"turn.start","turn_start":{"id":id}}),
                );
                apply(
                    &mut view,
                    cx,
                    json!({"type":"message","message":{"role":"assistant","text":"Done."}}),
                );
                apply(
                    &mut view,
                    cx,
                    json!({"type":"turn.end","turn_end":{"id":id,"status":"done"}}),
                );
            }
            apply(&mut view, cx, json!({"type":"live","live":{}}));
            let turns = view.turn_entries();
            assert_eq!(turns.len(), 2);
            for entry in &turns {
                assert!(
                    view.folds.open.contains(entry),
                    "replayed turn {entry} must open"
                );
                assert!(
                    view.rows
                        .iter()
                        .any(|(row, _)| matches!(row, Row::Item(e, _) if *e == *entry)),
                    "replayed turn {entry} must lay out its contents"
                );
            }
            assert_eq!(view.list.logical_scroll_top().item_ix, 0);
            view.fold_all(true, cx);
            apply(&mut view, cx, json!({"type":"live","live":{}}));
            assert!(
                view.folds.open.is_empty(),
                "later live frames must respect manual folding"
            );
            assert!(!view.at_tail.get());
            apply(
                &mut view,
                cx,
                json!({"type":"turn.start","turn_start":{"id":"next"}}),
            );
            assert_eq!(view.folds.open.len(), 1, "only the new turn opens");
            assert!(
                view.folds
                    .open
                    .contains(view.turn_entries().last().unwrap())
            );

            let mut replay = vec![Followed::Signal(Signal::Reset)];
            replay.extend(
                crate::session::fixture::diff_session(0, 0)
                    .into_iter()
                    .map(|event| Followed::Signal(Signal::Event(Box::new(event)))),
            );
            for value in [
                json!({"type":"turn.start","turn_start":{"id":"running"}}),
                json!({"type":"live","live":{}}),
            ] {
                let mut value = value;
                value["seq"] = replay.len().into();
                value["time"] = "2026-10-18T12:00:00Z".into();
                replay.push(Followed::Signal(Signal::Event(Box::new(
                    serde_json::from_value(value).unwrap(),
                ))));
            }
            view.apply(replay, cx);
            assert_eq!(view.turn_entries().len(), 2);
            assert_eq!(
                view.folds.open.len(),
                2,
                "reset opens completed and running turns"
            );
            view
        });
    }
}

#[cfg(test)]
mod live_tests {
    use super::super::rows::stream_key;
    use super::*;
    use ev_gui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;

    fn event(mut value: serde_json::Value, seq: u64) -> Followed {
        value["seq"] = seq.into();
        value["time"] = "2026-10-19T00:00:00Z".into();
        Followed::Signal(Signal::Event(Box::new(
            serde_json::from_value(value).unwrap(),
        )))
    }

    fn persisted(view: &SessionView, value: serde_json::Value) -> Followed {
        event(value, view.transcript.state.last_seq + 1)
    }

    /// A view whose stream is live, after one finished turn.
    fn live(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext) {
        let (view, cx) = cx.add_window_view(|_, cx| crate::session::test_view("test", "test", cx));
        view.update(cx, |view, cx| {
            let answer = crate::session::fixture::answer_session(1, "Earlier.");
            let mut replay = vec![Followed::Signal(Signal::Connected)];
            replay.extend(crate::session::batch(answer));
            replay.push(event(json!({"type":"live","live":{}}), 0));
            view.apply(replay, cx);
        });
        cx.run_until_parked();
        (view, cx)
    }

    fn start_turn(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
        view.update(cx, |view, cx| {
            let start = persisted(view, json!({"type":"turn.start","turn_start":{"id":"t2"}}));
            view.apply(vec![start], cx);
        });
        cx.run_until_parked();
    }

    fn text(offset: usize, delta: &str) -> Followed {
        event(
            json!({"type":"text","text":{"turn":"t2","offset":offset,"delta":delta}}),
            0,
        )
    }

    fn stream_rows(view: &SessionView) -> usize {
        (view.rows.iter())
            .filter(|(row, _)| matches!(row, Row::Stream(..)))
            .count()
    }

    /// The first text of an answer after an earlier one lays its row out
    /// while it folds that answer; the row must also draw.
    #[ev_gui::test]
    fn the_first_text_of_a_new_answer_draws(cx: &mut TestAppContext) {
        let (view, cx) = live(cx);
        start_turn(&view, cx);
        let before = view.read_with(cx, |view, cx| {
            assert!(view.folds.latest.is_some(), "an earlier answer is latest");
            view.panes.transcript_renders(cx)
        });
        view.update(cx, |view, cx| view.apply(vec![text(0, "Hello")], cx));
        cx.run_until_parked();
        let after = view.read_with(cx, |view, cx| {
            assert_eq!(stream_rows(view), 1, "the stream row was laid out");
            view.panes.transcript_renders(cx)
        });
        assert!(
            after > before,
            "drew nothing: {before} renders, then {after}"
        );
    }

    /// Closing a search restores what it saved, and a save during it writes that.
    #[ev_gui::test]
    fn a_searchs_saved_folds_follow_the_stream(cx: &mut TestAppContext) {
        let (view, cx) = live(cx);
        start_turn(&view, cx);
        let long = "A paragraph.\n\n".repeat(60);
        let was = view.update(cx, |view, cx| {
            view.apply(vec![text(0, &long)], cx);
            let was = stream_key(&view.transcript).unwrap();
            view.folds.sources.insert((was, 7));
            was
        });
        view.update(cx, |view, cx| assert!(view.begin_feed_search(cx)));
        cx.run_until_parked();
        let now = view.update(cx, |view, cx| {
            let mail = persisted(
                view,
                json!({"type":"mail","mail":{"id":"m","key":"k",
                    "from":{"session":"peer"},"to":{"session":"test"},"text":"hi"}}),
            );
            view.apply(vec![mail], cx);
            let now = stream_key(&view.transcript).unwrap();
            assert_ne!(now, was);
            now
        });
        view.read_with(cx, |view, cx| {
            let saved = &view.feed_search.as_ref().unwrap().original.folds;
            let local = view.capture_local(cx).0;
            assert!(local.folds.sources.contains(&(now, 7)));
            assert!(saved.sources.contains(&(now, 7)));
            assert!(
                !saved.auto_full.contains(&was),
                "the landed item stays clean"
            );
        });
    }

    /// An item landing in the running turn moves the key the streaming
    /// text will have; the answer keeps what it showed and lands with it.
    #[ev_gui::test]
    fn an_item_landing_mid_stream_keeps_the_answer_open(cx: &mut TestAppContext) {
        let (view, cx) = live(cx);
        start_turn(&view, cx);
        let long = "A paragraph.\n\n".repeat(60);
        view.update(cx, |view, cx| {
            view.apply(vec![text(0, &long)], cx);
            let mut was = stream_key(&view.transcript).unwrap();
            view.folds.sources.insert((was, 7));
            let open = stream_rows(view);
            assert!(open > 1, "the answer shows open");
            for landing in ["mail", "unreadable", "spoken"] {
                match landing {
                    "mail" => {
                        let mail = persisted(
                            view,
                            json!({"type":"mail","mail":{"id":"m","key":"k",
                                "from":{"session":"peer"},"to":{"session":"test"},"text":"hi"}}),
                        );
                        view.apply(vec![mail], cx);
                    }
                    "unreadable" => {
                        let seq = view.transcript.state.last_seq + 1;
                        let bad = Signal::Unreadable(seq, "bad line".into());
                        view.apply(vec![Followed::Signal(bad)], cx);
                    }
                    _ => view.spoken("user", "hi", cx),
                }
                let now = stream_key(&view.transcript).unwrap();
                assert_ne!(now, was, "{landing} moved the key");
                assert_eq!(stream_rows(view), open, "{landing} collapsed the answer");
                assert!(view.folds.sources.contains(&(now, 7)), "{landing}");
                was = now;
            }
            let message = persisted(
                view,
                json!({"type":"message","message":{"role":"assistant","text":long}}),
            );
            view.apply(vec![message], cx);
            assert_eq!(view.folds.latest, Some(was));
            assert!(view.folds.text_full(was), "it landed open");
        });
    }

    /// A verdict a status frame changes lays its row out; it must draw.
    #[ev_gui::test]
    fn a_verdict_a_status_frame_changes_draws(cx: &mut TestAppContext) {
        let (view, cx) = live(cx);
        let turn = view.read_with(cx, |view, _| {
            view.transcript.turns().next_back().unwrap().id.clone()
        });
        let verdict = |word: &str, reason: &str| ev_protocol::Verdict {
            turn: turn.clone(),
            verdict: word.into(),
            reason: reason.into(),
            ..Default::default()
        };
        let (goal, listing) = (
            verdict("verified", "the log"),
            verdict("not_done", "a listing"),
        );
        view.update(cx, |view, cx| {
            view.transcript.state.goal = Some(ev_protocol::Goal {
                audits: vec![goal],
                ..Default::default()
            });
            view.set_verdict(Some(listing), cx);
        });
        cx.run_until_parked();
        let before = view.read_with(cx, |view, cx| view.panes.transcript_renders(cx));
        view.update(cx, |view, cx| {
            let status = event(json!({"type":"status","status":{"activity":"thinking"}}), 0);
            view.apply(vec![status], cx);
        });
        cx.run_until_parked();
        let after = view.read_with(cx, |view, cx| {
            assert_eq!(view.jev.get(&turn).unwrap().verdict, "verified");
            view.panes.transcript_renders(cx)
        });
        assert!(
            after > before,
            "drew nothing: {before} renders, then {after}"
        );
    }

    /// A refused meta event leaves a note, which shows wherever it landed:
    /// after the entries, or in the running turn.
    #[ev_gui::test]
    fn a_refused_meta_event_shows_its_note(cx: &mut TestAppContext) {
        let (view, cx) = live(cx);
        let refuse = |view: &Entity<SessionView>, cx: &mut VisualTestContext| {
            view.update(cx, |view, cx| {
                let meta = persisted(view, json!({"type":"meta","meta":{}}));
                view.apply(vec![meta], cx);
            });
        };
        refuse(&view, cx);
        view.read_with(cx, |view, _| {
            let entry = view.transcript.entries.len() - 1;
            assert!(
                view.rows.iter().any(|(row, _)| *row == Row::Note(entry)),
                "no row for the note: {:?}",
                view.transcript.entries[entry]
            );
        });
        start_turn(&view, cx);
        refuse(&view, cx);
        view.read_with(cx, |view, _| {
            let entry = view.transcript.entries.len() - 1;
            let ev_protocol::Entry::Turn(turn) = &view.transcript.entries[entry] else {
                panic!("the turn runs");
            };
            let note = turn.items.len() - 1;
            assert!(matches!(turn.items[note], ev_protocol::Item::Note(_)));
            assert!(
                (view.rows.iter()).any(|(row, _)| *row == Row::Item(entry, note)),
                "no row for the note in the running turn: {:?}",
                view.rows
            );
        });
    }
}

#[cfg(test)]
mod svg_reflow_tests {
    use super::*;
    use ev_gui::{TestAppContext, VisualTestContext, px};
    use serde_json::json;

    // em sizes give no hint, so the visual grows from its placeholder.
    const SOURCE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10em" height="20em"><rect width="100" height="200" fill="red"/></svg>"#;

    fn session(cx: &mut TestAppContext) -> (ev_gui::Entity<SessionView>, &mut VisualTestContext) {
        session_with_source(cx, SOURCE)
    }

    fn session_with_source<'a>(
        cx: &'a mut TestAppContext,
        source: &str,
    ) -> (ev_gui::Entity<SessionView>, &'a mut VisualTestContext) {
        let (view, cx) = cx.add_window_view(|_, cx| crate::session::test_view("test", "test", cx));
        let text = format!(
            "{}\n\n```svg\n{source}\n```\n\nEnd of answer.",
            "Earlier paragraph.\n\n".repeat(24)
        );
        let events = [
            json!({"type":"session","session":{"id":"s","cwd":"/tmp"}}),
            json!({"type":"turn.start","turn_start":{"id":"t"}}),
            json!({"type":"message","message":{"role":"assistant","text":text}}),
            json!({"type":"turn.end","turn_end":{"id":"t","status":"done"}}),
            json!({"type":"live","live":{}}),
        ]
        .into_iter()
        .enumerate()
        .map(|(ix, mut value)| {
            value["seq"] = (ix + 1).into();
            value["time"] = "2026-10-20T00:00:00Z".into();
            Followed::Signal(Signal::Event(Box::new(
                serde_json::from_value(value).unwrap(),
            )))
        })
        .collect();
        // add_window_view drains tasks; populate afterward to keep the first draw cold.
        view.update(cx, |view, cx| {
            view.apply(events, cx);
            view.folds.full.insert(super::super::Key::top(0, 0));
            view.relayout(false);
        });
        (view, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear());
    }

    #[ev_gui::test]
    fn cold_svg_completion_preserves_head_after_explicit_jump(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        view.update(cx, |view, cx| {
            view.jump_to_latest();
            view.panes.redraw_transcript(cx);
        });
        draw(cx);
        let before = view.read_with(cx, |view, _| view.list.logical_scroll_top());
        cx.run_until_parked();
        draw(cx);
        view.read_with(cx, |view, cx| {
            assert_eq!(crate::svg::revision(cx), 1);
            assert!(!view.at_tail.get());
            let after = view.list.logical_scroll_top();
            assert_eq!(
                (after.item_ix, after.offset_in_item),
                (before.item_ix, before.offset_in_item)
            );
        });
        assert!(cx.debug_bounds("jump-to-latest").is_some());
    }

    #[ev_gui::test]
    fn failed_svg_completion_preserves_head(cx: &mut TestAppContext) {
        let (view, cx) = session_with_source(cx, "<svg><script/></svg>");
        view.update(cx, |view, cx| {
            view.list.scroll_to(ev_gui::ListOffset::default());
            view.panes.redraw_transcript(cx);
        });
        draw(cx);
        view.update(cx, |view, cx| {
            view.list.scroll_to(ev_gui::ListOffset::default());
            view.panes.redraw_transcript(cx);
        });
        draw(cx);
        let before = view.read_with(cx, |view, _| view.list.logical_scroll_top());
        cx.run_until_parked();
        draw(cx);
        view.read_with(cx, |view, cx| {
            assert_eq!(crate::svg::revision(cx), 1);
            let after = view.list.logical_scroll_top();
            assert_eq!(
                (after.item_ix, after.offset_in_item),
                (before.item_ix, before.offset_in_item)
            );
        });
    }

    #[ev_gui::test]
    fn successive_svg_completions_preserve_head(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        draw(cx);
        cx.run_until_parked();
        draw(cx);
        view.read_with(cx, |view, cx| {
            assert_eq!(crate::svg::revision(cx), 1);
            assert_eq!(view.svg_revision.get(), 1);
        });

        // admit a different visual only after the first completion was drawn.
        view.update(cx, |view, cx| {
            let source = SOURCE.replace("red", "blue");
            let events = [
                json!({"type":"turn.start","turn_start":{"id":"t2"}}),
                json!({"type":"message","message":{"role":"assistant","text":format!("```svg\n{source}\n```\n\nSecond answer.")}}),
                json!({"type":"turn.end","turn_end":{"id":"t2","status":"done"}}),
            ]
            .into_iter()
            .enumerate()
            .map(|(ix, mut value)| {
                value["seq"] = (view.transcript.state.last_seq + ix as u64 + 1).into();
                value["time"] = "2026-10-20T00:00:00Z".into();
                Followed::Signal(Signal::Event(Box::new(
                    serde_json::from_value(value).unwrap(),
                )))
            })
            .collect();
            view.apply(events, cx);
            let entry = *view.turn_entries().last().unwrap();
            view.folds.full.insert(super::super::Key::top(entry, 0));
            view.relayout(false);
            // reveal the cold second visual explicitly; updates never do so.
            view.jump_to_latest();
        });
        draw(cx);
        let before = view.read_with(cx, |view, cx| {
            assert_eq!(crate::svg::revision(cx), 1);
            view.list.logical_scroll_top()
        });
        cx.run_until_parked();
        draw(cx);
        cx.run_until_parked();
        draw(cx);
        let after = view.read_with(cx, |view, cx| {
            assert_eq!(crate::svg::revision(cx), 2);
            assert_eq!(view.svg_revision.get(), 2);
            view.list.logical_scroll_top()
        });
        assert_eq!(
            (after.item_ix, after.offset_in_item),
            (before.item_ix, before.offset_in_item),
            "each completion preserves the reader's head"
        );
    }

    #[ev_gui::test]
    fn cold_svg_completion_preserves_scrolled_away_reader(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        draw(cx);
        view.update(cx, |view, cx| {
            view.list.scroll_by(px(-80.));
            view.at_tail.set(false);
            view.panes.redraw_transcript(cx);
        });
        draw(cx);
        let before = view.read_with(cx, |view, _| view.list.logical_scroll_top());
        cx.run_until_parked();
        draw(cx);
        view.read_with(cx, |view, cx| {
            assert!(!view.at_tail.get());
            assert_eq!(crate::svg::revision(cx), 1);
            assert_eq!(
                view.svg_revision.get(),
                crate::svg::revision(cx),
                "an away reader must consume the completion without revealing the tail"
            );
            let after = view.list.logical_scroll_top();
            assert_eq!(
                (after.item_ix, after.offset_in_item),
                (before.item_ix, before.offset_in_item)
            );
        });
        view.update(cx, |view, cx| view.panes.redraw_transcript(cx));
        draw(cx);
        view.read_with(cx, |view, _| {
            assert!(!view.at_tail.get());
            let redrawn = view.list.logical_scroll_top();
            assert_eq!(
                (redrawn.item_ix, redrawn.offset_in_item),
                (before.item_ix, before.offset_in_item),
                "an ordinary redraw must preserve the away reader's offset"
            );
        });
    }
}

/// How many spent events a batch frees on the drawing thread; a replay
/// leaves thousands, and freeing them there holds the frame.
const SPENT_IN_PLACE: usize = 256;

/// What the transcript left of a batch's events. Many go off the drawing
/// thread to be freed.
#[derive(Default)]
struct Spent(
    #[expect(
        clippy::vec_box,
        reason = "unboxing would free each box on the drawing thread"
    )]
    Vec<Box<ev_protocol::Event>>,
);

impl Drop for Spent {
    fn drop(&mut self) {
        if self.0.len() > SPENT_IN_PLACE {
            let spent = std::mem::take(&mut self.0);
            std::thread::spawn(move || drop(spent));
        }
    }
}

/// How many replayed messages a first replay needs to fold away from the
/// drawing thread; shorter ones fold faster than a hand-off.
pub(crate) const PREFOLD_FROM: usize = 512;

/// What a batch can have changed; a mix can have changed anything.
#[derive(Clone, Copy, PartialEq)]
enum Scope {
    /// Text frames: only the streaming rows.
    Text,
    /// An edit of the title or description: no row, unless it was refused.
    Meta,
    /// Ordinary status frames: the chrome's status and elapsed summary.
    Activity,
    All,
}

/// Where a batch's events reach the transcript.
pub(super) enum Fold {
    /// Here, one event at a time.
    Here,
    /// Already, away from the drawing thread: what each folded event
    /// changed, in batch order.
    Done(std::vec::IntoIter<Folded>),
}

/// What folding one event changed that applying it reads back.
#[derive(Default)]
pub(super) struct Folded {
    /// The entry whose shell run the event changed.
    entry: Option<usize>,
    /// The session's label after an observation.
    label: Option<ev_protocol::Label>,
}

impl Folded {
    fn after(transcript: &Transcript, revision: u64, observation: bool) -> Self {
        let entry = if transcript.shells.revision() == revision {
            None
        } else {
            transcript.shells.last_changed_entry()
        };
        let label = if observation {
            transcript.state.label.clone()
        } else {
            None
        };
        Self { entry, label }
    }
}

/// A first replay folded into a transcript away from the drawing thread,
/// with what is left of its batch for applying it beyond the transcript.
pub(super) struct Prefolded {
    pub(super) batch: Vec<Followed>,
    transcript: Transcript,
    folded: Vec<Folded>,
    /// The summary of the finished turns, which the view would otherwise
    /// add up on its own thread.
    summary_memo: summary::Memo,
}

/// The messages of a first replay through its `live` frame, which a
/// transcript can fold alone, and the rest of the batch.
fn replay_prefix(mut batch: Vec<Followed>) -> (Vec<Followed>, Vec<Followed>) {
    let end = batch
        .iter()
        .position(Followed::ends_replay)
        .map_or(batch.len(), |at| {
            // the live frame belongs to the replay; a loss or reset does not.
            let live = matches!(&batch[at], Followed::Signal(Signal::Event(_)));
            at + usize::from(live)
        });
    let rest = batch.split_off(end);
    (batch, rest)
}

/// Folds a first replay as [`SessionView::apply`] would, event by event,
/// noting what each folded event changed.
pub(super) fn prefold(batch: Vec<Followed>) -> Prefolded {
    let _trace = crate::perf::span(c"prefold");
    let mut folder = Prefolder::default();
    let rest = batch
        .into_iter()
        .map(|message| folder.push_owned(message))
        .collect();
    let mut prefolded = folder.finish();
    prefolded.batch = rest;
    prefolded
}

/// A first replay's fold as its messages arrive, for [`prefold`] or a
/// follow's own thread.
#[derive(Default)]
pub(super) struct Prefolder {
    transcript: Transcript,
    folded: Vec<Folded>,
}

impl Prefolder {
    /// Moves what the transcript takes of an event into it, rather than
    /// copying it; returns the rest, with what applying the event on the
    /// drawing thread reads.
    pub(super) fn push_owned(&mut self, message: Followed) -> Followed {
        let Followed::Signal(Signal::Event(e)) = message else {
            if let Followed::Signal(Signal::Unreadable(seq, why)) = &message {
                self.transcript.unreadable(*seq, why.clone());
            }
            return message;
        };
        if matches!(
            e.kind.as_str(),
            TYPE_TEXT | TYPE_STATUS | TYPE_LIVE | TYPE_CONTROL
        ) {
            return Followed::Signal(Signal::Event(e));
        }
        let revision = self.transcript.shells.revision();
        let observation = e.kind == ev_protocol::TYPE_OBSERVATION;
        let input = e.input.as_ref().map(|input| input.id.clone());
        let message = e
            .message
            .as_ref()
            .map(|m| (m.role.clone(), m.attachments.clone()));
        let mut rest = self.transcript.fold_owned(e);
        if rest.input.is_none() {
            rest.input = input.map(|id| {
                Box::new(ev_protocol::Input {
                    id,
                    ..Default::default()
                })
            });
        }
        if rest.message.is_none() {
            rest.message = message.map(|(role, attachments)| ev_protocol::Message {
                role,
                attachments,
                ..Default::default()
            });
        }
        self.folded
            .push(Folded::after(&self.transcript, revision, observation));
        Followed::Signal(Signal::Event(rest))
    }

    /// The fold, with an empty batch for its replay's messages.
    pub(super) fn finish(self) -> Prefolded {
        let mut summary_memo = summary::Memo::default();
        summary::summarize_with(
            &self.transcript,
            chrono::Utc::now().fixed_offset(),
            &mut summary_memo,
        );
        Prefolded {
            batch: Vec::new(),
            transcript: self.transcript,
            folded: self.folded,
            summary_memo,
        }
    }
}

/// Where a follow's thread leaves the fold of its first replay, before
/// it hands the replay over.
pub(super) type FoldedReplay = std::sync::Arc<std::sync::Mutex<Option<Prefolded>>>;

/// Folds a session's first replay on its follow's thread.
struct ReplayFolder {
    folder: Option<Prefolder>,
    folded: FoldedReplay,
}

impl crate::feed::ReplayFold for ReplayFolder {
    fn push(&mut self, message: Followed) -> Followed {
        match &mut self.folder {
            Some(folder) => folder.push_owned(message),
            None => message,
        }
    }

    fn end(&mut self) {
        let _trace = crate::perf::span(c"prefold");
        if let (Some(folder), Ok(mut folded)) = (self.folder.take(), self.folded.lock()) {
            *folded = Some(folder.finish());
        }
    }
}
