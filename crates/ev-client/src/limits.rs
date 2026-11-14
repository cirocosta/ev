//! The process's open-file limit. Every follow over the local socket is a
//! descriptor, and a macOS GUI process starts with a soft limit of 256.

use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// The soft limit asked for at most: macOS refuses a soft limit above
/// `kern.maxfilesperproc` (10240 or more), and no viewer needs more.
const WANT: u64 = 65_536;

/// Raises the soft open-file limit toward the hard limit, up to 65,536,
/// and answers the soft limit it ended with. A limit that is already high
/// enough stays; a refusal leaves the old one and answers it. `None` when
/// the limit cannot be read.
pub fn raise_open_files() -> Option<u64> {
    let now = getrlimit(Resource::Nofile);
    let soft = now.current?;
    let hard = now.maximum.unwrap_or(u64::MAX);
    let mut target = hard.min(WANT);
    // macOS says EINVAL to a soft limit above its per-process maximum:
    // step down to what it takes.
    while target > soft {
        let asked = Rlimit {
            current: Some(target),
            maximum: now.maximum,
        };
        if setrlimit(Resource::Nofile, asked).is_ok() {
            return Some(target);
        }
        target = if target > 10_240 { 10_240 } else { target / 2 };
    }
    Some(soft)
}
