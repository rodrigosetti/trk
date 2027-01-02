//! trk-core: domain types, the four-state issue machine, claims, the waiting
//! queue, the query language, and `Store` (the only writer).

pub mod adoption;
pub mod config;
pub mod config_v2;
pub mod content;
pub mod context;
pub mod dashboard;
pub mod epic;
pub mod error;
pub mod execution;
pub mod gate;
pub mod identity;
pub mod import_plan;
pub mod import_snapshot;
pub mod inbox;
pub mod mentions;
pub mod model;
pub mod omp;
pub mod operation;
pub mod ops;
pub mod provenance;
pub mod query;
pub mod queue;
pub mod receipt;
mod recovery;
pub mod repository;
pub mod rex;
pub mod run;
pub mod scheduler;
pub mod seed;
pub mod store;
pub mod system;
pub mod view;
pub mod waits;
pub mod wake;
pub mod worker;
pub mod worker_scope;

pub use error::{Code, Error, Result};
pub use model::State;
pub use store::{Ctx, Store, StoreOpts};

/// The version of the JSON output format.
pub const SCHEMA_VERSION: u32 = 14;
