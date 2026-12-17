//! Read-only identity of historical extension-managed OMP conversations.

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::store::Ctx;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OmpBinding {
    pub run_id: String,
    pub project: String,
    pub conversation: String,
    pub cwd: String,
    pub file: Option<String>,
    /// The owned block comes from the canonical Rex run, not another registry.
    pub block: Option<String>,
    pub server_instance: Option<String>,
    pub instance: Option<String>,
    pub socket: Option<String>,
}

impl Ctx<'_> {
    /// Read a historical conversation and its associated terminal block, if any.
    ///
    /// # Errors
    /// Fails if the conversation or block records cannot be read.
    pub fn omp_binding(&self, run_id: &str) -> Result<Option<OmpBinding>> {
        Ok(self
            .conn
            .query_row(
                "SELECT o.run_id, o.project, o.conversation, o.cwd, o.file, x.block_id,
                    o.server_instance, o.instance, o.socket
             FROM omp_run o LEFT JOIN rex_run x ON x.run_id = o.run_id WHERE o.run_id = ?1",
                [run_id],
                |row| {
                    Ok(OmpBinding {
                        run_id: row.get(0)?,
                        project: row.get(1)?,
                        conversation: row.get(2)?,
                        cwd: row.get(3)?,
                        file: row.get(4)?,
                        block: row.get(5)?,
                        server_instance: row.get(6)?,
                        instance: row.get(7)?,
                        socket: row.get(8)?,
                    })
                },
            )
            .optional()?)
    }
}
