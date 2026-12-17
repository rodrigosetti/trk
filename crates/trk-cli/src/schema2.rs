//! The installation manifest and optional, explicitly selected checkout overlay.

use std::collections::BTreeMap;
use std::path::Path;

use trk_agent::plan::Compiler;
use trk_core::config::{self, ConfigDir, UserConfig, View};
use trk_core::config_v2::catalog::Catalog;
use trk_core::config_v2::graph::ImportGraph;
use trk_core::config_v2::resources::BuiltinResources;
use trk_core::config_v2::{Grammar, detect_grammar};
use trk_core::content::FieldList;
use trk_core::error::{Code, Error, Result};

static PROVIDER: BuiltinResources = BuiltinResources;

pub(crate) struct Schema2 {
    pub user: Option<ImportGraph<'static>>,
    pub project: ImportGraph<'static>,
    pub catalog: Catalog,
    pub user_manifest: Option<std::path::PathBuf>,
}

fn invalid(error: impl std::fmt::Display) -> Error {
    Error::new(Code::ConfigInvalid, error.to_string())
}

fn read(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(invalid(format!("cannot read {}: {error}", path.display()))),
    }
}

fn graph(path: &Path) -> Result<ImportGraph<'static>> {
    let path = std::path::absolute(path)
        .map_err(|error| invalid(format!("cannot resolve {}: {error}", path.display())))?;
    ImportGraph::load(&path, &PROVIDER).map_err(invalid)
}

fn effective<T: Clone>(value: Option<&T>, name: &str) -> Result<T> {
    value
        .cloned()
        .ok_or_else(|| invalid(format!("unresolved setting '{name}'")))
}

impl Schema2 {
    /// Validate the installation manifest before opening mutable storage.
    pub(crate) fn load(config: &ConfigDir) -> Result<Self> {
        let path = config.path.join("config.toml");
        let text = read(&path)?.ok_or_else(|| {
            Error::new(
                Code::NotInstalled,
                format!("no trk config at {}", path.display()),
            )
        })?;
        Self::from_text(config, &text)
    }

    /// The installation is mandatory. Only the selected primary checkout can
    /// add another root; a broken link or unreadable file is not inheritance.
    pub(crate) fn for_repository(config: &ConfigDir, primary: &Path) -> Result<Self> {
        let Some(project) = Self::overlay(config, primary)? else {
            return Self::load(config);
        };
        let home = config.path.join("config.toml");
        let user = graph(&home)?;
        let catalog = Catalog::for_repository(&user, &project).map_err(invalid)?;
        Ok(Self {
            user: Some(user),
            project,
            catalog,
            user_manifest: Some(home),
        })
    }

    pub(crate) fn overlay(
        config: &ConfigDir,
        primary: &Path,
    ) -> Result<Option<ImportGraph<'static>>> {
        let path = primary.join(crate::env::DIR_NAME).join("config.toml");
        let home = config.path.join("config.toml");
        if path == home {
            return Ok(None);
        }
        match std::fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(None);
            }
            Err(error) => {
                return Err(invalid(format!(
                    "cannot inspect {}: {error}",
                    path.display()
                )));
            }
            Ok(_) => {}
        }
        graph(&path).map(Some)
    }

    pub(crate) fn from_text(config: &ConfigDir, text: &str) -> Result<Self> {
        let path = config.path.join("config.toml");
        Self::validate_version(&path, text)?;
        let project = ImportGraph::from_text(&std::path::absolute(&path)?, text, &PROVIDER)
            .map_err(invalid)?;
        let catalog = Catalog::resolve(None, &project).map_err(invalid)?;
        Ok(Self {
            user: None,
            project,
            catalog,
            user_manifest: Some(path),
        })
    }

    /// A version boundary, not an implicit conversion or a defaults fallback.
    pub(crate) fn validate_version(path: &Path, text: &str) -> Result<()> {
        match detect_grammar(path, text).map_err(invalid)? {
            Grammar::V2 => Ok(()),
            Grammar::Legacy => Err(invalid(format!(
                "{}: unsupported unversioned configuration; schema = 2 is required",
                path.display()
            ))
            .with_hint("author and review an explicit schema-2 manifest; legacy configuration is not automatically converted")),
        }
    }

    /// Refuse unsupported grammar before inspection opens storage, while leaving
    /// supported-but-invalid resource graphs available to upgrade diagnostics.
    pub(crate) fn validate_versions(config: &ConfigDir) -> Result<()> {
        let path = config.path.join("config.toml");
        Self::validate_version(&path, &std::fs::read_to_string(&path)?)
    }

    pub(crate) fn compiler(&self) -> Compiler<'_, 'static> {
        Compiler::new(&self.catalog, self.user.as_ref(), &self.project)
    }

    /// Project only the already-resolved ordinary settings. Resource privileges
    /// remain typed in the catalog.
    pub(crate) fn user_config(&self, has_repository: bool) -> Result<UserConfig> {
        let settings = &self.catalog.settings;
        let mut user = UserConfig {
            user: config::UserSection {
                email: settings.user.email.clone(),
            },
            issues: config::IssuesSection {
                // No active default means an explicit active type is required,
                // never a fallback to the legacy built-in issue type.
                default_type: self
                    .catalog
                    .default_for(has_repository)
                    .map(|field| field.value.clone())
                    .unwrap_or_default(),
            },
            claims: config::ClaimsSection {
                agent_lease: effective(settings.claims.agent_lease.as_ref(), "claims.agent_lease")?,
            },
            wait: config::WaitSection {
                chat_resume: effective(settings.wait.chat_resume.as_ref(), "wait.chat_resume")?,
            },
            check: config::CheckSection {
                concurrency: effective(settings.queue.concurrency.as_ref(), "queue.concurrency")?
                    .get(),
                pools: settings
                    .queue
                    .pools
                    .iter()
                    .map(|(name, limit)| (name.as_str().to_owned(), limit.get()))
                    .collect(),
                interval: effective(settings.queue.interval.as_ref(), "queue.interval")?,
                timeout: effective(settings.queue.timeout.as_ref(), "queue.timeout")?,
                max_wakes: effective(settings.queue.max_wakes.as_ref(), "queue.max_wakes")?,
                start_if_gone: effective(
                    settings.queue.start_if_gone.as_ref(),
                    "queue.start_if_gone",
                )?,
                gc: effective(settings.queue.gc.as_ref(), "queue.gc")?,
                gc_grace: effective(settings.queue.gc_grace.as_ref(), "queue.gc_grace")?,
            },
            run: config::RunSection {
                worktrees: effective(settings.run.worktrees.as_ref(), "run.worktrees")?,
                base: settings.run.base.clone(),
                verify: effective(settings.run.verify.as_ref(), "run.verify")?,
            },
            skill: config::SkillSection {
                path: effective(settings.skill.path.as_ref(), "skill.path")?,
                links: effective(settings.skill.links.as_ref(), "skill.links")?,
            },
            views: BTreeMap::new(),
            tags: settings.tags.clone(),
            workers: settings
                .workers
                .iter()
                .map(|(name, worker)| {
                    (
                        name.as_str().to_owned(),
                        config::Worker {
                            query: worker.query.clone(),
                            slots: worker.slots,
                            rex_routing: worker.rex_routing,
                        },
                    )
                })
                .collect(),
        };
        user.views = settings
            .views
            .iter()
            .map(|(name, view)| {
                (
                    name.as_str().to_owned(),
                    View {
                        query: view.query.clone().unwrap_or_default(),
                        fields: view.fields.clone(),
                        sort: view.sort.clone(),
                        limit: view.limit,
                    },
                )
            })
            .collect();

        Ok(user)
    }

    /// Filing-time snapshots use selectable catalog names, not definition names,
    /// exports, imports, or legacy resource filenames.
    pub(crate) fn type_fields(&self) -> Result<BTreeMap<String, FieldList>> {
        self.catalog
            .types
            .keys()
            .map(|name| Ok((name.clone(), self.type_field(name)?)))
            .collect()
    }

    pub(crate) fn type_field(&self, name: &str) -> Result<FieldList> {
        let active = self
            .catalog
            .types
            .get(name)
            .ok_or_else(|| invalid(format!("unknown active type '{name}'")))?;
        let definition = self
            .catalog
            .resources
            .types
            .get(&active.selection.value.identity)
            .ok_or_else(|| invalid(format!("missing definition for type '{name}'")))?;
        let fields = definition
            .fields
            .as_ref()
            .ok_or_else(|| invalid(format!("missing fields for type '{name}'")))?;
        Ok(FieldList {
            repository: definition.repository_policy(),
            fields: fields
                .value
                .iter()
                .map(|name| name.as_str().to_owned())
                .collect(),
            origin: serde_json::json!({
                "reference": active.selection.value,
                "selection_origins": active.selection.origins,
                "origins": fields.origins,
                "repository": {
                    "value": definition.repository_policy(),
                    "compatibility_default": definition.repository.is_none(),
                    "origins": definition.repository.as_ref().map_or(&[][..], |f| f.origins.as_slice()),
                },
                "lineage": definition.lineage,
            }),
        })
    }
}
