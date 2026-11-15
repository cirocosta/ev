//! The slash commands of the message box (`docs/ev-view/commands.md`,
//! "Slash commands"): the catalog with the old viewer's wording, from its
//! `commands.rs`. The palette lists it in its Commands scope.

/// Every command, by name, with a line that says what it does.
const COMMANDS: [(&str, &str); 18] = [
    ("/new", "Start a session in this directory"),
    ("/model", "Switch the model from the next message"),
    ("/effort", "Switch the reasoning effort"),
    ("/stop", "Stop the running turn"),
    (
        "/goal",
        "Keep working toward an objective until Jev verifies it",
    ),
    (
        "/plan",
        "Plan before implementing; send a prompt to draft the plan",
    ),
    (
        "/compact",
        "Compact earlier messages to free the model's context",
    ),
    ("/voice", "Talk to this session"),
    ("/fold", "Fold every turn"),
    ("/unfold", "Unfold every turn"),
    ("/timeline", "Show or hide the timeline"),
    ("/changes", "Open Changes in a tab"),
    ("/files", "Browse the workspace files"),
    ("/search", "Search this chat"),
    (
        "/fork",
        "Compose a fork from the last message; optionally add a prompt",
    ),
    ("/rename", "Rename this session"),
    (
        "/archive",
        "Archive this session and remove its managed workspace",
    ),
    ("/help", "List the commands"),
];

/// Every command's name and what it does, in list order.
pub fn catalog() -> impl Iterator<Item = (&'static str, &'static str)> {
    COMMANDS.iter().copied()
}
