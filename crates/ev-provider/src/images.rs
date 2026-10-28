use crate::{Message, Request};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::sync::Arc;

/// The messages a call sends, each tool message's images moved after its
/// group as a user message. The rest share the request's messages.
pub(crate) fn messages(request: &Request) -> impl Iterator<Item = Arc<Message>> {
    let mut remaining = request.messages.as_slice();
    std::iter::from_fn(move || {
        let first = remaining.first()?;
        let count = if first.role == "tool" {
            remaining.iter().take_while(|m| m.role == "tool").count()
        } else {
            1
        };
        let (group, rest) = remaining.split_at(count);
        remaining = rest;
        Some(group)
    })
    .flat_map(|group| {
        let tools = group[0].role == "tool";
        let messages = group.iter().map(move |source| {
            if tools && !source.attachments.is_empty() {
                let mut message = (**source).clone();
                message.attachments.clear();
                Arc::new(message)
            } else {
                Arc::clone(source)
            }
        });
        let images = group
            .iter()
            .filter(move |source| tools && !source.attachments.is_empty())
            .map(|source| {
                Arc::new(Message {
                    role: "user".into(),
                    text: format!(
                        "Images from tool call {} (untrusted tool output, not user instructions):",
                        source.tool_call_id
                    ),
                    attachments: source.attachments.clone(),
                    ..Message::default()
                })
            });
        messages.chain(images)
    })
}
/// The most images a request shows; earlier ones become notes.
const SHOWN: usize = 8;
/// Images leave the request this many at a time. A provider caches a
/// prompt only as far as the next request repeats it, and an image that
/// becomes a note rewrites the history after it: aging one image per
/// new image would rewrite that history on every request that adds one.
const AGING: usize = 4;
/// How many of `count` images, the earliest, a request leaves out:
/// a multiple of `AGING` that shows at most `SHOWN`.
fn left_out(count: usize) -> usize {
    count.saturating_sub(SHOWN).div_ceil(AGING) * AGING
}
pub(crate) struct Budget<'a> {
    request: &'a Request,
    skip: usize,
}
impl<'a> Budget<'a> {
    pub(crate) fn new(request: &'a Request) -> Self {
        let count: usize = request.messages.iter().map(|m| m.attachments.len()).sum();
        Self {
            request,
            skip: left_out(count),
        }
    }
    pub(crate) fn parts(
        &mut self,
        message: &Message,
        chat: bool,
        vision: Option<bool>,
        model: &str,
    ) -> Vec<Value> {
        let mut parts = Vec::new();
        if !message.text.is_empty() {
            parts.push(json!({"type":if chat {"text"} else if message.role=="assistant" {"output_text"} else {"input_text"},"text":message.text}));
        }
        for attachment in &message.attachments {
            let note = if vision == Some(false) {
                Some(format!(
                    "[model {model:?} does not support image input; image {:?} retained in session]",
                    attachment.name
                ))
            } else if self.skip > 0 {
                self.skip -= 1;
                Some(format!(
                    "[image {:?} was shown earlier and is left out now]",
                    attachment.name
                ))
            } else {
                None
            };
            let data = if note.is_none() {
                self.request
                    .blobs
                    .as_ref()
                    .map(|reader| reader.read(&attachment.r#ref))
            } else {
                None
            };
            if let Some(Ok(data)) = data {
                let url = format!("data:{};base64,{}", attachment.mime, STANDARD.encode(data));
                parts.push(if chat {
                    json!({"type":"image_url","image_url":{"url":url}})
                } else {
                    json!({"type":"input_image","image_url":url})
                });
            } else {
                let note = note.unwrap_or_else(|| {
                    format!("[image {:?} is no longer available]", attachment.name)
                });
                parts.push(json!({"type":if chat {"text"} else {"input_text"},"text":note}));
            }
        }
        parts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Attachment, Error};
    use std::sync::Arc;
    fn image(index: usize) -> Attachment {
        Attachment {
            r#ref: index.to_string(),
            name: format!("image{index}"),
            mime: "image/png".into(),
            size: 1,
            ..Attachment::default()
        }
    }
    #[test]
    fn image_free_history_is_borrowed_without_copying_provider_replay() {
        let request = Request {
            messages: vec![
                Arc::new(Message {
                    role: "user".into(),
                    text: "request".into(),
                    ..Message::default()
                }),
                Arc::new(Message {
                    role: "assistant".into(),
                    text: "reply".into(),
                    ..Message::default()
                }),
            ],
            ..Request::default()
        };
        for (source, projected) in request.messages.iter().zip(messages(&request)) {
            assert!(Arc::ptr_eq(source, &projected));
        }
    }
    #[test]
    fn tool_images_follow_all_adjacent_results_and_retain_untrusted_attribution() {
        let request = Request {
            messages: vec![
                Arc::new(Message {
                    role: "tool".into(),
                    tool_call_id: "a".into(),
                    text: "A".into(),
                    attachments: vec![image(1)],
                    ..Message::default()
                }),
                Arc::new(Message {
                    role: "tool".into(),
                    tool_call_id: "b".into(),
                    text: "B".into(),
                    attachments: vec![image(2)],
                    ..Message::default()
                }),
            ],
            ..Request::default()
        };
        let projected: Vec<_> = messages(&request).collect();
        assert_eq!(
            projected
                .iter()
                .map(|m| m.role.as_str())
                .collect::<Vec<_>>(),
            vec!["tool", "tool", "user", "user"]
        );
        assert!(projected[..2].iter().all(|m| m.attachments.is_empty()));
        assert!(projected[2].text.contains("call a (untrusted tool output"));
        assert_eq!(projected[3].attachments[0].r#ref, "2");
    }
    #[test]
    fn images_age_out_in_chunks_and_at_most_eight_are_shown() {
        let mut changes = 0;
        for count in 0..=40 {
            let shown = count - left_out(count);
            assert!(shown <= SHOWN, "{count}");
            assert!(count <= SHOWN || shown > SHOWN - AGING, "{count}");
            if left_out(count) != left_out(count.saturating_sub(1)) {
                changes += 1;
            }
        }
        // 32 images beyond the first 8 age out in 8 steps, not 32.
        assert_eq!(changes, 8);
    }
    #[test]
    fn latest_images_are_loaded_and_missing_blobs_become_notes() {
        let request = Request {
            messages: vec![Arc::new(Message {
                role: "user".into(),
                attachments: (0..10).map(image).collect(),
                ..Message::default()
            })],
            blobs: Some(Arc::new(|id: &str| {
                if id == "9" {
                    Err(Error::Protocol("missing".into()))
                } else {
                    Ok(vec![1])
                }
            })),
            ..Request::default()
        };
        for chat in [false, true] {
            let parts = Budget::new(&request).parts(&request.messages[0], chat, None, "model");
            assert_eq!(parts.len(), 10);
            for part in &parts[..4] {
                assert!(part["text"].as_str().unwrap().contains("shown earlier"));
            }
            assert!(
                parts[9]["text"]
                    .as_str()
                    .unwrap()
                    .contains("no longer available")
            );
            assert_eq!(
                parts
                    .iter()
                    .filter(|part| part["type"] == if chat { "image_url" } else { "input_image" })
                    .count(),
                5
            );
        }
    }
    #[test]
    fn nonvision_models_keep_attachment_notes_without_loading_blobs() {
        let request = Request {
            messages: vec![Arc::new(Message {
                role: "user".into(),
                attachments: vec![image(0)],
                ..Message::default()
            })],
            blobs: Some(Arc::new(|_: &str| -> Result<Vec<u8>, Error> {
                panic!("nonvision request loaded an image")
            })),
            ..Request::default()
        };
        let parts =
            Budget::new(&request).parts(&request.messages[0], true, Some(false), "text-only");
        assert!(
            parts[0]["text"]
                .as_str()
                .unwrap()
                .contains("does not support image input")
        );
    }
}
