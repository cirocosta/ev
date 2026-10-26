//! Explicit Git acquisition sources and independently owned workspaces.
mod managed;
mod source;
pub use managed::{
    Provisioner, RemovalPolicy, WorkspaceIntent, cached_version, recipe_key, switch_branch,
};
pub use source::{Definition, normalize_repository, valid_branch, valid_endpoint};
