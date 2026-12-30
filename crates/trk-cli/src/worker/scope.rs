use std::path::Path;

use trk_core::error::{Code, Error, Result, bad_args};
use trk_core::repository::Checkout;
use trk_core::worker_scope::{key, split};
use trk_core::{Ctx, Store};

use crate::env::Env;
use crate::schema2::Schema2;

/// No checkout means the installation catalog. An unused checkout has no ID
/// until a human saves intent or a destination, or an issue is associated.
#[derive(Default)]
pub(super) struct Scope {
    pub checkout: Option<Checkout>,
    pub id: Option<String>,
}

impl Scope {
    pub(super) fn select(env: &Env, path: Option<&Path>, names: &mut [String]) -> Result<Self> {
        let mut owner = None;
        for name in names {
            let (id, local) = split(name)?;
            if path.is_some() && id.is_some() {
                return Err(bad_args(
                    "use either --repo PATH or a qualified worker identity",
                ));
            }
            if owner
                .as_ref()
                .is_some_and(|other: &Option<String>| other.as_deref() != id)
            {
                return Err(bad_args("select one worker scope per command"));
            }
            owner = Some(id.map(str::to_owned));
            if id.is_some() {
                *name = local.to_owned();
            }
        }
        let open = || Store::open_read_only(&env.loc.home.db, env.store_opts()?);
        if let Some(path) = path {
            let store = open()?;
            let checkout = Checkout::discover(path)?;
            let id = store.read(None, |c| c.repository_id(&checkout))?;
            Ok(Self {
                checkout: Some(checkout),
                id,
            })
        } else if let Some(id) = owner.flatten() {
            open()?.read(None, |c| Self::stored(c, &id))
        } else {
            Ok(Self::default())
        }
    }

    pub(super) fn stored(c: &Ctx<'_>, id: &str) -> Result<Self> {
        let repository = c.repository(id)?;
        Ok(Self {
            checkout: Some(repository.checkout),
            id: Some(repository.id),
        })
    }

    pub(super) fn cwd<'a>(&'a self, env: &'a Env) -> &'a Path {
        self.checkout
            .as_ref()
            .map_or(&env.loc.home.dir, |checkout| {
                Path::new(&checkout.primary_root)
            })
    }

    pub(super) fn unused(&self) -> bool {
        self.checkout.is_some() && self.id.is_none()
    }

    pub(super) fn key(&self, name: &str) -> String {
        // Inspection only. This spelling cannot be parsed as a persisted key.
        if self.unused() {
            return format!("repo:unregistered:{name}");
        }
        key(self.id.as_deref(), name)
    }

    pub(super) fn register(&mut self, store: &mut Store, actor: &str) -> Result<()> {
        if let Some(checkout) = &self.checkout {
            checkout.check_metadata()?;
            if self.id.is_none() {
                self.id = Some(store.write(actor, false, |c| c.associate(checkout))?);
            }
        }
        Ok(())
    }

    /// A missing overlay inherits ordinary settings, never worker definitions.
    pub(super) fn load(&self, env: &Env) -> Result<Env> {
        match &self.checkout {
            Some(checkout) => {
                checkout.check_metadata()?;
                let mut selected = env.for_repository(checkout)?;
                if selected.schema2.user.is_none() {
                    selected.user.workers.clear();
                }
                Ok(selected)
            }
            None => env.reload(),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Limits(pub trk_core::config::ConfigDir);

impl trk_core::worker::WorkerLimits for Limits {
    fn slots(&self, run: &trk_core::run::RunRecord) -> Result<usize> {
        Ok(resolve_slots(&self.0, run)?
            .ok_or_else(|| Error::new(Code::InvalidState, "missing worker identity"))?
            .worker)
    }
}

/// Recovery follows the worker owner, not the caller or the issue catalog.
/// This is also used inside lease restoration: metadata and config reads only.
pub(crate) fn original_slots(
    env: &Env,
    run: &trk_core::run::RunRecord,
) -> Result<Option<OriginalSlots>> {
    resolve_slots(&env.config, run)
}

fn resolve_slots(
    root: &trk_core::config::ConfigDir,
    run: &trk_core::run::RunRecord,
) -> Result<Option<OriginalSlots>> {
    let Some(worker) = &run.worker else {
        return Ok(None);
    };
    let (owner, name) = split(worker)?;
    let config = if let Some(id) = owner {
        let checkout = run
            .checkout
            .as_ref()
            .filter(|_| run.repository_id.as_deref() == Some(id))
            .ok_or_else(|| {
                Error::new(Code::InvalidState, "worker and original checkout disagree")
            })?;
        checkout.check_metadata()?;
        Schema2::for_repository(root, Path::new(&checkout.primary_root))?
    } else {
        Schema2::load(root)?
    };
    let slots = config
        .catalog
        .settings
        .workers
        .iter()
        .find(|(key, _)| key.as_str() == name && (owner.is_none() || config.user.is_some()))
        .map(|(_, worker)| worker.slots.get())
        .ok_or_else(|| {
            Error::new(
                Code::ConfigInvalid,
                format!("original worker {worker} is no longer configured"),
            )
        })?;
    Ok(Some(OriginalSlots {
        worker: slots,
        installation: config
            .catalog
            .settings
            .capacity
            .slots
            .map(std::num::NonZeroUsize::get),
    }))
}

pub(crate) struct OriginalSlots {
    pub worker: usize,
    pub installation: Option<usize>,
}
