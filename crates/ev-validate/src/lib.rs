//! The same closed visual fences accepted by ev-view, validated without a window.

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;
pub const MAX_REQUEST: usize = 4 * 1024 * 1024;
const MAX_BLOCKS: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u32,
    pub markdown: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Response {
    pub version: u32,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Block {
    pub index: usize,
    pub language: String,
    pub source: String,
    pub error: String,
}

/// Containers retain quote/list prefixes in the parser's source range.
pub fn fence_closed(block: &str) -> bool {
    let mut lines = block
        .lines()
        .map(|line| {
            line.trim_start_matches(|c: char| c == '>' || c.is_whitespace())
                .trim_end()
        })
        .filter(|line| !line.is_empty());
    let Some(open) = lines.next() else {
        return false;
    };
    let Some(mark) = open.chars().next().filter(|c| matches!(c, '`' | '~')) else {
        return true;
    };
    let width = open.chars().take_while(|&c| c == mark).count();
    lines
        .next_back()
        .is_some_and(|last| last.len() >= width && last.chars().all(|c| c == mark))
}

/// Infrastructure limits reject the request instead of blaming diagram content.
pub fn check(request: &Request) -> Result<Response, String> {
    if request.version != VERSION {
        return Err("visual validator protocol mismatch".into());
    }
    let blocks = closed_fences(&request.markdown)?
        .into_iter()
        .enumerate()
        .map(|(index, fence)| Block {
            index: index + 1,
            error: validate(&fence.language, &fence.source),
            language: fence.language,
            source: fence.source,
        })
        .collect();
    Ok(Response {
        version: VERSION,
        blocks,
    })
}

pub struct Fence {
    pub language: String,
    pub source: String,
    /// The opening marker's byte offset in the original Markdown.
    pub offset: usize,
}

/// Extracts closed visual fences in validator order without validating their contents.
pub fn closed_fences(markdown: &str) -> Result<Vec<Fence>, String> {
    if markdown.len() > MAX_REQUEST {
        return Err("visual validation request exceeds 4 MiB".into());
    }
    let mut blocks = Vec::new();
    let mut current: Option<(&str, String)> = None;
    for (event, range) in Parser::new_ext(
        markdown,
        Options::ENABLE_STRIKETHROUGH.union(Options::ENABLE_TABLES),
    )
    .into_offset_iter()
    {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                let token = info.split_whitespace().next().unwrap_or("");
                current = ["mermaid", "svg"]
                    .into_iter()
                    .find(|language| token.eq_ignore_ascii_case(language))
                    .map(|language| (language, String::new()));
            }
            Event::Text(text) => {
                if let Some((_, source)) = &mut current {
                    source.push_str(&text);
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((language, source)) = current
                    .take()
                    .filter(|_| fence_closed(&markdown[range.clone()]))
                {
                    if blocks.len() == MAX_BLOCKS {
                        return Err("visual validation request exceeds 64 diagrams".into());
                    }
                    let source = source.strip_suffix('\n').unwrap_or(&source).to_owned();
                    blocks.push(Fence {
                        language: language.to_owned(),
                        source,
                        offset: range.start,
                    });
                }
            }
            _ => {}
        }
    }
    Ok(blocks)
}

fn validate(language: &str, source: &str) -> String {
    let result = if language == "mermaid" {
        ev_mermaid::parse(source).map(|_| ()).map_err(|error| match error {
            ev_mermaid::Error::Unsupported(kind) => format!("{kind} diagrams are not supported. Use flowchart, sequenceDiagram, stateDiagram, erDiagram, classDiagram, eventmodeling, gantt, or swimlane-beta."),
            other => other.to_string(),
        })
    } else {
        ev_visuals::validate(source)
    };
    let mut diagnostic = result.err().unwrap_or_default();
    diagnostic.truncate(diagnostic.floor_char_boundary(4096));
    diagnostic
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocks(markdown: &str) -> Vec<Block> {
        check(&Request {
            version: VERSION,
            markdown: markdown.into(),
        })
        .unwrap()
        .blocks
    }

    #[test]
    fn closed_fences_match_viewer_rules() {
        for fence in ["```svg", "```SVG", "~~~sVg", "```svg title"] {
            let close = if fence.starts_with('~') { "~~~" } else { "```" };
            let markdown = format!(
                "{fence}\n<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\"/>\n{close}\n"
            );
            let result = blocks(&markdown);
            assert_eq!(result.len(), 1, "{markdown}");
            assert_eq!(result[0].language, "svg");
            assert!(result[0].error.is_empty(), "{}", result[0].error);
        }
        for markdown in [
            "```svg\n<svg/>",
            "````svg\n<svg/>\n```",
            "~~~svg\n<svg/>\n```",
            "```svg+xml\n<svg/>\n```",
        ] {
            assert!(blocks(markdown).is_empty(), "{markdown}");
        }
    }

    #[test]
    fn nested_fences_and_language_tokens_are_preserved() {
        let result = blocks(
            "> ```MERMAID title\n> flowchart LR\n> A --> B\n> ```\n\n- image:\n\n  ~~~svg\n  <svg/>\n  ~~~\n",
        );
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].index, 1);
        assert_eq!(result[0].language, "mermaid");
        assert_eq!(result[0].source, "flowchart LR\nA --> B");
        assert_eq!(result[0].error, "");
        assert_eq!(result[1].index, 2);
        assert_eq!(result[1].source, "<svg/>");
    }

    #[test]
    fn invalid_diagrams_return_actionable_content_errors() {
        let result = blocks(
            "```mermaid\npie\n title Example\n```\n\n```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\"><script/></svg>\n```\n",
        );
        assert!(result[0].error.contains("Use flowchart"));
        assert_ne!(result[1].error, "");
    }

    #[test]
    fn protocol_and_request_limits_are_not_content_errors() {
        assert!(
            check(&Request {
                version: 99,
                markdown: String::new()
            })
            .is_err()
        );
        assert!(
            check(&Request {
                version: VERSION,
                markdown: "x".repeat(MAX_REQUEST + 1)
            })
            .is_err()
        );
        assert!(
            check(&Request {
                version: VERSION,
                markdown: "```mermaid\nflowchart LR\nA --> B\n```\n".repeat(65)
            })
            .is_err()
        );
    }

    #[test]
    fn unicode_diagnostics_fit_the_go_protocol_byte_limit() {
        let source = format!(
            "<svg xmlns='http://www.w3.org/2000/svg'><{}/></svg>",
            "界".repeat(2000)
        );
        let response = check(&Request {
            version: VERSION,
            markdown: format!("```svg\n{source}\n```"),
        })
        .unwrap();
        let wire = serde_json::to_vec(&response).unwrap();
        let decoded: Response = serde_json::from_slice(&wire).unwrap();
        assert_eq!(decoded.blocks.len(), 1);
        let diagnostic = &decoded.blocks[0].error;
        assert_ne!(diagnostic, "");
        assert!(
            diagnostic.len() <= 4096,
            "diagnostic has {} bytes",
            diagnostic.len()
        );
    }
}
