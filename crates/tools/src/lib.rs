//! External-tools management: discovery, version probing, GitHub update
//! checks and installation. Network and process I/O live at the edges of
//! these modules; the decision logic is pure and tested.

pub mod default_manifest;
pub mod discover;
pub mod gh;
pub mod install;
pub mod paths;
pub mod update;

pub use discover::{
    binary_path, discover_tools, discover_tools_parallel, placeholder_status, ToolStatus,
};
pub use update::{plan_updates, UpdatePlan};
