//! Acquire Git sources for version volumes and independent session copies.
mod acquisition;
mod source;
pub(crate) use acquisition::{GitConfig, run_git_bytes};
pub use acquisition::{Provisioner, cached_version, switch_branch};
pub use source::{Definition, normalize_repository};
