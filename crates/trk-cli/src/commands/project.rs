use std::path::Path;

use serde_json::json;
use trk_core::error::Result;
use trk_core::repository::Checkout;

use crate::env::Env;
use crate::render::Out;
use crate::{install_source, skill};

pub(super) fn whoami(env: &Env, checkout: Option<Checkout>, compact: bool) -> Result<Out> {
    Ok(Out::Data(crate::server::read(
        env,
        trk_app::tracking::queries::Read::Whoami { checkout, compact },
    )?))
}

pub(super) fn identity(
    env: &Env,
    store: &trk_core::Store,
    checkout: Option<&Checkout>,
    compact: bool,
) -> Result<serde_json::Value> {
    store.read(None, |c| {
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
        let mut data = json!({
            "version": env!("TRK_VERSION"),
            "actor": env.actor,
            "home": env.loc.home.dir,
            "repository": repository,
            "db": env.loc.home.db,
        });
        if !compact {
            data["worktrees"] = json!(env.worktrees_dir()?);
        }
        data["skill"] = json!(skill::configured_state(
            &crate::env::user_home()?,
            &env.user.skill
        ));
        if !compact {
            data["default_type"] = json!(env.user.issues.default_type);
            data["context"] = env.catalog_context(&env.user.issues.default_type);
            data["default_type_without_repository"] = json!(
                env.schema2
                    .catalog
                    .default_for(false)
                    .map(|field| &field.value)
            );
            data["install_source"] = json!(install_source::status(&env.loc.home.dir));
            data["issues"] = json!(c.counts()?);
            data["queue_running"] = json!(c.check_lock()?.map(|(pid, host, started, pgid)| {
                json!({"pid": pid, "host": host, "started_at": started, "pgid": pgid})
            }));
            data["queue_executions"] = json!(c.executions()?);
            data["queue"] = json!(c.queue()?);
        }
        Ok(data)
    })
}

pub(super) fn backup(env: &Env, path: &Path) -> Result<Out> {
    let store = env.store()?;
    store.backup(path)?;
    Ok(Out::Text(
        format!("backup written to {}", path.display()),
        json!({"path": path}),
    ))
}
