//! Persisted per-project queue enablement, controlled only by human actors.

use rusqlite::params;
use serde::Serialize;
use serde_json::json;

use crate::error::{Code, Error, Result};
use crate::model::ActorId;
use crate::store::Ctx;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QueueSetting {
    pub enabled: bool,
    pub set_by: Option<String>,
    pub set_at: Option<String>,
}

impl Ctx<'_> {
    /// Read the project's desired queue state without changing it.
    pub fn queue_setting(&self) -> Result<QueueSetting> {
        Ok(self.conn.query_row(
            "SELECT enabled, set_by, set_at FROM queue_setting WHERE id = 1",
            [],
            |row| {
                Ok(QueueSetting {
                    enabled: row.get(0)?,
                    set_by: row.get(1)?,
                    set_at: row.get(2)?,
                })
            },
        )?)
    }

    /// Change desired queue enablement, attributing actual changes to a human.
    pub fn set_queue_enabled(&self, enabled: bool) -> Result<QueueSetting> {
        let actor = match self.actor.as_ref() {
            Some(actor @ ActorId::Human { .. }) => actor,
            _ => {
                return Err(Error::new(
                    Code::NotPermitted,
                    "only a human may change queue enablement",
                )
                .with_hint("ask the human to enable or disable the project's queue"));
            }
        };
        let mut setting = self.queue_setting()?;
        if setting.enabled == enabled {
            return Ok(setting);
        }

        let previous = setting.enabled;
        setting.enabled = enabled;
        setting.set_by = Some(actor.to_string());
        setting.set_at = Some(self.ts());
        self.conn.execute(
            "UPDATE queue_setting SET enabled = ?1, set_by = ?2, set_at = ?3 WHERE id = 1",
            params![setting.enabled, setting.set_by, setting.set_at],
        )?;
        self.event(
            None,
            "set",
            json!({"queue": {"from": previous, "to": enabled}}),
        )?;
        Ok(setting)
    }
}
