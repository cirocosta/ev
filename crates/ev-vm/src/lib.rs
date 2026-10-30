//! Native VM lifecycle, separate from session execution and pod workers.
//! Linux hosts retain private disks and evidence after every exit.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "linux")]
pub mod proxy;
