//! Measured native process evidence, independent of tool observations.
use crate::{Event, State, Time};
use serde::{Deserialize, Serialize};

pub const TYPE_SHELL_LIFECYCLE: &str = "shell.lifecycle";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShellLifecycle {
    pub id: String,
    #[serde(deserialize_with = "crate::event::server_time")]
    pub time: Time,
    #[serde(flatten)]
    pub phase: ShellPhase,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum ShellPhase {
    Started {
        call_id: String,
        command: String,
        cwd: String,
        pid: u32,
    },
    StopRequested {
        force: bool,
    },
    Exited {
        duration_ms: u64,
        exit_code: i64,
    },
    TrackingLost {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShellLifetime {
    pub id: String,
    pub call_id: String,
    pub command: String,
    pub cwd: String,
    pub pid: u32,
    pub started: Time,
    pub stop_requests: Vec<ShellStopRequest>,
    pub end: Option<ShellEnd>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct ShellStopRequest {
    pub time: Time,
    pub force: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub enum ShellEnd {
    Exited {
        time: Time,
        duration_ms: u64,
        exit_code: i64,
    },
    TrackingLost {
        time: Time,
        reason: String,
    },
}
impl State {
    pub(crate) fn check_shell_lifecycle(&self, e: &Event) -> Result<(), String> {
        let life = e
            .shell_lifecycle
            .as_deref()
            .ok_or("missing shell lifecycle")?;
        let suffix = life.id.strip_prefix("sh").ok_or("invalid shell id")?;
        if suffix.is_empty() || suffix.len() > 20 || suffix.parse::<u64>().is_err() {
            return Err("invalid shell id".into());
        }
        match &life.phase {
            ShellPhase::Started {
                call_id,
                command,
                cwd,
                pid,
            } => {
                if self.closed
                    || self.shell_processes.contains_key(&life.id)
                    || call_id.is_empty()
                    || call_id.len() > 1024
                    || command.is_empty()
                    || command.len() > 1 << 20
                    || cwd.is_empty()
                    || cwd.len() > 65536
                    || *pid == 0
                {
                    return Err("invalid shell start".into());
                }
            }
            phase => {
                let process = self
                    .shell_processes
                    .get(&life.id)
                    .ok_or("unknown shell process")?;
                if process.end.is_some() && !matches!(phase, ShellPhase::StopRequested { .. }) {
                    return Err("shell tracking already ended".into());
                }
                match phase {
                    ShellPhase::StopRequested { .. } if process.stop_requests.len() >= 1024 => {
                        return Err("too many stop requests".into());
                    }
                    ShellPhase::TrackingLost { reason }
                        if reason.is_empty() || reason.len() > 4096 =>
                    {
                        return Err("invalid tracking loss reason".into());
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
    pub(crate) fn apply_shell_lifecycle(&mut self, e: &Event) -> Result<(), String> {
        self.check_shell_lifecycle(e)?;
        let life = e.shell_lifecycle.as_deref().expect("validated lifecycle");
        match &life.phase {
            ShellPhase::Started {
                call_id,
                command,
                cwd,
                pid,
            } => {
                self.shell_processes.insert(
                    life.id.clone(),
                    ShellLifetime {
                        id: life.id.clone(),
                        call_id: call_id.clone(),
                        command: command.clone(),
                        cwd: cwd.clone(),
                        pid: *pid,
                        started: life.time,
                        stop_requests: Vec::new(),
                        end: None,
                    },
                );
            }
            phase => {
                let process = self
                    .shell_processes
                    .get_mut(&life.id)
                    .expect("validated process");
                match phase {
                    ShellPhase::StopRequested { force } => {
                        process.stop_requests.push(ShellStopRequest {
                            time: life.time,
                            force: *force,
                        });
                    }
                    ShellPhase::Exited {
                        duration_ms,
                        exit_code,
                    } => {
                        process.end = Some(ShellEnd::Exited {
                            time: life.time,
                            duration_ms: *duration_ms,
                            exit_code: *exit_code,
                        });
                    }
                    ShellPhase::TrackingLost { reason } => {
                        process.end = Some(ShellEnd::TrackingLost {
                            time: life.time,
                            reason: reason.clone(),
                        });
                    }
                    ShellPhase::Started { .. } => unreachable!(),
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn lifecycle_admission_replay_and_closed_cleanup() {
        let mut authority = crate::AuthoritativeState::default();
        let mut view = State::default();
        let events = [
            json!({"type":"session","session":{"id":"test"}}),
            json!({"type":"shell.lifecycle","shell_lifecycle":{"id":"sh1","time":"2026-01-01T00:00:00Z","phase":"started","call_id":"call1","command":"exit 7","cwd":"/","pid":1}}),
            json!({"type":"shell.lifecycle","shell_lifecycle":{"id":"sh1","time":"2026-01-01T00:00:01Z","phase":"stop_requested","force":false}}),
            json!({"type":"close"}),
            json!({"type":"shell.lifecycle","shell_lifecycle":{"id":"sh1","time":"2026-01-01T00:00:02Z","phase":"exited","duration_ms":42,"exit_code":7}}),
        ];
        for (i, mut raw) in events.into_iter().enumerate() {
            raw["seq"] = json!(i + 1);
            raw["time"] = json!("2026-01-01T00:01:00Z");
            authority.apply(&raw).unwrap();
            view.apply(&serde_json::from_value(raw).unwrap()).unwrap();
        }
        assert_eq!(authority.view.shell_processes, view.shell_processes);
        let process = &view.shell_processes["sh1"];
        assert_eq!(process.call_id, "call1");
        assert_eq!(process.stop_requests.len(), 1);
        assert!(matches!(
            process.end,
            Some(ShellEnd::Exited {
                duration_ms: 42,
                exit_code: 7,
                ..
            })
        ));
        let invalid: Event = serde_json::from_value(json!({"seq":6,"time":"2026-01-01T00:01:00Z","type":"shell.lifecycle","shell_lifecycle":{"id":"sh1","time":"2026-01-01T00:00:02Z","phase":"tracking_lost","reason":"restart"}})).unwrap();
        assert!(view.validate_event(&invalid).is_err());
        assert!(view.apply(&invalid).is_err());
    }
}
