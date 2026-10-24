//! User project catalog and independently owned managed Git workspaces.
mod catalog;
mod managed;
pub use catalog::{
    Catalog, Definition, Definitions, normalize_repository, valid_alias, valid_branch,
    valid_endpoint,
};
pub use managed::{
    Provisioner, RemovalPolicy, WorkspaceIntent, cached_version, recipe_key, switch_branch,
};
