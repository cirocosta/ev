//! Slash commands of the message box: what `/` and the text after it
//! suggest, as a cheap filter over a short list.

use crate::composer::Stand;
use crate::session::Here;

/// A command the message box runs instead of sending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    New,
    Archive,
    Stop,
    Model,
    Effort,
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
const COMMANDS: [(Command, &str, &str); 18] = [
    (Command::New, "/new", "Start a session in this directory"),
    (
        Command::Model,
        "/model",
        "Switch the model from the next message",
    ),
    (Command::Effort, "/effort", "Switch the reasoning effort"),
    (Command::Stop, "/stop", "Stop the running turn"),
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

impl Command {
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
    /// Explains why the command cannot run, without changing the draft.
    Unavailable,
    /// Runs a command.
    Run(Command),
    /// Writes the command and a space, to show its choices.
    Choose(Command),
    /// Runs a command with one of its choices.
    With(Command, String),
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

/// Whether this server can start goals; discovery never blocks the UI.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GoalSupport {
    #[default]
    Loading,
    Available,
    Unavailable,
    Failed,
}

impl GoalSupport {
    pub fn reason(self) -> Option<&'static str> {
        match self {
            Self::Available => None,
            Self::Loading => Some("Checking whether this server supports goals…"),
            Self::Unavailable => Some(
                "Goals unavailable: on the executing server, enable Decisions in Settings > Defaults with a provider connection that has an API key, then reopen this session",
            ),
            Self::Failed => Some("Could not check goal availability; reopen this session to retry"),
        }
    }
}

/// What a command's choices are, and which is in use.
pub struct Choices<'a> {
    pub models: &'a [String],
    pub efforts: &'a [String],
    pub model: &'a str,
    pub effort: &'a str,
    /// Where the session's goal stands, if it has one.
    pub goal: Option<Stand>,
    pub goals: GoalSupport,
    /// Where the voice stands on the session.
    pub voice: Here,
}

/// The suggestions for the text of the box, best first; `None` when the
/// text is not a command.
pub fn suggest(text: &str, choices: &Choices) -> Option<Vec<Suggestion>> {
    let rest = text.strip_prefix('/')?;
    // fork prompts may span lines and must never fall through as source input.
    if let Some(arg) = after(rest, "fork") {
        return Some(vec![fork_suggestion(arg)]);
    }
    // goal objectives may span lines; they must never fall through as chat.
    if let Some(arg) = after(rest, "goal") {
        return Some(goal_choices(arg, choices));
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
        Command::Model => (choices.models, choices.model),
        _ => (choices.efforts, choices.effort),
    };
    let arg = arg.trim();
    let suggestions = ranked(options.iter().map(String::as_str), arg, |o| o)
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

fn plan_suggestions(arg: &str) -> Vec<Suggestion> {
    // recognize the old spelling without advertising a second implementation choice.
    let arg = if arg == "implement goal" {
        "implement"
    } else {
        arg
    };
    [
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
    .collect()
}

/// Pausing and clearing a recorded goal need no auditor, even when Jev is off.
pub fn goal_cleanup(value: &str, goal: Option<Stand>) -> bool {
    goal.is_some() && matches!(value.trim(), "pause" | "clear")
}

fn goal_choices(arg: &str, choices: &Choices) -> Vec<Suggestion> {
    let Some(reason) = choices.goals.reason() else {
        return goal_suggestions(arg, choices.goal);
    };
    let mut items = vec![unavailable_goal(reason)];
    if choices.goal.is_some() {
        let cleanup = [
            ("pause", "Pause the existing goal"),
            ("clear", "Clear the existing goal"),
        ];
        for (action, detail) in cleanup {
            if action.starts_with(arg) {
                items.insert(
                    0,
                    Suggestion::new(action, detail, Pick::With(Command::Goal, action.into())),
                );
            }
        }
    }
    items
}

/// What `/goal` offers: the actions on the goal there is, and setting
/// the words written after it as the goal; always at least one, so that
/// Enter never sends the command as a message.
fn goal_suggestions(arg: &str, stand: Option<Stand>) -> Vec<Suggestion> {
    let actions: &[(&str, &str)] = match stand {
        Some(Stand::Working | Stand::Auditing) => &[
            ("pause", "Pause it after this turn"),
            ("clear", "Clear the goal"),
        ],
        Some(Stand::Paused) => &[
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

/// Opens the custom composer; an initial prompt is optional and remains editable.
fn fork_suggestion(arg: &str) -> Suggestion {
    Suggestion::new(
        "Compose fork",
        "Open the fork composer; conversation and files stay available",
        if arg.is_empty() {
            Pick::Run(Command::Fork)
        } else {
            Pick::With(Command::Fork, arg.to_string())
        },
    )
}

/// What `/voice` offers: starting it here, or muting and ending it.
fn voice_suggestions(arg: &str, here: Here) -> Vec<Suggestion> {
    let actions: &[(&str, &str)] = match here {
        Here::Off => &[("on", "Start talking to this session")],
        Here::Live => &[("mute", "Mute the microphone"), ("off", "End the voice")],
        Here::Muted => &[
            ("unmute", "Unmute the microphone"),
            ("off", "End the voice"),
        ],
    };
    ranked(actions.iter(), arg, |(name, _)| name)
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

fn unavailable_goal(reason: &str) -> Suggestion {
    Suggestion::new("/goal · unavailable", reason, Pick::Unavailable)
}

fn commands(typed: &str, choices: &Choices) -> Vec<Suggestion> {
    let voice = choices.voice;
    let mut out: Vec<Suggestion> = ranked(COMMANDS.iter(), typed, |(_, name, _)| &name[1..])
        .into_iter()
        .map(|&(command, name, detail)| {
            if command == Command::Goal
                && let Some(reason) = choices.goals.reason()
            {
                if choices.goal.is_none() {
                    return unavailable_goal(reason);
                }
                return Suggestion::new(
                    name,
                    "Pause or clear the existing goal; enable Jev to start or resume goals",
                    Pick::Choose(Command::Goal),
                );
            }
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
        .collect();
    // while the voice is on here, its chip offers what can be done to it.
    if voice != Here::Off
        && let Some(at) = out.iter().position(|s| s.pick == Pick::Run(Command::Voice))
    {
        out.splice(at..=at, voice_suggestions("", voice));
    }
    out
}

/// A command's line, with the values it takes when they are few enough to
/// read at a glance, such as the efforts.
fn with_values(command: Command, detail: &str, choices: &Choices) -> String {
    let values = match command {
        Command::Effort => choices.efforts,
        Command::Model => choices.models,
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
fn ranked<T: Copy>(
    items: impl Iterator<Item = T>,
    typed: &str,
    key: impl Fn(&T) -> &str,
) -> Vec<T> {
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

    fn choices<'a>(models: &'a [String], efforts: &'a [String]) -> Choices<'a> {
        Choices {
            models,
            efforts,
            model: "gpt-5",
            effort: "low",
            goal: None,
            goals: GoalSupport::Available,
            voice: Here::Off,
        }
    }

    fn labels(text: &str) -> Option<Vec<String>> {
        let models = ["gpt-5".to_string(), "gpt-5-mini".into(), "o3".into()];
        let efforts = ["low".to_string(), "high".into()];
        suggest(text, &choices(&models, &efforts)).map(|s| s.into_iter().map(|s| s.label).collect())
    }

    /// A session keeps the permission mode it started with, read-only
    /// included, so the box offers nothing that would change it.
    #[test]
    fn no_command_changes_the_permission_mode() {
        for (name, detail) in catalog() {
            let text = format!("{name} {detail}").to_lowercase();
            assert!(!text.contains("permission"), "{name}");
            assert!(!text.contains("read-only"), "{name}");
            assert!(!text.contains("full-access"), "{name}");
        }
        for typed in ["/permissions", "/permissions full-access", "/read-only"] {
            assert!(
                labels(typed).is_none_or(|labels| labels.is_empty()),
                "{typed}"
            );
        }
    }

    #[test]
    fn planning_suggestions_route_entry_and_explicit_modes() {
        let choices = choices(&[], &[]);
        let entry = suggest("/plan", &choices).unwrap();
        assert_eq!(entry[0].pick, Pick::Run(Command::Plan));
        let modes = suggest("/plan ", &choices).unwrap();
        assert_eq!(
            modes.iter().map(|s| s.pick.clone()).collect::<Vec<_>>(),
            [
                Pick::With(Command::Plan, "on".into()),
                Pick::With(Command::Plan, "off".into()),
                Pick::With(Command::Plan, "implement".into()),
            ]
        );
        assert_eq!(
            suggest("/plan off", &choices).unwrap()[0].pick,
            Pick::With(Command::Plan, "off".into())
        );
        assert_eq!(
            suggest("/plan implement goal", &choices),
            suggest("/plan implement", &choices)
        );
        assert_eq!(suggest("/plan invalid", &choices).unwrap(), []);
    }

    #[test]
    fn a_slash_lists_every_command() {
        assert_eq!(labels("/").unwrap().len(), COMMANDS.len());
        assert_eq!(labels("hello"), None);
        assert_eq!(labels(" /new"), None, "only at the start of the box");
        assert_eq!(labels("/new\nmore"), None);
    }

    #[test]
    fn fork_opens_a_composer_with_an_optional_multiline_prompt() {
        for prompt in ["why the cache?", "why?\nExplain the tradeoff."] {
            let suggestions = suggest(&format!("/fork {prompt}"), &choices(&[], &[])).unwrap();
            assert_eq!(
                suggestions[0].pick,
                Pick::With(Command::Fork, prompt.into())
            );
        }
        let empty = suggest("/fork ", &choices(&[], &[])).unwrap();
        assert_eq!(empty[0].pick, Pick::Run(Command::Fork));
    }

    #[test]
    fn effort_and_model_list_their_values() {
        let models = ["gpt-6".to_string(), "gpt-6-luna".to_string()];
        let efforts = ["low".to_string(), "high".to_string()];
        let suggestions = suggest("/eff", &choices(&models, &efforts)).unwrap();
        assert_eq!(
            suggestions[0].detail,
            "Switch the reasoning effort: low, high"
        );
        let suggestions = suggest("/mod", &choices(&models, &efforts)).unwrap();
        assert!(suggestions[0].detail.ends_with(": gpt-6, gpt-6-luna"));
    }

    #[test]
    fn prefixes_come_before_substrings() {
        assert_eq!(
            labels("/fo").unwrap(),
            ["/fold", "/fork", "/effort", "/unfold"]
        );
        assert_eq!(labels("/fold").unwrap(), ["/fold", "/unfold"]);
        assert_eq!(labels("/old").unwrap(), ["/fold", "/unfold"]);
        assert_eq!(
            labels("/e").unwrap(),
            [
                "/effort",
                "/new",
                "/model",
                "/voice",
                "/timeline",
                "/changes",
                "/files",
                "/search",
                "/rename",
                "/archive",
                "/help"
            ]
        );
        assert_eq!(labels("/MO").unwrap(), ["/model"]);
        assert_eq!(labels("/xyz").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn a_command_with_a_space_lists_its_choices() {
        assert_eq!(labels("/model ").unwrap(), ["gpt-5", "gpt-5-mini", "o3"]);
        assert_eq!(labels("/model mini").unwrap(), ["gpt-5-mini"]);
        assert_eq!(labels("/effort h").unwrap(), ["high"]);
        assert_eq!(labels("/new now"), None, "no choices to make");
        assert_eq!(labels("/nope x"), None);
        let models = ["gpt-5".to_string()];
        let s = suggest("/model g", &choices(&models, &[])).unwrap();
        assert_eq!(s[0].pick, Pick::With(Command::Model, "gpt-5".into()));
        assert!(s[0].current);
    }

    #[test]
    fn unavailable_goals_explain_why_without_offering_to_run() {
        for support in [
            GoalSupport::Loading,
            GoalSupport::Unavailable,
            GoalSupport::Failed,
        ] {
            let choices = Choices {
                goals: support,
                ..choices(&[], &[])
            };
            for text in [
                "/",
                "/go",
                "/goal",
                "/goal ",
                "/goal Ship it",
                "/goal\nShip it",
            ] {
                let items = suggest(text, &choices).unwrap();
                let hint = items.iter().find(|s| s.pick == Pick::Unavailable).unwrap();
                assert_eq!(hint.detail, support.reason().unwrap());
            }
        }
    }

    #[test]
    fn existing_goals_can_be_paused_or_cleared_without_an_auditor() {
        let choices = Choices {
            goals: GoalSupport::Unavailable,
            goal: Some(Stand::Paused),
            ..choices(&[], &[])
        };
        for action in ["pause", "clear"] {
            let items = suggest(&format!("/goal {action}"), &choices).unwrap();
            assert_eq!(items[0].pick, Pick::With(Command::Goal, action.into()));
        }
        assert_eq!(
            suggest("/goal new objective", &choices).unwrap()[0].pick,
            Pick::Unavailable
        );
        assert_eq!(
            suggest("/goal resume", &choices).unwrap()[0].pick,
            Pick::Unavailable
        );
    }

    #[test]
    fn multiline_goals_remain_commands() {
        for text in ["/goal Ship it\nwith tests", "/goal\nShip it"] {
            let items = suggest(text, &choices(&[], &[])).expect("goal, not a chat message");
            assert!(matches!(&items[0].pick, Pick::With(Command::Goal, _)));
        }
    }

    #[test]
    fn goals_set_and_act_from_the_box() {
        let none = choices(&[], &[]);
        let s = suggest("/goal ", &none).unwrap();
        assert_eq!(
            s[0].pick,
            Pick::Choose(Command::Goal),
            "a hint, never a send"
        );
        let s = suggest("/goal Add the parser", &none).unwrap();
        assert_eq!(
            s[0].pick,
            Pick::With(Command::Goal, "Add the parser".into())
        );
        let paused = Choices {
            goal: Some(Stand::Paused),
            ..choices(&[], &[])
        };
        let s = suggest("/goal re", &paused).unwrap();
        assert_eq!(s[0].pick, Pick::With(Command::Goal, "resume".into()));
        let s = suggest("/goal edit Ship it", &paused).unwrap();
        assert_eq!(s[0].pick, Pick::With(Command::Goal, "edit Ship it".into()));
    }

    #[test]
    fn voice_starts_or_offers_its_controls() {
        let off = choices(&[], &[]);
        let s = suggest("/voi", &off).unwrap();
        assert_eq!(s[0].pick, Pick::Run(Command::Voice));
        let live = Choices {
            voice: Here::Live,
            ..choices(&[], &[])
        };
        let s = suggest("/voi", &live).unwrap();
        let labels: Vec<_> = s.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(labels, ["/voice mute", "/voice off"]);
        let s = suggest("/voice of", &live).unwrap();
        assert_eq!(s[0].pick, Pick::With(Command::Voice, "off".into()));
        let muted = Choices {
            voice: Here::Muted,
            ..choices(&[], &[])
        };
        assert_eq!(
            suggest("/voice ", &muted).unwrap()[0].label,
            "/voice unmute"
        );
        assert_eq!(suggest("/voice ", &off).unwrap()[0].label, "/voice on");
    }

    #[test]
    fn picks_say_what_runs() {
        let s = suggest("/mod", &choices(&[], &[])).unwrap();
        assert_eq!(s[0].pick, Pick::Choose(Command::Model));
        let s = suggest("/arc", &choices(&[], &[])).unwrap();
        assert_eq!(s[0].pick, Pick::Run(Command::Archive));
    }
}
