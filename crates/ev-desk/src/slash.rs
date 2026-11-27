//! The slash commands of the message box (`docs/ev-view/commands.md`,
//! "Slash commands"): the catalog with the old viewer's wording, and
//! what `/` and the text after it suggest, as a cheap filter over a
//! short list. `/goal` is always offered and a server that cannot is heard from
//! when it refuses.
//!
//! This module only decides what the box offers and what a pick means
//! ([`Pick`]); `slash_ops` carries a pick out.

use ev_client::{Models, Provider};
use ev_protocol::{GOAL_AUDITING, GOAL_PAUSED, GOAL_VERIFIED, GOAL_WORKING, Goal};

/// A command the message box runs instead of sending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    New,
    Archive,
    Stop,
    Model,
    Effort,
    Draw,
    Fold,
    Unfold,
    Timeline,
    Goal,
    Plan,
    Voice,
    Help,
    Fork,
    Rename,
    Changes,
    Files,
    Search,
    Compact,
}

/// Every command, by name, with a line that says what it does.
const COMMANDS: [(Command, &str, &str); 19] = [
    (Command::New, "/new", "Start a session in this directory"),
    (
        Command::Model,
        "/model",
        "Switch the model from the next message",
    ),
    (Command::Effort, "/effort", "Switch the reasoning effort"),
    (Command::Stop, "/stop", "Stop the running turn"),
    (Command::Draw, "/draw", "Draw an image to attach"),
    (
        Command::Goal,
        "/goal",
        "Keep working toward an objective until Jev verifies it",
    ),
    (
        Command::Plan,
        "/plan",
        "Plan before implementing; send a prompt to draft the plan",
    ),
    (
        Command::Compact,
        "/compact",
        "Compact earlier messages to free the model's context",
    ),
    (Command::Voice, "/voice", "Talk to this session"),
    (Command::Fold, "/fold", "Fold every turn"),
    (Command::Unfold, "/unfold", "Unfold every turn"),
    (Command::Timeline, "/timeline", "Show or hide the timeline"),
    (Command::Changes, "/changes", "Open Changes in a tab"),
    (Command::Files, "/files", "Browse the workspace files"),
    (Command::Search, "/search", "Search this chat"),
    (
        Command::Fork,
        "/fork",
        "Compose a fork from the last message; optionally add a prompt",
    ),
    (Command::Rename, "/rename", "Rename this session"),
    (
        Command::Archive,
        "/archive",
        "Archive this session and remove its managed workspace",
    ),
    (Command::Help, "/help", "List the commands"),
];

/// Every command's name and what it does, in list order.
pub fn catalog() -> impl Iterator<Item = (&'static str, &'static str)> {
    COMMANDS.iter().map(|&(_, name, detail)| (name, detail))
}

/// The most chips a row draws.
pub const MAX_CHIPS: usize = 12;

impl Command {
    /// The name with its slash.
    pub fn name(self) -> &'static str {
        COMMANDS
            .iter()
            .find(|(c, ..)| *c == self)
            .map_or("", |(_, name, _)| name)
    }

    /// Whether the command acts for the controller of the session.
    pub fn needs_control(self) -> bool {
        matches!(
            self,
            Command::Stop | Command::Goal | Command::Plan | Command::Compact
        )
    }

    /// Whether the command keeps its text until its request answers, so a
    /// refusal leaves the draft; local UI commands consume it at once.
    pub fn keeps_text(self) -> bool {
        matches!(
            self,
            Command::Goal
                | Command::Plan
                | Command::Stop
                | Command::Voice
                | Command::Fork
                | Command::Compact
        )
    }

    /// Whether the command takes a choice after its name.
    fn takes_choice(self) -> bool {
        matches!(self, Command::Model | Command::Effort | Command::Goal)
    }
}

/// What picking a suggestion does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    /// Runs a command.
    Run(Command),
    /// Writes the command and a space, to show its choices.
    Choose(Command),
    /// Runs a command with one of its choices.
    With(Command, String),
    /// A model keeps its provider identity separate from its display label.
    Model { provider: String, model: String },
}

/// One chip of the row above the box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub label: String,
    pub detail: String,
    pub pick: Pick,
    /// The choice in use now, such as the current model.
    pub current: bool,
}

impl Suggestion {
    fn new(label: impl Into<String>, detail: impl Into<String>, pick: Pick) -> Self {
        Self {
            label: label.into(),
            detail: detail.into(),
            pick,
            current: false,
        }
    }
}

/// Where a session's goal stands, as the old viewer reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stand {
    Working,
    Complete,
    Blocked,
    BudgetLimited,
    Paused,
    Cleared,
}

impl Stand {
    /// The stand of `goal` while a turn does or does not run.
    pub fn of(goal: &Goal, _running: bool) -> Self {
        match goal.status.as_str() {
            GOAL_WORKING | GOAL_AUDITING => Stand::Working,
            GOAL_VERIFIED | ev_protocol::GOAL_COMPLETED => Stand::Complete,
            ev_protocol::GOAL_BLOCKED => Stand::Blocked,
            ev_protocol::GOAL_BUDGET_LIMITED => Stand::BudgetLimited,
            GOAL_PAUSED => Stand::Paused,
            _ => Stand::Cleared,
        }
    }
}

/// A model's identity, without encoding either part in a display string.
struct ModelChoice<'a> {
    provider: &'a str,
    model: &'a str,
}

impl ModelChoice<'_> {
    fn label(&self) -> String {
        format!("{} / {}", self.provider, self.model)
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static MODEL_CHOICE_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn qualified_models(providers: &[Provider]) -> impl Iterator<Item = ModelChoice<'_>> {
    #[cfg(test)]
    MODEL_CHOICE_BUILDS.with(|n| n.set(n.get() + 1));
    providers.iter().flat_map(|p| {
        let provider = if p.name.is_empty() { "codex" } else { &p.name };
        p.models
            .iter()
            .map(move |model| ModelChoice { provider, model })
    })
}

/// Filters every provider's models while retaining the selected provider.
fn suggest_models<'a>(
    options: impl Iterator<Item = ModelChoice<'a>>,
    typed: &str,
    current: (&str, &str),
) -> Vec<Suggestion> {
    let labeled = options.map(|choice| (choice.label(), choice));
    ranked(labeled, typed.trim(), |(label, _)| label)
        .into_iter()
        .map(|(label, choice)| {
            let in_use = (choice.provider, choice.model) == current;
            let detail = if in_use {
                "In use now".into()
            } else {
                format!("Use {label} from the next message")
            };
            Suggestion {
                label,
                detail,
                pick: Pick::Model {
                    provider: choice.provider.to_owned(),
                    model: choice.model.to_owned(),
                },
                current: in_use,
            }
        })
        .collect()
}

/// The room operations that apply to this composer.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum VoiceChoices {
    #[default]
    Start,
    End,
    Live,
    Muted,
}

/// What a command's choices are, and which is in use.
pub struct Choices<'a> {
    pub catalog: Option<&'a Models>,
    pub provider: &'a str,
    pub efforts: &'a [String],
    pub model: &'a str,
    pub effort: &'a str,
    /// Where the session's goal stands, if it has one.
    pub goal: Option<Stand>,
    pub voice: VoiceChoices,
}

impl Choices<'_> {
    fn providers(&self) -> &[Provider] {
        self.catalog.map_or(&[], |m| &m.providers)
    }

    fn fallback_models(&self) -> &[String] {
        self.catalog.map_or(&[], |m| m.of(self.provider))
    }
}

/// The suggestions for the text of the box, best first; `None` when the
/// text is not a command.
pub fn suggest(text: &str, choices: &Choices) -> Option<Vec<Suggestion>> {
    let rest = text.strip_prefix('/')?;
    // fork prompts may span lines and must never fall through as chat
    if let Some(arg) = fork_prompt(text) {
        return Some(vec![fork_suggestion(arg)]);
    }
    // goal objectives may span lines; they must never fall through as chat
    if let Some(arg) = after(rest, "goal") {
        return Some(goal_suggestions(arg, choices.goal));
    }
    if let Some(title) = rename_title(text) {
        return Some(vec![Suggestion::new(
            "/rename",
            "Edit the session title",
            if title.is_empty() {
                Pick::Run(Command::Rename)
            } else {
                Pick::With(Command::Rename, title.to_owned())
            },
        )]);
    }
    if text.trim_end() == "/draw" {
        return Some(commands("draw", choices));
    }
    if rest.contains('\n') {
        return None;
    }
    let Some((name, arg)) = rest.split_once(' ') else {
        return Some(commands(rest, choices));
    };
    let (command, ..) = COMMANDS.iter().find(|(_, n, _)| n[1..] == *name)?;
    if *command == Command::Plan {
        return Some(plan_suggestions(arg.trim()));
    }
    if *command == Command::Voice {
        return Some(voice_suggestions(arg.trim(), choices.voice));
    }
    if !command.takes_choice() {
        return None;
    }
    let (options, current) = match command {
        Command::Model => {
            let mut models = qualified_models(choices.providers()).peekable();
            if models.peek().is_some() {
                return Some(suggest_models(
                    models,
                    arg,
                    (choices.provider, choices.model),
                ));
            }
            (choices.fallback_models(), choices.model)
        }
        _ => (choices.efforts, choices.effort),
    };
    let suggestions = ranked(options.iter().map(String::as_str), arg.trim(), |o| o)
        .into_iter()
        .map(|option| Suggestion {
            label: option.to_string(),
            detail: if option == current {
                "In use now".into()
            } else {
                format!("Use {option} from the next message")
            },
            pick: Pick::With(*command, option.to_string()),
            current: option == current,
        })
        .collect();
    Some(suggestions)
}

/// The trimmed text after `word`, when whitespace separates the two.
fn after<'a>(rest: &'a str, word: &str) -> Option<&'a str> {
    let arg = rest.strip_prefix(word)?;
    arg.starts_with(char::is_whitespace).then(|| arg.trim())
}

pub(crate) fn rename_title(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("/rename")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// A fork is exact: a bare command or a literal space followed by its prompt.
pub(crate) fn fork_prompt(text: &str) -> Option<&str> {
    if text == "/fork" {
        Some("")
    } else {
        text.strip_prefix("/fork ").map(str::trim)
    }
}

/// Commands that can be typed fully before the first chip frame.
pub(crate) fn opens_editor(text: &str) -> bool {
    text.trim_end() == "/draw" || rename_title(text).is_some()
}

fn plan_suggestions(arg: &str) -> Vec<Suggestion> {
    // the old spelling is read without advertising a second choice
    let arg = if arg == "implement goal" {
        "implement"
    } else {
        arg
    };
    let mut found: Vec<Suggestion> = [
        ("on", "Enter Plan mode; send a prompt to create a draft"),
        ("off", "Leave Plan mode; keep the plan document available"),
        (
            "implement",
            "Implement the saved proposal until independently verified",
        ),
    ]
    .into_iter()
    .filter(|(name, _)| name.starts_with(arg))
    .map(|(name, detail)| {
        Suggestion::new(
            format!("/plan {name}"),
            detail,
            Pick::With(Command::Plan, name.into()),
        )
    })
    .collect();
    // a word that is none of them still runs, and the usage answers it,
    // as the old viewer's did (`144c5067:crates/ev-view/src/session/composing.rs:722`)
    if found.is_empty() {
        found.push(Suggestion::new(
            format!("/plan {arg}"),
            "Use /plan, /plan on, /plan off, or /plan implement",
            Pick::With(Command::Plan, arg.into()),
        ));
    }
    found
}

/// What `/goal` offers: the actions on the goal there is, and setting
/// the words written after it as the goal; always at least one, so that
/// Enter never sends the command as a message.
fn goal_suggestions(arg: &str, stand: Option<Stand>) -> Vec<Suggestion> {
    let actions: &[(&str, &str)] = match stand {
        Some(Stand::Working) => &[
            ("pause", "Pause it after this turn"),
            ("clear", "Clear the goal"),
        ],
        Some(Stand::Paused | Stand::Blocked | Stand::BudgetLimited | Stand::Complete) => &[
            ("resume", "Resume work toward it"),
            ("clear", "Clear the goal"),
        ],
        _ => &[],
    };
    let suggestion = |label: &str, detail: &str, value: String| {
        Suggestion::new(label, detail, Pick::With(Command::Goal, value))
    };
    let mut out: Vec<Suggestion> = ranked(actions.iter(), arg, |(name, _)| name)
        .into_iter()
        .map(|(name, detail)| suggestion(name, detail, (*name).to_string()))
        .collect();
    if let Some(objective) = arg
        .strip_prefix("edit ")
        .map(str::trim)
        .filter(|o| !o.is_empty())
    {
        out.insert(
            0,
            suggestion("Edit the goal", objective, format!("edit {objective}")),
        );
    } else if !arg.is_empty() && !actions.iter().any(|(name, _)| *name == arg) {
        let label = if actions.is_empty() {
            "Set the goal"
        } else {
            "Replace the goal"
        };
        out.push(suggestion(label, arg, arg.to_string()));
    }
    if out.is_empty() {
        out.push(Suggestion::new(
            "Write the objective",
            "The session works toward it, turn after turn, until Jev verifies it",
            Pick::Choose(Command::Goal),
        ));
    }
    out
}

/// Opens the fork composer; an initial prompt is optional.
fn fork_suggestion(arg: &str) -> Suggestion {
    Suggestion::new(
        "Create fork",
        "Continue from the latest recorded message. Files stay shared.",
        if arg.is_empty() {
            Pick::Run(Command::Fork)
        } else {
            Pick::With(Command::Fork, arg.to_string())
        },
    )
}

fn voice_suggestions(arg: &str, choices: VoiceChoices) -> Vec<Suggestion> {
    const END: (&str, &str) = ("off", "End Live Voice");
    let options: &[(&str, &str)] = match choices {
        VoiceChoices::Start => &[("on", "Start talking to this session")],
        VoiceChoices::End => &[END],
        VoiceChoices::Live => &[("mute", "Mute your microphone"), END],
        VoiceChoices::Muted => &[("unmute", "Unmute your microphone"), END],
    };
    ranked(options.iter(), arg, |(name, _)| name)
        .into_iter()
        .map(|(name, detail)| {
            Suggestion::new(
                format!("/voice {name}"),
                *detail,
                Pick::With(Command::Voice, (*name).to_string()),
            )
        })
        .collect()
}

fn commands(typed: &str, choices: &Choices) -> Vec<Suggestion> {
    ranked(COMMANDS.iter(), typed, |(_, name, _)| &name[1..])
        .into_iter()
        .map(|&(command, name, detail)| {
            Suggestion::new(
                name,
                with_values(command, detail, choices),
                if command.takes_choice() {
                    Pick::Choose(command)
                } else {
                    Pick::Run(command)
                },
            )
        })
        .collect()
}

/// A command's line, with the values it takes when they are few enough to
/// read at a glance, such as the efforts.
fn with_values(command: Command, detail: &str, choices: &Choices) -> String {
    let values = match command {
        Command::Effort => choices.efforts,
        Command::Model => {
            let providers = choices.providers();
            let count: usize = providers.iter().map(|p| p.models.len()).sum();
            match count {
                0 => choices.fallback_models(),
                1..=6 => {
                    let labels: Vec<_> = qualified_models(providers).map(|m| m.label()).collect();
                    return format!("{detail}: {}", labels.join(", "));
                }
                n => return format!("{detail}: {n} models, type to filter"),
            }
        }
        _ => return detail.to_string(),
    };
    match values.len() {
        0 => detail.to_string(),
        1..=6 => format!("{detail}: {}", values.join(", ")),
        n => format!("{detail}: {n} models, type to filter"),
    }
}

/// The items whose key starts with `typed`, then those that hold it,
/// each group in list order; case does not matter.
fn ranked<T>(items: impl Iterator<Item = T>, typed: &str, key: impl Fn(&T) -> &str) -> Vec<T> {
    let typed = typed.to_lowercase();
    let (mut first, mut then) = (Vec::new(), Vec::new());
    for item in items {
        let k = key(&item).to_lowercase();
        if k.starts_with(&typed) {
            first.push(item);
        } else if k.contains(&typed) {
            then.push(item);
        }
    }
    first.extend(then);
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(text: &str, goal: Option<Stand>) -> Option<Vec<String>> {
        let efforts = ["low".to_string(), "high".into()];
        let choices = Choices {
            catalog: None,
            provider: "codex",
            efforts: &efforts,
            model: "gpt-5",
            effort: "low",
            goal,
            voice: VoiceChoices::Start,
        };
        suggest(text, &choices).map(|s| s.into_iter().map(|s| s.label).collect())
    }

    #[test]
    fn provider_and_model_identifiers_are_not_decoded_from_labels() {
        let catalog = Models {
            providers: vec![
                Provider {
                    models: vec!["vendor/c:d".into()],
                    ..Default::default()
                },
                Provider {
                    name: "route/a:b".into(),
                    models: vec!["vendor/c:d".into()],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let choices = Choices {
            catalog: Some(&catalog),
            provider: "route/a:b",
            model: "vendor/c:d",
            efforts: &[],
            effort: "",
            goal: None,
            voice: VoiceChoices::Start,
        };
        let heading = suggest("/model", &choices).unwrap();
        assert!(
            heading[0]
                .detail
                .ends_with("codex / vendor/c:d, route/a:b / vendor/c:d")
        );
        assert_eq!(MODEL_CHOICE_BUILDS.with(|n| n.replace(0)), 1);

        let items = suggest("/model vendor", &choices).unwrap();
        assert_eq!(items.len(), 2);
        assert!(!items[0].current && items[1].current);
        assert_eq!(
            items[1].pick,
            Pick::Model {
                provider: "route/a:b".into(),
                model: "vendor/c:d".into()
            }
        );
    }

    #[test]
    fn a_slash_lists_every_command_and_typing_ranks_prefixes_first() {
        assert_eq!(labels("/", None).unwrap().len(), COMMANDS.len());
        // names that start with the text, then names that contain it
        assert_eq!(
            labels("/f", None).unwrap(),
            ["/fold", "/files", "/fork", "/effort", "/unfold"]
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        );
        assert_eq!(labels("/zzz", None).unwrap(), Vec::<String>::new());
        assert_eq!(labels("hello", None), None);
    }

    #[test]
    fn text_after_a_command_that_takes_none_is_not_a_command() {
        assert_eq!(labels("/new later", None), None);
        assert_eq!(labels("/a\nb", None), None);
    }

    #[test]
    fn model_and_effort_list_the_values_and_mark_the_one_in_use() {
        let catalog = Models {
            models: vec!["gpt-5".into(), "o3".into()],
            ..Default::default()
        };
        let choices = Choices {
            catalog: Some(&catalog),
            provider: "codex",
            efforts: &[],
            model: "o3",
            effort: "",
            goal: None,
            voice: VoiceChoices::Start,
        };
        let items = suggest("/model ", &choices).unwrap();
        assert_eq!(items.len(), 2);
        assert!(!items[0].current && items[1].current);
        assert_eq!(items[1].detail, "In use now");
        assert_eq!(items[0].detail, "Use gpt-5 from the next message");
        assert_eq!(
            suggest("/model o", &choices).unwrap()[0].pick,
            Pick::With(Command::Model, "o3".into())
        );
    }

    #[test]
    fn voice_controls_follow_the_attached_room() {
        use VoiceChoices::{End, Live, Muted, Start};
        for (state, expected) in [
            (Start, vec!["/voice on"]),
            (End, vec!["/voice off"]),
            (Live, vec!["/voice mute", "/voice off"]),
            (Muted, vec!["/voice unmute", "/voice off"]),
        ] {
            let items = voice_suggestions("", state);
            assert_eq!(
                items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[test]
    fn goal_offers_only_what_applies_and_never_falls_through() {
        assert_eq!(labels("/goal ", None).unwrap(), ["Write the objective"]);
        assert_eq!(labels("/goal ship it", None).unwrap(), ["Set the goal"]);
        assert_eq!(
            labels("/goal ", Some(Stand::Paused)).unwrap(),
            ["resume", "clear"]
        );
        assert_eq!(
            labels("/goal ", Some(Stand::Working)).unwrap(),
            ["pause", "clear"]
        );
        assert_eq!(
            labels("/goal edit more\nlines", Some(Stand::Working)).unwrap()[0],
            "Edit the goal"
        );
    }

    #[test]
    fn plan_and_fork_suggestions_follow_the_old_ones() {
        assert_eq!(
            labels("/plan ", None).unwrap(),
            ["/plan on", "/plan off", "/plan implement"]
        );
        assert_eq!(
            labels("/plan implement goal", None),
            labels("/plan implement", None)
        );
        assert_eq!(labels("/fork do it\nnow", None).unwrap(), ["Create fork"]);
    }
}
