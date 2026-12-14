use std::path::Path;

use serde_json::json;
use trk_core::error::Result;

use crate::env::Env;
use crate::render::Out;
use crate::{install_source, skill};

pub(super) fn whoami(env: &Env) -> Result<Out> {
    let store = env.store()?;
    let (counts, lock, queue) =
        store.read(None, |c| Ok((c.counts()?, c.check_lock()?, c.queue()?)))?;
    let data = json!({
        "version": env!("TRK_VERSION"),
        "actor": env.actor,
        "home": env.loc.home.dir,
        "dir": env.loc.home.dir,
        "user_dir": env.loc.home.dir,
        "db": env.loc.home.db,
        "worktrees": env.worktrees_dir(),
        "skill": skill::configured_state(&crate::env::user_home()?, &env.user.skill),
        "default_type": env.user.issues.default_type,
        "context": env.catalog_context(&env.user.issues.default_type),
        "default_type_without_repository": env.schema2.catalog.default_for(false).map(|field| &field.value),
        "install_source": install_source::status(&env.loc.home.dir),
        "issues": counts,
        "queue_running": lock.map(|(pid, host, started, pgid)| json!({"pid": pid, "host": host, "started_at": started, "pgid": pgid})),
        "queue": queue,
    });
    Ok(Out::Data(data))
}

pub(super) fn backup(env: &Env, path: &Path) -> Result<Out> {
    let store = env.store()?;
    store.backup(path)?;
    Ok(Out::Text(
        format!("backup written to {}", path.display()),
        json!({"path": path}),
    ))
}
