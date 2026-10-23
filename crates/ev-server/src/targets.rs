use std::sync::{Arc, OnceLock};

use ev_client::{Client, Endpoint};
use ev_remote::discovery::{Discovery, Server};
use ev_remote::ssh::WorkerPool;

use crate::{Config, api::ServerError};

/// Resolve only saved profiles and host-discovered machines. Model arguments
/// never become arbitrary network endpoints or SSH command fragments.
pub(crate) struct Targets {
    pub config: Arc<Config>,
    pub name: Arc<OnceLock<String>>,
    pub discovery: Arc<Discovery>,
    pub workers: Arc<OnceLock<WorkerPool>>,
}
impl Targets {
    pub fn local_name(&self) -> &str {
        self.name.get().map_or("", String::as_str)
    }
    pub fn client(&self, machine: &str, identity: &str) -> Result<Option<Client>, ServerError> {
        if machine.is_empty()
            || machine == "local"
            || (!self.local_name().is_empty() && machine.eq_ignore_ascii_case(self.local_name()))
        {
            return Ok(None);
        }
        let profiles =
            ev_client::remotes::Profiles::load(&self.config.state_dir.join("remotes.json"))
                .map_err(client_error)?;
        if let Some(remote) = profiles.remotes.get(machine) {
            return Client::remote(&remote.url, &remote.token, identity)
                .map(Some)
                .map_err(client_error);
        }
        let target = self
            .machines(false)?
            .into_iter()
            .find(|target| target.named(machine))
            .ok_or_else(|| {
                ServerError::not_found(format!(
                    "machine {machine:?} is not reachable; refresh Machines"
                ))
            })?;
        if target.self_ {
            return Ok(None);
        }
        if !target.unix.is_empty() {
            return Ok(Some(Client::new(
                Endpoint::Socket(target.unix.into()),
                identity,
            )));
        }
        if !target.url.is_empty() {
            return Client::remote(&target.url, "", identity)
                .map(Some)
                .map_err(client_error);
        }
        Err(ServerError::new(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "selected machine has no reachable ev server",
        ))
    }
    pub fn machines(&self, refresh: bool) -> Result<Vec<Server>, ServerError> {
        let mut machines = if self.local_name().is_empty() {
            Vec::new()
        } else {
            self.discovery.list(refresh)?
        };
        for machine in machines.iter_mut().filter(|machine| machine.self_) {
            machine.build.clone_from(&self.config.build);
            machine.host = Some(crate::api::host_report());
        }
        if machines.is_empty() {
            machines.push(Server {
                name: "local".into(),
                online: true,
                self_: true,
                build: self.config.build.clone(),
                host: Some(crate::api::host_report()),
                ..Server::default()
            });
        }
        let workers = self
            .workers
            .get_or_init(|| WorkerPool::start(self.config.config_dir.join("settings.json")));
        machines.extend(workers.snapshot());
        Ok(machines)
    }
}
#[allow(clippy::needless_pass_by_value)] // consumed by Result::map_err
fn client_error(error: ev_client::Error) -> ServerError {
    ServerError::new(
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
        error.to_string(),
    )
}
