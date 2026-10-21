//! Fence aliases use the editor's bounded worker engine; colors stay theme-relative.
use crate::file_editor::syntax::{Engine, Language, Outcome, Span};
use std::{
    collections::HashMap,
    sync::{Arc, atomic::AtomicBool},
};

pub(super) type Highlights = HashMap<u64, Vec<Span>>;

pub(super) fn highlight(fence: &str, text: &str) -> Vec<Span> {
    let extension = match fence.to_ascii_lowercase().as_str() {
        "rust" | "rs" => "rs",
        "python" | "py" | "python3" => "py",
        "javascript" | "js" => "js",
        "typescript" | "ts" => "ts",
        "shell" | "shellscript" | "bash" | "zsh" | "sh" => "sh",
        "golang" | "go" => "go",
        "json" => "json",
        "yaml" | "yml" => "yaml",
        "jsx" => "jsx",
        "tsx" => "tsx",
        "markdown" | "md" => "md",
        _ => return Vec::new(),
    };
    let Some(language) = Language::detect(&format!("fence.{extension}"), "") else {
        return Vec::new();
    };
    let Ok(mut engine) =
        Engine::new_with_cancel(text.into(), language, Arc::new(AtomicBool::new(false)))
    else {
        return Vec::new();
    };
    match engine.highlight_outcome(0..text.len()) {
        Outcome::Ready(spans) => spans,
        Outcome::BudgetFallback => Vec::new(),
    }
}
