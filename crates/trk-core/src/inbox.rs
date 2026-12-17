//! Read-only access to retained delivery history from the removed embedded host.

use serde_json::{Value, json};

use crate::error::Result;
use crate::store::Ctx;

impl Ctx<'_> {
    /// Historical host runs never acquire a native terminal delivery route.
    ///
    /// # Errors
    /// Fails if the run or its host and inbox history cannot be queried.
    pub fn host_managed(&self, run_id: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM run WHERE id=?1 AND harness='pi-host')
             OR EXISTS(SELECT 1 FROM run_host_preparation WHERE run_id=?1)
             OR EXISTS(SELECT 1 FROM run_host WHERE run_id=?1)
             OR EXISTS(SELECT 1 FROM run_inbox WHERE run_id=?1)",
            [run_id],
            |row| row.get(0),
        )?)
    }

    /// Inspect retained receipts without admitting or replaying their work.
    ///
    /// # Errors
    /// Fails if the run is unknown or its retained messages cannot be read.
    pub fn inbox_messages(&self, run_id: &str) -> Result<Vec<Value>> {
        self.run_record(run_id)?;
        let mut statement = self.conn.prepare(
            "SELECT message_id,generation,instance_id,source,actor,text,state,created_at,
             acknowledged_at,settled_at,reason FROM run_inbox WHERE run_id=?1 ORDER BY rowid",
        )?;
        let rows = statement.query_map([run_id], |row| {
            let message_id: String = row.get(0)?;
            let generation: i64 = row.get(1)?;
            let instance: Option<String> = row.get(2)?;
            let grant = instance.map(|instance_id| json!({
                "run_id": run_id, "message_id": message_id, "generation": generation,
                "instance_id": instance_id,
            }));
            Ok(json!({
                "grant": grant, "run_id": run_id, "message_id": message_id, "generation": generation,
                "source": row.get::<_, String>(3)?, "actor": row.get::<_, String>(4)?,
                "text": row.get::<_, String>(5)?, "state": row.get::<_, String>(6)?,
                "created_at": row.get::<_, String>(7)?, "acknowledged_at": row.get::<_, Option<String>>(8)?,
                "settled_at": row.get::<_, Option<String>>(9)?, "reason": row.get::<_, Option<String>>(10)?,
            }))
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }
}
