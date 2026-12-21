//! Questions about a followed session that its rows cannot answer
//! without carrying the answer in every snapshot: the text of a shell
//! surface.
//!
//! Contract: a query runs inside the session's follow task, on the
//! runtime, against the folder's transcript, and hands its answer to a
//! callback that also runs on the runtime. The caller never waits and
//! never holds the transcript. The answer is a copy: it is as old as the
//! moment the follow task ran the query, and it changes nothing.
//! A session that is not open, a row that is not of the kind asked for,
//! and a follow that ended all answer with an error, never silently.

use crate::request::RequestError;

/// A command and its output as text, for the clipboard.
#[derive(Clone, Debug, PartialEq)]
pub struct ShellTranscript {
    /// The call's whole command; empty for a call that has none.
    pub command: String,
    /// What **Copy transcript** copies: `$ ` and the command, then the
    /// recorded output of every observation of the process the call
    /// started, in order. An observation cut by the server shows as
    /// `[Output gap: this observation was truncated]` before its text, and
    /// one whose output is not recorded as `[Output unavailable; inspect
    /// the original observation]`. The output is whole, not the 16 KiB
    /// tail the surface keeps. A call that started no process has no
    /// observations: the transcript is the command and the call's result
    /// text.
    pub transcript: String,
    /// What **Copy original result** copies: the call's own result text,
    /// as the server recorded it. `None` while the call has no result.
    pub result: Option<String>,
    /// The call's arguments as pretty JSON, what **Copy original
    /// arguments** copies.
    pub arguments: String,
}

/// The transcript of the shell call at `(entry, item)`.
pub(crate) fn shell_transcript(
    transcript: &ev_protocol::Transcript,
    at: (usize, usize),
) -> Result<ShellTranscript, RequestError> {
    let tool = transcript
        .tool(at.0, at.1)
        .ok_or_else(|| RequestError::new("that row is not a call"))?;
    let command = tool
        .call
        .arguments
        .get("command")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let mut text = format!("$ {command}\n");
    // the process this call belongs to: the call that started it, or a
    // later report on it, shows the whole process.
    let process = transcript.shells.process(at);
    if let Some(process) = process {
        for observation in &process.observations {
            if observation.truncated {
                text.push_str("\n[Output gap: this observation was truncated]\n");
            }
            if let Some(output) = &observation.output {
                text.push_str(output);
            } else {
                text.push_str("\n[Output unavailable; inspect the original observation]\n");
            }
        }
    } else if let Some(result) = &tool.result {
        text.push_str(&result.text);
    }
    Ok(ShellTranscript {
        command,
        transcript: text,
        result: tool.result.as_ref().map(|r| r.text.clone()),
        arguments: serde_json::to_string_pretty(&tool.call.arguments).unwrap_or_default(),
    })
}
