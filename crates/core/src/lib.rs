//! Pure data model and file formats for EssenCoder.
//!
//! Everything here is offline and unit-testable: no processes, no network.

pub mod autofit;
pub mod autofitcache;
pub mod boost;
pub mod boostcache;
pub mod caches;
pub mod crop;
pub mod dovi_guard;
pub mod encode;
pub mod fgtable;
pub mod filters;
pub mod graincache;
pub mod hdrcache;
pub mod ivf;
pub mod job;
pub mod languages;
pub mod lineio;
pub mod manifest;
pub mod opuscache;
pub mod probe;
pub mod profiles;
pub mod progress;
pub mod settings;
#[cfg(test)]
mod testtmp;
pub mod version;
pub mod y4m;

pub use manifest::{ToolInfo, ToolManifest};
pub use settings::AppSettings;

/// Current schema version of `tools/manifest.json`.
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;
