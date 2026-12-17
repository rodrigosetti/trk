use std::path::Path;

use serde_json::json;
use trk_core::error::Result;
use trk_core::repository::Checkout;

use crate::env::Env;
use crate::render::Out;
use crate::{install_source, skill};

pub(super) fn whoami(env: &Env, checkout: Option<Checkout>) -> Result<Out> {
    Ok(Out::Data(crate::server::read(
        env,
        trk_app::tracking::queries::Read::Whoami { checkout },
    )?))
}

pub(super) fn identity(
    env: &Env,
    store: &trk_core::Store,
    checkout: Option<&Checkout>,
) -> Result<serde_json::Value> {
    let (counts, lock, queue, repository, executions) = store.read(None, |c| {
        let repository = match checkout {
            None => serde_json::Value::Null,
            Some(checkout) => {
                if let Some(id) = c.repository_id(checkout)? {
                    json!(c.repository(&id)?)
                } else {
                    let mut value = json!(checkout);
                    value["id"] = serde_json::Value::Null;
                    value["label"] = serde_json::Value::Null;
                    value["unavailable_since"] = serde_json::Value::Null;
                    value
                }
            }
        };
        Ok((
            c.counts()?,
            c.check_lock()?,
            c.queue()?,
            repository,
            c.executions()?,
        ))
    })?;
    let data = json!({
        "version": env!("TRK_VERSION"),
        "actor": env.actor,
        "home": env.loc.home.dir,
        "repository": repository,
        "db": env.loc.home.db,
        "worktrees": env.worktrees_dir()?,
        "skill": skill::configured_state(&crate::env::user_home()?, &env.user.skill),
        "default_type": env.user.issues.default_type,
        "context": env.catalog_context(&env.user.issues.default_type),
        "default_type_without_repository": env.schema2.catalog.default_for(false).map(|field| &field.value),
        "install_source": install_source::status(&env.loc.home.dir),
        "issues": counts,
        "queue_running": lock.map(|(pid, host, started, pgid)| json!({"pid": pid, "host": host, "started_at": started, "pgid": pgid})),
        "queue_executions": executions,
        "queue": queue,
    });
    Ok(data)
}

pub(super) fn backup(env: &Env, path: &Path) -> Result<Out> {
    let store = env.store()?;
    store.backup(path)?;
    Ok(Out::Text(
        format!("backup written to {}", path.display()),
        json!({"path": path}),
    ))
}
