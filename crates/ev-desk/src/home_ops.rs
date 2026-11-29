//! What Home asks the machine a session would run on, once per machine:
//! the models and efforts its pickers list (`Hub::models`), the defaults
//! the server starts a session with (`Hub::ask_server_defaults`, which
//! the pickers rest on), and which providers can run a turn
//! (`Hub::provider_settings`): a provider that cannot is listed disabled
//! with the reason instead of offered as if it worked.
//!
//! The answers arrive as mail or in a watched slot, never on the UI
//! thread's time. A new machine drops the picks made for the old one:
//! its models may not exist there.

use std::sync::Arc;

use crate::app::Desk;
use crate::start::Start;
use crate::wiring::Mail;

/// Why a provider cannot run a turn, as its picker row says it.
pub const NOT_SIGNED_IN: &str = "Not signed in";

impl Desk {
    /// Asks Home's machine for its lists when the machine changed.
    pub(crate) fn home_lists(&mut self, start: &mut Start) {
        if start.target == start.lists_for {
            return;
        }
        start.lists_for.clone_from(&start.target);
        start.models = None;
        start.blocked = Arc::from(Vec::new());
        start.credentials_in = false;
        start.staged = crate::chrome::picker::Staged::default();
        let Some(machine) = start.target.clone() else {
            return;
        };
        // the picks last made on this machine, kept across relaunches; the
        // model is checked against the machine's list when it comes
        if let Some(saved) = self
            .restored
            .home
            .as_ref()
            .filter(|s| *s.machine == *machine)
        {
            start.staged = crate::chrome::picker::Staged {
                provider: saved.provider.clone(),
                model: saved.model.clone(),
                effort: saved.effort.clone(),
            };
            start.permission.clone_from(&saved.permission);
        }
        let hub = self.wiring.hub();
        hub.ask_server_defaults(&machine);
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let name = machine.clone();
        hub.models(&machine, move |answer| {
            if let Ok(models) = answer {
                inbox.push(Mail::Models(name, models), &waker);
            }
        });
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let name = machine.clone();
        hub.provider_settings(&machine, move |answer| {
            let answer = answer.map_err(|e| e.message.to_string());
            inbox.push(Mail::Credentials(name, answer), &waker);
        });
    }

    /// A machine's models, for Home when they are its machine's.
    pub(crate) fn home_models(&mut self, machine: &str, models: &Arc<ev_live::Models>) {
        if let Some(start) = &mut self.start
            && start.lists_for.as_deref() == Some(machine)
        {
            start.models = Some(Arc::clone(models));
        }
    }

    /// A machine's providers: those that cannot run a turn, with why. No
    /// answer blocks nothing: the server says so when a session starts.
    pub(crate) fn home_credentials(
        &mut self,
        machine: &str,
        answer: Result<Arc<ev_live::Providers>, String>,
    ) {
        let Some(start) = &mut self.start else {
            return;
        };
        if start.lists_for.as_deref() != Some(machine) {
            return;
        }
        start.credentials_in = true;
        self.again = true;
        let Ok(providers) = answer else {
            return;
        };
        let blocked: Vec<(String, String)> = providers
            .snapshot
            .providers
            .iter()
            .filter_map(|p| {
                if !p.problem.is_empty() {
                    Some((p.id.clone(), p.problem.clone()))
                } else if !p.auth_configured {
                    Some((p.id.clone(), NOT_SIGNED_IN.to_owned()))
                } else {
                    None
                }
            })
            .collect();
        start.blocked = blocked.into();
        self.again = true;
    }
}
