//! Fence aliases use the editor's bounded worker engine; colors stay theme-relative.
use crate::file_editor::syntax::{Engine, Language, Outcome, Span};
use std::{
    collections::HashMap,
    sync::{Arc, atomic::AtomicBool},
};

pub(super) type Highlights = HashMap<u64, Vec<Span>>;

pub(super) fn highlight(fence: &str, text: &str) -> Vec<Span> {
    let Some(path) = fence_path(fence) else {
        return Vec::new();
    };
    let Some(language) = Language::detect(path, "") else {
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

fn fence_path(fence: &str) -> Option<&'static str> {
    const ALIASES: &[(&str, &str)] = &[
        ("rust", "fence.rs"),
        ("rs", "fence.rs"),
        ("python", "fence.py"),
        ("py", "fence.py"),
        ("python3", "fence.py"),
        ("javascript", "fence.js"),
        ("js", "fence.js"),
        ("typescript", "fence.ts"),
        ("ts", "fence.ts"),
        ("shell", "fence.sh"),
        ("shellscript", "fence.sh"),
        ("bash", "fence.sh"),
        ("zsh", "fence.sh"),
        ("sh", "fence.sh"),
        ("golang", "fence.go"),
        ("go", "fence.go"),
        ("json", "fence.json"),
        ("yaml", "fence.yaml"),
        ("yml", "fence.yaml"),
        ("jsx", "fence.jsx"),
        ("tsx", "fence.tsx"),
        ("markdown", "fence.md"),
        ("md", "fence.md"),
    ];
    ALIASES
        .iter()
        .find_map(|&(alias, path)| fence.eq_ignore_ascii_case(alias).then_some(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_keep_detector_policy_and_ascii_case_rules() {
        for (aliases, extension) in [
            (&["rust", "rs"][..], "rs"),
            (&["python", "py", "python3"][..], "py"),
            (&["javascript", "js"][..], "js"),
            (&["typescript", "ts"][..], "ts"),
            (&["shell", "shellscript", "bash", "zsh", "sh"][..], "sh"),
            (&["golang", "go"][..], "go"),
            (&["json"][..], "json"),
            (&["yaml", "yml"][..], "yaml"),
            (&["jsx"][..], "jsx"),
            (&["tsx"][..], "tsx"),
            (&["markdown", "md"][..], "md"),
        ] {
            let expected = Language::detect(&format!("fence.{extension}"), "");
            for alias in aliases {
                for fence in [alias.to_string(), alias.to_ascii_uppercase()] {
                    let actual = fence_path(&fence).and_then(|path| Language::detect(path, ""));
                    assert_eq!(actual, expected, "{fence}");
                }
            }
        }
        for fence in ["", "unknown", "json ", "fence.json", "jSÖn", "ＲＵＳＴ"] {
            assert_eq!(fence_path(fence), None, "{fence}");
        }
    }
}
