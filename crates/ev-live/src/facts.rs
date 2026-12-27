//! What a session's details panel shows besides its rows: provider and
//! permissions, when it started, the goal, the label,
//! the skills it was offered, and the inputs of its state line.
//!
//! Contract: [`SessionSnap::facts`](crate::SessionSnap) is one
//! `Arc<SessionFacts>` that consecutive snapshots share while no
//! persisted event was folded between them. When one was, the facts are
//! built again from the transcript's state, and each part that is large
//! (the goal, the label, the skills) reuses the previous
//! snapshot's `Arc` while equal, so a publish clones only what changed.
//! Every fact comes from persisted events, so streamed text, the
//! activity line and the controller never rebuild them.

use std::sync::Arc;

use ev_protocol::{CompanionUsage, Goal, Item, Label, PlanningState, Skill, Time, Transcript};

use crate::row::hints;

/// How a session's last turn ended, for its state line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndedTurn {
    pub time: Time,
    /// `done`, `failed` or `interrupted`.
    pub status: Arc<str>,
    pub error: Arc<str>,
}

/// The skills a session was offered and the directory its project skills
/// sit under.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkillCatalog {
    pub root: Arc<str>,
    pub skills: Arc<[Skill]>,
}

/// the recorded inputs and prompt, not the feed's description of them.
#[derive(Debug, PartialEq)]
pub struct FailedSources {
    pub inputs: Vec<ev_protocol::VolumeInput>,
    pub message: String,
}

fn failed_sources(
    transcript: &Transcript,
    prev: Option<&Arc<FailedSources>>,
) -> Option<Arc<FailedSources>> {
    let ev_protocol::Entry::Setup(setup) = transcript.entries.first()? else {
        return None;
    };
    if !setup.failed || setup.sources.is_empty() {
        return None;
    }
    // resolution adds capture handles and checkout metadata, not new launch inputs
    let inputs = transcript
        .state
        .session
        .volume
        .as_ref()
        .map(|volume| &volume.requested)
        .filter(|inputs| !inputs.is_empty())
        .unwrap_or(&setup.sources);
    let message = crate::row::setup::opening(transcript)
        .map(|input| input.text.as_str())
        .or_else(|| {
            transcript
                .turns()
                .next()?
                .items
                .iter()
                .find_map(|item| match item {
                    Item::User { text, .. } => Some(text.as_str()),
                    _ => None,
                })
        })
        .unwrap_or_default();
    Some(match prev {
        Some(prev) if prev.inputs == *inputs && prev.message == message => Arc::clone(prev),
        _ => Arc::new(FailedSources {
            inputs: inputs.clone(),
            message: message.into(),
        }),
    })
}

/// The slow facts of a session, immutable and shared.
#[derive(Clone, Debug, Default, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent facts a panel reads
pub struct SessionFacts {
    /// durable conversation identity, including on a restored closed tab.
    pub assistant: Option<Arc<ev_protocol::Assistant>>,
    /// The provider as the session records it; empty is codex, ev's own
    /// loop. The model and effort are on the snapshot.
    pub provider: Arc<str>,
    pub permissions: Arc<str>,
    /// When the session started; `None` for a log that does not say.
    pub created: Option<Time>,
    /// The session's working directory as its log records it, empty
    /// before the log says.
    pub cwd: Arc<str>,
    /// The server resolves files directly in its filesystem, without a
    /// session-specific workspace binding.
    pub native_file_root: bool,
    /// A turn is open or a delegation still runs: Stop does something.
    pub can_stop: bool,
    /// A person set the title, and the exact edit that can be reset.
    pub title_edited: bool,
    pub meta_title: Option<Arc<ev_protocol::Edited>>,
    pub meta_description: Option<Arc<str>>,
    /// The goal, once one was set (a cleared goal stays, with its status).
    pub goal: Option<Arc<Goal>>,
    /// What the label routine last wrote and the server accepted.
    pub label: Option<Arc<Label>>,
    /// Effective session organization labels, including the project fallback.
    pub session_labels: Arc<[ev_protocol::session_labels::Label]>,
    /// The revision paired with the observed organization labels.
    pub session_labels_revision: u64,
    /// The newest recorded source event: the label is out of date when it
    /// is past `label.through`.
    pub source_seq: u64,
    /// What the label routine's calls used; `None` before it made one.
    pub companion_usage: Option<Arc<CompanionUsage>>,
    /// How many instruction files were loaded.
    pub instruction_sources: u32,
    pub skills: Arc<SkillCatalog>,
    pub failed_sources: Option<Arc<FailedSources>>,
    pub planning: Option<Arc<PlanningState>>,
    /// Mode selected for after the open turn, if different from its mode.
    pub planning_pending: Option<bool>,
    /// Why the server would refuse to select a mode.
    pub planning_selection_blocker: Option<&'static str>,
    /// Why the server would refuse to implement a presented plan now.
    pub planning_busy: Option<&'static str>,
    /// What the state line shows of a waiting approval or question: the
    /// call in one line, the tool's name, or the first question.
    pub waiting: Arc<str>,
    /// When the open turn started.
    pub started: Option<Time>,
    /// How the last turn ended.
    pub ended: Option<Arc<EndedTurn>>,
}

impl SessionFacts {
    /// The facts of `transcript`, sharing with `prev` every part that did
    /// not change.
    pub(crate) fn of(transcript: &Transcript, prev: Option<&Self>) -> Self {
        let state = &transcript.state;
        let session = &state.session;
        let settings = &session.settings;
        let last = transcript.last_turn();
        let (root, skills) = transcript.skills();
        let (_, sources) = transcript.instructions();
        Self {
            assistant: shared(
                session.assistant.as_ref(),
                prev.and_then(|p| p.assistant.as_ref()),
            ),
            provider: shared_str(&settings.provider, prev.map(|p| &p.provider)),
            permissions: shared_str(&settings.permissions, prev.map(|p| &p.permissions)),
            created: session.created,
            cwd: shared_str(&session.cwd, prev.map(|p| &p.cwd)),
            native_file_root: session.created.is_some()
                && session.cwd.starts_with('/')
                && session.volume.is_none(),
            can_stop: state.can_stop(),
            title_edited: state.meta.title.is_some(),
            meta_title: shared(
                state.meta.title.as_ref(),
                prev.and_then(|p| p.meta_title.as_ref()),
            ),
            meta_description: state
                .meta
                .description
                .as_ref()
                .map(|e| shared_str(&e.text, prev.and_then(|p| p.meta_description.as_ref()))),
            goal: shared(state.goal.as_ref(), prev.and_then(|p| p.goal.as_ref())),
            label: shared(state.label.as_ref(), prev.and_then(|p| p.label.as_ref())),
            session_labels: {
                let labels = state.effective_labels();
                match prev {
                    Some(old) if old.session_labels.as_ref() == labels.as_ref() => {
                        Arc::clone(&old.session_labels)
                    }
                    _ => Arc::from(labels.as_ref()),
                }
            },
            session_labels_revision: state.label_revision(),
            source_seq: state.source_seq(),
            companion_usage: shared(
                Some(&state.companion_usage).filter(|usage| usage.calls > 0),
                prev.and_then(|p| p.companion_usage.as_ref()),
            ),
            instruction_sources: u32::try_from(sources.len()).unwrap_or(u32::MAX),
            failed_sources: failed_sources(
                transcript,
                prev.and_then(|p| p.failed_sources.as_ref()),
            ),
            skills: shared_skills(root, skills, prev.map(|p| &p.skills)),
            planning: shared(
                state.planning.as_ref(),
                prev.and_then(|p| p.planning.as_ref()),
            ),
            planning_pending: state.planning_pending,
            planning_selection_blocker: state.planning_selection_blocker(),
            planning_busy: state.planning_switch_blocker(),
            waiting: shared_str(&waiting(transcript), prev.map(|p| &p.waiting)),
            started: last
                .filter(|turn| turn.end.is_none())
                .map(|turn| turn.start),
            ended: last.and_then(|turn| {
                let (time, end) = turn.end.as_ref()?;
                let now = EndedTurn {
                    time: *time,
                    status: end.status.as_str().into(),
                    error: end.error.as_str().into(),
                };
                Some(match prev.and_then(|p| p.ended.as_ref()) {
                    Some(old) if **old == now => Arc::clone(old),
                    _ => Arc::new(now),
                })
            }),
        }
    }
}

/// The line a waiting approval or question gives the state line: the
/// approved call as its row says it (else the tool's name), or the first
/// question. Empty when nothing waits.
fn waiting(transcript: &Transcript) -> String {
    let state = &transcript.state;
    if let Some(approval) = &state.approval {
        let call = transcript
            .last_turn()
            .and_then(|turn| {
                turn.items.iter().find_map(|item| match item {
                    Item::Tool(tool)
                        if tool.call.id == approval.call_id && tool.call.name == approval.tool =>
                    {
                        Some(hints::hint(tool, &state.session.cwd))
                    }
                    _ => None,
                })
            })
            .filter(|hint| !hint.is_empty());
        return call.unwrap_or_else(|| approval.tool.clone());
    }
    state
        .question
        .as_ref()
        .and_then(|question| question.questions.first())
        .map(|query| query.question.clone())
        .unwrap_or_default()
}

/// The same for a string.
pub(crate) fn shared_str(now: &str, prev: Option<&Arc<str>>) -> Arc<str> {
    match prev {
        Some(prev) if **prev == *now => Arc::clone(prev),
        _ => now.into(),
    }
}

/// The `Arc` of `now`: the previous one when it holds an equal value, so
/// consecutive snapshots share it and nothing is cloned.
pub(crate) fn shared<T: PartialEq + Clone>(
    now: Option<&T>,
    prev: Option<&Arc<T>>,
) -> Option<Arc<T>> {
    let now = now?;
    match prev {
        Some(prev) if **prev == *now => Some(Arc::clone(prev)),
        _ => Some(Arc::new(now.clone())),
    }
}

fn shared_skills(root: &str, now: &[Skill], prev: Option<&Arc<SkillCatalog>>) -> Arc<SkillCatalog> {
    match prev {
        Some(prev) if *prev.root == *root && *prev.skills == *now => Arc::clone(prev),
        _ => Arc::new(SkillCatalog {
            root: root.into(),
            skills: now.into(),
        }),
    }
}

/// Text a person may have set or the label routine wrote, and which.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Described<'a> {
    pub text: &'a str,
    /// A person set it: it can be reset to automatic.
    pub edited: bool,
}

impl crate::SessionSnap {
    /// The title supplied by the session: the one a person set, else the
    /// label's or the first line of the first input.
    pub fn resolved_title(&self) -> Option<&str> {
        let facts = &*self.facts;
        let person = facts.meta_title.as_ref().map(|edit| edit.text.as_str());
        let label = facts.label.as_ref().map(|l| l.title.as_str());
        [person, label]
            .into_iter()
            .flatten()
            .chain(self.title.lines().take(1))
            .find(|text| !text.trim().is_empty())
    }

    /// The resolved title or the first 12 characters of the id.
    pub fn display_title(&self) -> &str {
        self.resolved_title().unwrap_or_else(|| {
            let end = self
                .id
                .char_indices()
                .nth(12)
                .map_or(self.id.len(), |(at, _)| at);
            &self.id[..end]
        })
    }

    /// The description to show: the one a person set, else the label's,
    /// when it has text.
    pub fn description(&self) -> Option<Described<'_>> {
        let facts = &*self.facts;
        if let Some(text) = facts.meta_description.as_deref() {
            return Some(Described { text, edited: true });
        }
        let label = facts.label.as_ref()?.description.trim();
        (!label.is_empty()).then_some(Described {
            text: label,
            edited: false,
        })
    }
}
