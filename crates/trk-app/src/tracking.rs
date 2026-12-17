//! Private, installation-local application operations. The CLI resolves input
//! files and terminal choices; requests carry neither argv nor launcher commands.
pub mod issues;
pub mod lifecycle;
pub mod queries;
pub mod runtime;

use serde::{Deserialize, Serialize};
use trk_core::repository::Checkout;
use trk_core::run::RunAuthority;

/// Local attribution, established separately from operation input. An inherited
/// run narrows authority; never substitute the server process's own identity.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Caller {
    pub actor: Option<String>,
    pub authority: Option<RunAuthority>,
    pub now: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<runtime::Context>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Read {
    Runtime(Box<runtime::Query>),
    Queries(queries::Read),
    Issues(issues::Read),
    Lifecycle(lifecycle::Read),
    Repositories {},
    Catalog {
        checkout: Option<Checkout>,
        action: Catalog,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Catalog {
    List {},
    Check {},
    Preview {
        agent: String,
        issue: Option<String>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Runtime(Box<runtime::Action>),
    Issues(Box<issues::Change>),
    Lifecycle(lifecycle::Change),
    Note {
        id: String,
        body: String,
        amends: Option<i64>,
    },
    MoveRepository {
        old: String,
        new: Checkout,
    },
    ChatReply {
        id: String,
        message: String,
    },
    Resume {
        id: String,
        message: String,
        allow_pass_wake: bool,
        start_if_gone: bool,
        expect_wait_id: Option<String>,
    },
}

impl From<queries::Read> for Read {
    fn from(value: queries::Read) -> Self {
        Self::Queries(value)
    }
}
impl From<issues::Read> for Read {
    fn from(value: issues::Read) -> Self {
        Self::Issues(value)
    }
}
impl From<lifecycle::Read> for Read {
    fn from(value: lifecycle::Read) -> Self {
        Self::Lifecycle(value)
    }
}
impl From<issues::Change> for Change {
    fn from(value: issues::Change) -> Self {
        Self::Issues(Box::new(value))
    }
}
impl From<lifecycle::Change> for Change {
    fn from(value: lifecycle::Change) -> Self {
        Self::Lifecycle(value)
    }
}
