//! Compact presentation of yielded processes, independent of the tool call that returned them.
use std::collections::{BTreeSet, HashSet};

use ev_protocol::{ShellEnd, ShellPhase};
use unicode_width::UnicodeWidthStr as _;

use super::{Ui, compact, feed, output::Source};
use crate::Result;

#[derive(Default)]
pub(super) struct Shells {
    active: BTreeSet<String>,
    yielded: HashSet<String>,
}

impl Shells {
    pub fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    pub fn label(&self, width: usize) -> String {
        let count = self.active.len();
        let word = if count == 1 { "shell" } else { "shells" };
        let short = format!("{count} {word}");
        let ids = self
            .active
            .iter()
            .take(2)
            .map(String::as_str)
            .collect::<Vec<_>>();
        let more = if count > ids.len() { ", …" } else { "" };
        let full = format!("{short}: {}{more}", ids.join(", "));
        if full.width() <= width { full } else { short }
    }
}

impl Ui<'_> {
    pub(super) fn background_lifecycle(&mut self, event: &ev_protocol::Event) -> Result<()> {
        let Some(life) = event.shell_lifecycle.as_ref().filter(|_| event.persisted()) else {
            return Ok(());
        };
        if matches!(
            life.phase,
            ShellPhase::Exited { .. } | ShellPhase::TrackingLost { .. }
        ) && self.background_shells.active.remove(&life.id)
            && let Some(process) = self.state.shell_processes.get(&life.id)
        {
            let row = compact::shell_end(process, usize::from(self.columns()));
            self.emit(row)?;
        }
        Ok(())
    }

    pub(super) fn render_tool_result(
        &mut self,
        parent: &str,
        result: &mut compact::Outcome<'_>,
        width: usize,
        human_shell: bool,
    ) -> String {
        result.lookup = self
            .recent_output
            .record(&self.tools, parent, result, &self.state);
        let mut already_ended = None;
        if self.tty
            && self.compact
            && !human_shell
            && let Some(id) = result.lookup
            && let Some(process) = self.state.shell_processes.get(id)
        {
            match self.tools.shell_source(parent, result.id) {
                Some(Source::Run)
                    if process.call_id == result.id
                        && result
                            .facts
                            .and_then(|facts| facts.shell.as_ref())
                            .is_some_and(|facts| facts.background)
                        && result
                            .shell_value()
                            .is_some_and(|value| value["running"] == true) =>
                {
                    self.background_shells.yielded.insert(id.to_owned());
                    if process.end.is_none() {
                        self.background_shells.active.insert(id.to_owned());
                    } else {
                        // An exit can be recorded before the result of the initial yield.
                        already_ended = Some(compact::shell_end(process, width));
                    }
                }
                Some(Source::Poll(_)) if self.background_shells.yielded.contains(id) => {
                    result.background_poll = Some(compact::BackgroundPoll {
                        exit_code: match process.end {
                            Some(ShellEnd::Exited { exit_code, .. }) => Some(exit_code),
                            _ => None,
                        },
                    });
                }
                _ => {}
            }
        }
        let row = self.tools.finish_from(parent, result, width, human_shell);
        if let Some(mut end) = already_ended {
            if let Some(output) = result
                .shell_value()
                .and_then(|value| feed::compact_shell_preview(value, width, result.lookup))
            {
                end.push('\n');
                end.push_str(&feed::output(&output, false));
            }
            end
        } else {
            row
        }
    }
}
