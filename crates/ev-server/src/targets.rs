use std::sync::{Arc, OnceLock};
use std::time::Duration;

use ev_client::{Client, Endpoint};
use ev_remote::discovery::{Discovery, Resolution, ResolveDnsError, Server};
use ev_remote::ssh::WorkerPool;

use crate::{Config, error::ServerError};

pub(crate) const DISCOVERY_BUSY: &str = "discovery_busy";

/// Resolve only saved profiles and host-discovered machines. Model arguments
/// never become arbitrary network endpoints or SSH command fragments.
pub(crate) struct Targets {
    pub config: Arc<Config>,
    pub name: Arc<OnceLock<String>>,
    pub hostname: String,
    pub discovery: Arc<Discovery>,
    pub workers: Arc<OnceLock<WorkerPool>>,
    pub host: OnceLock<Arc<dyn Fn() -> serde_json::Value + Send + Sync>>,
    pub presence: crate::notifications::Presence,
}
impl Targets {
    pub fn local_name(&self) -> &str {
        self.name.get().map_or("", String::as_str)
    }
    pub fn origin_name(&self) -> &str {
        let advertised = self.local_name();
        if advertised.is_empty() {
            &self.hostname
        } else {
            advertised
        }
    }
    pub fn client(&self, machine: &str, identity: &str) -> Result<Option<Client>, ServerError> {
        if machine.is_empty()
            || machine == "local"
            || (!self.origin_name().is_empty() && machine.eq_ignore_ascii_case(self.origin_name()))
        {
            return Ok(None);
        }
        let profiles =
            ev_client::remotes::Profiles::load(&self.config.state_dir.join("remotes.json"))
                .map_err(client_error)?;
        if let Some(remote) = profiles.remotes.get(machine) {
            // saved profiles bypass discovery, so check the authenticated
            // endpoint here before sending any session or volume data.
            let client =
                Client::remote(&remote.url, &remote.token, identity).map_err(client_error)?;
            let info = client
                .request_json_with_timeout("GET", "/v1/info", None, Duration::from_secs(3))
                .map_err(|error| unverified(machine, &error))?;
            ev_remote::discovery::check_api(&info)
                .map_err(|error| ev_remote::Error(format!("{machine}: {error}")))?;
            return Ok(Some(client));
        }
        let resolution = if self.local_name().is_empty() {
            Resolution::Snapshot(0, Vec::new())
        } else {
            self.discovery
                .resolve_dns(machine)
                .map_err(|error| match error {
                    ResolveDnsError::Busy => ServerError::new(
                        axum::http::StatusCode::SERVICE_UNAVAILABLE,
                        DISCOVERY_BUSY,
                        "target discovery is busy; retry later",
                    ),
                    ResolveDnsError::Unavailable(error) => error.into(),
                })?
        };
        let target = match resolution {
            Resolution::Scoped(target) => target,
            Resolution::Snapshot(generation, machines) => self
                .with_workers(generation, machines)?
                .into_iter()
                .find(|target| target.named(machine))
                .ok_or_else(|| {
                    // the CLI and the viewer both show this, so it names no client's action.
                    ServerError::not_found(format!("machine {machine:?} is not reachable"))
                })?,
        };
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
            if target.diagnostic.is_empty() {
                "selected machine has no reachable ev server".into()
            } else {
                format!("{}: {}", target.name, target.diagnostic)
            },
        ))
    }
    pub(crate) fn subagent_client(&self, machine: &str) -> ev_session::Result<Client> {
        self.client(machine, "ev-subagent")
            .map_err(|error| {
                let code = if error.status == axum::http::StatusCode::FORBIDDEN {
                    ev_session::ErrorCode::Forbidden
                } else {
                    ev_session::ErrorCode::Unavailable
                };
                let mut session_error = ev_session::SessionError::new(code, error.to_string());
                if error.code == DISCOVERY_BUSY {
                    session_error.reason = Some(DISCOVERY_BUSY);
                }
                session_error
            })?
            .ok_or_else(|| {
                ev_session::SessionError::invalid("remote child target resolves to this machine")
            })
    }
    /// The machines, each with what a listing shows of it.
    pub fn machines(&self, refresh: bool) -> Result<Vec<Server>, ServerError> {
        let mut machines = self.reachable(refresh)?;
        for machine in machines.iter_mut().filter(|machine| machine.self_) {
            machine.build.clone_from(&self.config.build);
            machine.host = Some(
                self.host
                    .get()
                    .map_or_else(|| serde_json::json!({}), |host| host()),
            );
        }
        Ok(machines)
    }
    /// The machines by name and address alone. Resolving one, as each
    /// operation on a remote child does, needs no report of this host,
    /// which visits every loaded session.
    fn reachable(&self, refresh: bool) -> Result<Vec<Server>, ServerError> {
        let (generation, machines) = if self.local_name().is_empty() {
            (0, Vec::new())
        } else {
            self.discovery.snapshot(refresh)?
        };
        self.with_workers(generation, machines)
    }

    fn with_workers(
        &self,
        generation: u64,
        mut machines: Vec<Server>,
    ) -> Result<Vec<Server>, ServerError> {
        if generation > 0 {
            self.presence.observe(generation, &machines)?;
        }
        if machines.is_empty() {
            machines.push(Server {
                name: "local".into(),
                online: true,
                self_: true,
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
/// Why the version of a saved machine is unknown, in this server's words:
/// the peer isn't verified yet, so what it wrote stays out of the message.
/// A refused token stays a refusal: asking again with it can't succeed, as
/// it can after an outage.
fn unverified(machine: &str, error: &ev_client::Error) -> ServerError {
    use ev_client::Error;
    // an intermediary can omit the body or return an unrelated error code.
    let refused = matches!(
        error,
        Error::Refused {
            status: 401 | 403,
            ..
        }
    );
    let reason = match error {
        Error::Refused { status, .. } if refused => format!("it refused the token ({status})"),
        Error::Refused { status, .. } => format!("it answered with HTTP status {status}"),
        Error::Io(error) if error.kind() == std::io::ErrorKind::TimedOut => {
            "it did not answer in time".into()
        }
        Error::Io(_) => "the connection failed".into(),
        Error::Decode(_) => "it returned an invalid response".into(),
        Error::Invalid(_) => "the request could not be made".into(),
    };
    let (status, code) = if refused {
        (axum::http::StatusCode::FORBIDDEN, "forbidden")
    } else {
        (axum::http::StatusCode::SERVICE_UNAVAILABLE, "unavailable")
    };
    let message = format!("{machine}: could not verify the remote ev API version: {reason}");
    ServerError::new(status, code, message)
}
#[allow(clippy::needless_pass_by_value)] // consumed by Result::map_err
fn client_error(error: ev_client::Error) -> ServerError {
    ServerError::new(
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
        error.to_string(),
    )
}

#[cfg(test)]
#[test]
fn an_unverified_machine_is_reported_without_its_own_words() {
    const PEER: &str = "sentinel-bearer-5f3a";
    let refused = |status, code: &str| ev_client::Error::Refused {
        status,
        code: code.into(),
        text: PEER.into(),
        reason: Some(PEER.into()),
    };
    let io = |kind| ev_client::Error::Io(std::io::Error::new(kind, PEER));
    for (error, code, reason) in [
        (
            refused(401, "unauthorized"),
            "forbidden",
            "it refused the token (401)",
        ),
        (
            refused(403, "forbidden"),
            "forbidden",
            "it refused the token (403)",
        ),
        (
            refused(502, PEER),
            "unavailable",
            "it answered with HTTP status 502",
        ),
        (
            refused(503, "forbidden"),
            "unavailable",
            "it answered with HTTP status 503",
        ),
        (
            refused(403, PEER),
            "forbidden",
            "it refused the token (403)",
        ),
        (
            io(std::io::ErrorKind::TimedOut),
            "unavailable",
            "it did not answer in time",
        ),
        (
            io(std::io::ErrorKind::Other),
            "unavailable",
            "the connection failed",
        ),
        (
            ev_client::Error::Decode(PEER.into()),
            "unavailable",
            "it returned an invalid response",
        ),
        (
            ev_client::Error::Invalid(PEER.into()),
            "unavailable",
            "the request could not be made",
        ),
    ] {
        let shown = unverified("far", &error);
        assert_eq!(shown.code, code);
        assert_eq!(
            shown.message,
            format!("far: could not verify the remote ev API version: {reason}")
        );
        assert!(!format!("{shown:?}").contains(PEER));
    }
}
