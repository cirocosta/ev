//! Local editor handoff. Neither opening nor closing the editor submits a draft.
use std::io::{self, IsTerminal as _, Read as _, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::process::Command;
use std::time::Duration;

use super::{Raw, Reader, Ui, event};
use crate::Result;

impl Ui<'_> {
    pub(super) fn edit_in_terminal(
        &mut self,
        reader: &mut Option<Reader>,
        raw: &mut Option<Raw>,
    ) -> Result<()> {
        if !self.tty || !io::stdin().is_terminal() {
            return self.print("ev: Ctrl-G needs a local terminal; draft kept");
        }
        // A stopped reader alone does not clear crossterm's buffered typeahead.
        drop(reader.take());
        self.painted_prompt.picker_cancelled();
        let edited = (|| {
            discard_typeahead()?;
            {
                let mut out = self.output.lock();
                self.erase_composer(&mut out, usize::from(self.columns()))?;
                out.flush()?;
            }
            drop(raw.take());
            edit(&self.draft)
        })();
        if raw.is_none() {
            *raw = Some(Raw::enter()?);
        }
        match edited {
            Ok(text) if text != *self.draft => {
                let target = self.draft.goal_target.take();
                let attachments = std::mem::take(&mut self.draft.attachments);
                self.draft.set(&text);
                self.draft.goal_target = target;
                self.draft.attachments = attachments;
                self.planning_send = None;
            }
            Ok(_) => {}
            Err(error) => self.print(&format!("ev: {error}; draft kept"))?,
        }
        discard_typeahead()?;
        self.redraw()?;
        *reader = Some(Reader::start(
            self.sender.clone(),
            self.painted_prompt.token.clone(),
        ));
        Ok(())
    }
}

fn discard_typeahead() -> io::Result<()> {
    // The positive timeout also reaches crossterm's Unix parser buffer.
    while event::poll(Duration::from_millis(2))? {
        let _ = event::read()?;
    }
    Ok(())
}

fn edit(draft: &str) -> io::Result<String> {
    let editor = ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "vi".into());
    let words = shlex::split(&editor)
        .filter(|words| !words.is_empty())
        .ok_or_else(|| io::Error::other("invalid VISUAL or EDITOR command"))?;
    // An editor can replace the inode when saving. Keep the pathname private.
    let directory = tempfile::Builder::new().prefix("ev-draft-").tempdir()?;
    let path = directory.path().join("draft.md");
    std::fs::write(&path, draft)?;
    let status = Command::new(&words[0])
        .args(&words[1..])
        .arg(&path)
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!("editor {status}")));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(
            "editor did not leave a regular draft file",
        ));
    }
    let mut text = String::new();
    file.take((ev_protocol::MAX_INPUT_TEXT + 1) as u64)
        .read_to_string(&mut text)?;
    if text.len() > ev_protocol::MAX_INPUT_TEXT {
        return Err(io::Error::other("editor draft exceeds 1 MB"));
    }
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}
