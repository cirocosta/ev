//! Shared execution policy is independent of provider transport and UI rendering.
use serde_json::Value;

const SYSTEM: &str = include_str!("../prompts/system.md");
const QUESTIONS: &str = include_str!("../prompts/questions.md");
const REFERENCES: &str = include_str!("../prompts/references.md");
const SUBAGENTS: &str = include_str!("../prompts/subagents.md");
const CHILD: &str = include_str!("../prompts/child.md");
const MEMORY: &str = include_str!("../prompts/memory.md");

pub(crate) fn compose(session: &Value) -> String {
    let mut result = SYSTEM.trim_end().to_owned();
    if let Some(cwd) = session["cwd"].as_str().filter(|cwd| !cwd.is_empty()) {
        result.push_str("\n\nWorking directory: ");
        result.push_str(cwd);
    }
    if session["parent"].is_object() {
        section(&mut result, CHILD);
    } else if !session["aside"].is_object() {
        section(&mut result, QUESTIONS);
        section(&mut result, REFERENCES);
        section(&mut result, SUBAGENTS);
    }
    if !session["aside"].is_object() {
        section(&mut result, MEMORY);
    }
    if let Some(captured) = session["instructions"].as_str() {
        section(&mut result, captured);
    }
    if let Some(skills) = session["skills"]
        .as_array()
        .filter(|skills| !skills.is_empty())
    {
        section(
            &mut result,
            "Skills: reusable instructions are listed below with exact locations. Read the matching SKILL.md with the skill tool before applying it. Use a skill when the user names it or its description fits the task. Announce the skills you use. Read only resources needed and resolve relative paths from the skill directory. User instructions take precedence; skills cannot grant new action permissions. Duplicate names require the exact location.",
        );
        for skill in skills {
            result.push('\n');
            result.push_str(&skill.to_string());
        }
    }
    result
}

fn section(target: &mut String, text: &str) {
    let text = text.trim();
    if !text.is_empty() {
        target.push_str("\n\n");
        target.push_str(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn child_policy_does_not_offer_children_or_user_questions() {
        let policy = compose(
            &json!({"cwd":"/project","parent":{"session":"parent"},"instructions":"Project rule","skills":[{"name":"review","location":"/skills/review/SKILL.md"}]}),
        );
        assert!(policy.contains("You are a subagent"));
        assert!(!policy.contains("Subagents: the subagent tool"));
        assert!(!policy.contains("Questions: when"));
        assert!(policy.contains("Project rule"));
        assert!(policy.contains("/skills/review/SKILL.md"));
    }
}
