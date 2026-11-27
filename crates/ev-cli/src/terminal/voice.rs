//! Voice is a local-machine observation; approvals remain typed.
use ev_client::{VoiceFrame, VoiceState};

#[derive(Default)]
pub(super) struct View {
    pub state: VoiceState,
    pub partial: String,
}
impl View {
    pub fn here(&self, session: &str) -> bool {
        self.state.session == session && self.state.attached()
    }
    pub fn status(&self, session: &str, passive: bool) -> String {
        if self.here(session) {
            format!(
                "voice {}{}",
                self.state.status,
                if self.state.machine.is_empty() {
                    String::new()
                } else {
                    format!(" on {}", self.state.machine)
                }
            )
        } else if self.state.status == "error" {
            format!("voice stopped: {}", self.state.error)
        } else if self.state.attached() {
            let hint = if passive {
                ""
            } else {
                "; /voice moves it here"
            };
            format!("voice talks to session {}{hint}", self.state.session)
        } else if passive {
            "voice off".into()
        } else {
            "voice off; /voice starts it on this session".into()
        }
    }
    pub fn apply(&mut self, frame: VoiceFrame, session: &str, passive: bool) -> Option<String> {
        match frame {
            VoiceFrame::State(state) => {
                let changed =
                    self.state.status != state.status || self.state.session != state.session;
                let relevant = self.state.session == session || state.session == session;
                self.state = state;
                if !self.state.attached() {
                    self.partial.clear();
                }
                (changed && relevant).then(|| self.status(session, passive))
            }
            VoiceFrame::Line(line) => {
                self.partial = if line.done {
                    String::new()
                } else {
                    format!(
                        "{}: {}",
                        if line.role == "assistant" {
                            "voice"
                        } else {
                            "you"
                        },
                        line.text
                    )
                };
                None
            }
            VoiceFrame::Level { .. } | VoiceFrame::Request(_) => None,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn moved_voice_is_not_shown_as_attached_to_the_old_session() {
        let mut view = View::default();
        let state = VoiceState {
            status: "live".into(),
            session: "other".into(),
            ..VoiceState::default()
        };
        view.apply(VoiceFrame::State(state), "here", false);
        assert!(!view.here("here"));
        assert!(view.status("here", false).contains("other"));
    }
}
