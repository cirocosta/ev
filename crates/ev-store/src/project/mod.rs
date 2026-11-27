//! Explicit Git acquisition sources and independently owned workspaces.
mod managed;
mod source;
pub use managed::{
    Provisioner, RemovalPolicy, WorkspaceIntent, cached_version, probe_checkout, recipe_key,
    switch_branch,
};
pub use source::{Definition, normalize_repository};
