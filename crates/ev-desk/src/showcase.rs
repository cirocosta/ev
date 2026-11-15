//! The showcase: the same window on the firehose, with no server.
//!
//! The firehose generates sessions and their events in process, at the
//! rates the command line sets. The showcase is how the window is looked
//! at without a server and how it is measured (`auto`).

use std::sync::Arc;

use ev_live::{Config, Firehose, Params, SessionKey};

use crate::app::{Clock, Setup};
use crate::cli::{Launch, Showcase};

/// The moment ages are measured to: the end of the day the firehose's
/// sessions were last updated in, so they read as minutes and hours.
pub const NOW_MS: i64 = 1_700_000_000_000 + 86_400_000;

/// What the firehose generates for the command line.
pub fn params(args: &Showcase) -> Params {
    Params {
        seed: 1,
        sessions: args.sessions,
        summary_changes_per_sec: args.summary_changes,
        replay_events: args.replay,
        events_per_sec: args.events,
        approval_every: 0,
        question_every: 0,
        client: "firehose".into(),
        rich: true,
    }
}

/// The clock of the showcase: it does not move.
pub fn clock() -> Clock {
    Arc::new(|| NOW_MS)
}

/// The first `follows` sessions of the firehose, the ones the showcase
/// opens in tabs.
pub fn follows(firehose: &Firehose, follows: usize) -> Vec<SessionKey> {
    (0..follows)
        .filter_map(|n| firehose.key(n).cloned())
        .collect()
}

/// The firehose for `params`, and the setup of a window over it.
pub fn setup(params: Params, follows_count: usize) -> (Setup, Arc<Firehose>) {
    let client = params.client.clone();
    let firehose = Arc::new(Firehose::new(params));
    let mut setup = Setup::new(firehose.clone());
    setup.config = Config {
        client: client.into(),
        ..Config::default()
    };
    setup.firehose = Some(Arc::clone(&firehose));
    // the shells of the showcase are scripted, never real
    setup.terminals = Some(ev_live::SyntheticTerminals::new());
    setup.clock = clock();
    setup.launch = Launch::Activate;
    setup.open = follows(&firehose, follows_count);
    (setup, firehose)
}
