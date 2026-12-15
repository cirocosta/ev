//! Explicit Git acquisition sources and independently owned workspaces.
mod managed;
mod source;
pub(crate) use managed::run_git_bytes;
pub use managed::{
    Provisioner, RemovalPolicy, WorkspaceIntent, cached_version, recipe_key, switch_branch,
};
pub use source::{Definition, normalize_repository};
