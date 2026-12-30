//! Match the tool observation to its originating process. An ID alone is
//! insufficient evidence that a lifecycle event belongs to the same run.
use ev_protocol::{ShellEnd, ShellLifetime, ShellObservation, ShellProcess, Transcript};

pub(crate) struct Shell<'a> {
    pub process: &'a ShellProcess,
    pub observation: &'a ShellObservation,
    pub lifetime: Option<&'a ShellLifetime>,
    index: usize,
}

pub(crate) struct Exit {
    pub code: i64,
    pub duration_ms: u64,
    pub stop_requested: bool,
}

impl<'a> Shell<'a> {
    pub fn at(transcript: &'a Transcript, seq: u64) -> Option<Self> {
        let at = transcript.source(seq)?;
        let process = transcript.shells.process(at)?;
        let index = process
            .observations
            .binary_search_by_key(&seq, |o| o.seq)
            .ok()?;
        let observation = &process.observations[index];
        let lifetime = transcript
            .state
            .shell_processes
            .get(&process.id)
            .filter(|lifetime| {
                transcript
                    .tool(process.origin.0, process.origin.1)
                    .is_some_and(|origin| lifetime.call_id == origin.call.id)
            });
        Some(Self {
            process,
            observation,
            lifetime,
            index,
        })
    }

    pub fn exit(&self) -> Option<Exit> {
        let lifetime = self.lifetime?;
        let ShellEnd::Exited {
            time,
            exit_code,
            duration_ms,
        } = lifetime.end.as_ref()?
        else {
            return None;
        };
        Some(Exit {
            code: *exit_code,
            duration_ms: *duration_ms,
            stop_requested: lifetime.stop_requests.iter().any(|stop| stop.time <= *time),
        })
    }

    // A wait has no single exit of its own. Keep each outcome on its
    // originating row, including in history without lifecycle events.
    pub fn wait_exit(&self, transcript: &Transcript) -> Option<&ShellObservation> {
        self.process.observations[self.index + 1..]
            .iter()
            .rev()
            .find(|later| {
                later.running == Some(false)
                    && later.exit_code.is_some()
                    && transcript
                        .tool(later.at.0, later.at.1)
                        .is_some_and(|call| call.call.arguments["action"] == "wait")
            })
    }

    pub fn reported_later(&self, transcript: &Transcript, code: i64, include_stop: bool) -> bool {
        self.process.observations[self.index + 1..]
            .iter()
            .any(|later| {
                later.running != Some(true)
                    && later.exit_code == Some(code)
                    && transcript.tool(later.at.0, later.at.1).is_some_and(|call| {
                        let action = &call.call.arguments["action"];
                        (action == "poll" || include_stop && action == "stop")
                            && call.result.as_ref().is_some_and(|result| {
                                result.seq == later.seq && !result.interrupted && !result.skipped
                            })
                    })
            })
    }
}
