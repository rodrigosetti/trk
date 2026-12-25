//! Installation-only operations. Never accept argv, environment maps or a
//! launcher definition: the service resolves those from the selected catalog.
use std::num::NonZeroUsize;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use trk_core::repository::Checkout;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    pub cwd: PathBuf,
    pub rex_block: Option<String>,
    pub rex_client: Option<String>,
    pub hc_terminal: Option<String>,
    pub herdr_space: Option<String>,
    #[serde(default)]
    pub color: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Query {
    Sessions {},
    Preview(Launch),
    QueueList {},
    QueueSchedule {},
    QueueLocks {},
    QueueStatus {},
    Workers {
        repo: Option<PathBuf>,
    },
    WorkerStatus {
        repo: Option<PathBuf>,
        name: String,
    },
    Destination {
        repo: Option<PathBuf>,
        name: String,
    },
    Selection {
        repo: Option<PathBuf>,
        name: String,
    },
    RepositoryId {
        checkout: Checkout,
    },
    CleanupPlan(Cleanup),
    Dashboard {
        checkout: Option<Checkout>,
        wait_change: Option<String>,
        timeout: Option<String>,
    },
    ImportLookup {
        old_id: String,
        source: Option<String>,
    },
    Automation {},
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    pub id: Option<String>,
    pub note: Option<String>,
    pub query: Option<String>,
    pub limit: Option<usize>,
    pub agent: Option<String>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub foreground: bool,
    pub print: bool,
    pub full: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cleanup {
    pub ids: Vec<String>,
    pub abandoned: bool,
    pub older_than: Option<String>,
    pub legacy_hc: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Launch(Launch),
    Attach {
        id: String,
        run: Option<String>,
    },
    Send {
        id: String,
        text: String,
    },
    Reap {},
    Cleanup(Cleanup),
    StartQueue {
        pause: String,
        no_gc: bool,
    },
    StopQueue {
        #[serde(default)]
        force: bool,
    },
    ReviveQueue {},
    UnlockQueue {},
    Check {
        id: Option<String>,
        all: bool,
        watch: Option<String>,
        dry_run: bool,
        no_gc: bool,
    },
    StartWorkers {
        repo: Option<PathBuf>,
        names: Vec<String>,
        query: Option<String>,
        slots: Option<NonZeroUsize>,
    },
    StopWorkers {
        repo: Option<PathBuf>,
        names: Vec<String>,
        all: bool,
    },
    Tick {
        repo: Option<PathBuf>,
        name: String,
    },
    Rebind {
        repo: Option<PathBuf>,
        name: String,
    },
    Forget {
        repo: Option<PathBuf>,
        name: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Projection {
    pub data: serde_json::Value,
    pub text: Option<String>,
    pub silent: bool,
}
