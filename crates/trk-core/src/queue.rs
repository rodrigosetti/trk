//! Persisted installation-wide queue enablement, controlled only by human actors.

use rusqlite::params;
use serde::{Deserialize, Serialize};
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

impl QueueSetting {
    /// Whether this watch predates the last disable. Watches explicitly
    /// started while disabled remain unmanaged until a later stop.
    #[must_use]
    pub fn drains_watch(&self, started_at: &str) -> bool {
        !self.enabled
            && self.set_at.as_deref().is_some_and(|at| {
                at.parse::<jiff::Timestamp>()
                    .ok()
                    .zip(started_at.parse::<jiff::Timestamp>().ok())
                    .is_some_and(|(at, started)| at >= started)
            })
    }
}

/// Live watch identity used by local lifecycle controls (never a one-shot lock).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QueueWatcher {
    pub pid: i64,
    pub host: String,
    pub started_at: String,
}

/// Persisted identity of the process responsible for restarting the queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueSupervisor {
    pub pid: i64,
    pub host: String,
    pub started_at: String,
    pub heartbeat_at: String,
}

/// Most recent runner failure, retained after stopping or disabling the queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueFailure {
    pub at: String,
    pub message: String,
    pub exit: Option<i32>,
    pub signal: Option<i32>,
    pub consecutive_failures: u32,
    pub next_retry_at: Option<String>,
}

impl Ctx<'_> {
    /// Persisted cadence and cleanup policy for explicit queue activation.
    ///
    /// # Errors
    /// Returns an error if the supervisor's watch options cannot be read.
    pub fn queue_watch_options(&self) -> Result<(String, bool)> {
        Ok(self.conn.query_row(
            "SELECT watch_pause, watch_no_gc FROM queue_supervisor WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    /// Only human lifecycle commands may replace persisted watcher options.
    ///
    /// # Errors
    /// Fails without a human actor or if the options cannot be saved.
    pub fn set_queue_watch_options(&self, pause: &str, no_gc: bool) -> Result<()> {
        if !matches!(self.actor.as_ref(), Some(ActorId::Human { .. })) {
            return Err(Error::new(
                Code::NotPermitted,
                "only a human may change queue watcher options",
            )
            .with_hint("ask the human to start the project's queue with the desired options"));
        }
        self.conn.execute(
            "UPDATE queue_supervisor SET watch_pause = ?1, watch_no_gc = ?2 WHERE id = 1",
            params![pause, no_gc],
        )?;
        Ok(())
    }

    /// Compare an activation with the local server instance without probing
    /// process liveness on every control poll. Not a public health observation.
    ///
    /// # Errors
    /// Returns an error if the supervisor record cannot be read or decoded.
    pub fn queue_registration(&self) -> Result<Option<QueueSupervisor>> {
        let value: Option<String> = self.conn.query_row(
            "SELECT supervisor FROM queue_supervisor WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        Ok(value.as_deref().map(serde_json::from_str).transpose()?)
    }

    /// Read only a live supervisor, using physical time rather than the issue clock.
    ///
    /// # Errors
    /// Propagates registration read and decoding errors. A stale registration yields `None`.
    pub fn queue_supervisor(&self) -> Result<Option<QueueSupervisor>> {
        let supervisor = self.queue_registration()?;
        Ok(supervisor.filter(|supervisor| {
            let fresh = supervisor
                .heartbeat_at
                .parse::<jiff::Timestamp>()
                .is_ok_and(|heartbeat| {
                    heartbeat
                        >= jiff::Timestamp::now()
                            - jiff::SignedDuration::from_secs(crate::ops::CHECK_WATCH_EXPIRY_SECS)
                });
            fresh
                && (supervisor.host.is_empty()
                    || crate::system::hostname() != Some(supervisor.host.as_str())
                    || crate::system::process_started_before(
                        supervisor.pid,
                        &supervisor.started_at,
                    ))
        }))
    }

    /// Replace or clear observed supervisor identity without erasing failures.
    ///
    /// # Errors
    /// Fails if the supervisor identity cannot be encoded or saved.
    pub fn set_queue_supervisor(&self, supervisor: Option<&QueueSupervisor>) -> Result<()> {
        let value = supervisor.map(serde_json::to_string).transpose()?;
        self.conn.execute(
            "UPDATE queue_supervisor SET supervisor = ?1 WHERE id = 1",
            [value],
        )?;
        Ok(())
    }

    /// Read the last recorded queue failure, if any.
    ///
    /// # Errors
    /// Fails if the stored diagnostic cannot be read or decoded.
    pub fn queue_failure(&self) -> Result<Option<QueueFailure>> {
        let value: Option<String> = self.conn.query_row(
            "SELECT last_failure FROM queue_supervisor WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        Ok(value.as_deref().map(serde_json::from_str).transpose()?)
    }

    /// Replace the queue's last failure and retry deadline.
    ///
    /// # Errors
    /// Fails if the failure diagnostic cannot be encoded or saved.
    pub fn record_queue_failure(&self, failure: &QueueFailure) -> Result<()> {
        self.conn.execute(
            "UPDATE queue_supervisor SET last_failure = ?1 WHERE id = 1",
            [serde_json::to_string(failure)?],
        )?;
        Ok(())
    }

    /// Cancel a pending restart while retaining the complete failure diagnostic.
    ///
    /// # Errors
    /// Returns an error if the stored failure cannot be updated.
    pub fn clear_queue_retry(&self) -> Result<()> {
        self.conn.execute(
            "UPDATE queue_supervisor
             SET last_failure = json_set(last_failure, '$.next_retry_at', NULL)
             WHERE id = 1 AND last_failure IS NOT NULL",
            [],
        )?;
        Ok(())
    }

    /// All live watches, including remote hosts; controls must only signal local identities.
    ///
    /// # Errors
    /// Propagates errors reading the watcher registrations.
    pub fn queue_watchers(&self) -> Result<Vec<QueueWatcher>> {
        Ok(self
            .check_watch_live()?
            .into_iter()
            .map(|watch| QueueWatcher {
                pid: watch.pid,
                host: watch.host,
                started_at: watch.started_at,
            })
            .collect())
    }

    /// Read the project's desired queue state without changing it.
    ///
    /// # Errors
    /// Returns an error if the queue setting row is missing or unreadable.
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

    /// Disable automatic checks and include existing unmanaged watches in the stop.
    ///
    /// # Errors
    /// Fails without a human actor or if the intent cannot be saved.
    pub fn request_queue_stop(&self) -> Result<()> {
        let previous = self.queue_setting()?;
        let setting = self.set_queue_enabled(false)?;
        if previous.enabled
            || self
                .queue_watchers()?
                .iter()
                .any(|watch| !setting.drains_watch(&watch.started_at))
        {
            self.conn.execute(
                "UPDATE queue_setting SET set_at = ?1, set_by = ?2 WHERE id = 1",
                params![
                    jiff::Timestamp::now().to_string(),
                    self.actor.as_ref().map(ToString::to_string)
                ],
            )?;
        }
        Ok(())
    }

    /// Change desired queue enablement, attributing actual changes to a human.
    ///
    /// # Errors
    /// Fails without a human actor or if the setting, retry or audit update fails.
    pub fn set_queue_enabled(&self, enabled: bool) -> Result<QueueSetting> {
        let Some(actor @ ActorId::Human { .. }) = self.actor.as_ref() else {
            return Err(Error::new(
                Code::NotPermitted,
                "only a human may change queue enablement",
            )
            .with_hint("ask the human to enable or disable the project's queue"));
        };
        let mut setting = self.queue_setting()?;
        if !enabled {
            self.clear_queue_retry()?;
        }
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
