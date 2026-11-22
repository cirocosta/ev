//! Explicit Git acquisition sources and independently owned workspaces.
mod managed;
mod source;
pub use managed::{
    Provisioner, RemovalPolicy, WorkspaceIntent, cached_version, is_version, labels_cover,
    recipe_key, switch_branch, version_spec,
};
pub use source::{Definition, normalize_repository};
