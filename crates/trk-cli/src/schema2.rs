//! Explicit schema-2 roots and their resolved catalog, separate from legacy lookup.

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

pub struct Schema2 {
    pub user: Option<ImportGraph<'static>>,
    pub project: ImportGraph<'static>,
    pub catalog: Catalog,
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

fn effective<T: Clone>(value: &Option<T>) -> T {
    value
        .as_ref()
        .expect("resolved ordinary settings supply builtin defaults")
        .clone()
}

impl Schema2 {
    /// The project root alone selects the grammar. An unversioned project keeps
    /// its existing legacy settings and whole-file resource lookup unchanged.
    pub fn load(config: &ConfigDir) -> Result<Option<Self>> {
        let path = config.path.join("config.toml");
        let Some(text) = read(&path)? else {
            // Leave the legacy not-installed diagnostic to ConfigDir.
            return Ok(None);
        };
        if detect_grammar(&path, &text).map_err(invalid)? == Grammar::Legacy {
            return Ok(None);
        }
        let user = if let Some(root) = &config.user_path {
            let path = root.join("config.toml");
            match read(&path)? {
                None => None,
                Some(text) => match detect_grammar(&path, &text).map_err(invalid)? {
                    Grammar::V2 => Some(graph(&path)?),
                    Grammar::Legacy => {
                        let table: toml::Table = toml::from_str(&text).map_err(invalid)?;
                        if !table.is_empty() {
                            return Err(invalid(format!(
                                "{}: unversioned user configuration cannot be combined with a schema-2 project",
                                path.display()
                            ))
                            .with_hint("explicitly migrate the user config.toml to schema = 2; legacy resources and launcher profiles are not automatically converted"));
                        }
                        None
                    }
                },
            }
        } else {
            None
        };
        let project = graph(&path)?;
        let catalog = Catalog::resolve(user.as_ref(), &project).map_err(invalid)?;
        Ok(Some(Self {
            user,
            project,
            catalog,
        }))
    }

    pub fn compiler(&self) -> Compiler<'_, 'static> {
        Compiler::new(&self.catalog, self.user.as_ref(), &self.project)
    }

    /// Project only the already-resolved ordinary settings. Resource privileges
    /// remain typed in the catalog and are never passed through the legacy merge.
    pub fn user_config(&self) -> Result<UserConfig> {
        let settings = &self.catalog.settings;
        let mut user = UserConfig {
            user: config::UserSection {
                email: settings.user.email.clone(),
            },
            issues: config::IssuesSection {
                prefix: effective(&settings.issues.prefix),
                // No active default means an explicit active type is required,
                // never a fallback to the legacy built-in issue type.
                default_type: self
                    .catalog
                    .default_type
                    .as_ref()
                    .map(|field| field.value.clone())
                    .unwrap_or_default(),
            },
            claims: config::ClaimsSection {
                agent_lease: effective(&settings.claims.agent_lease),
            },
            wait: config::WaitSection {
                chat_resume: effective(&settings.wait.chat_resume),
            },
            check: config::CheckSection {
                interval: effective(&settings.queue.interval),
                timeout: effective(&settings.queue.timeout),
                max_wakes: effective(&settings.queue.max_wakes),
                gc: effective(&settings.queue.gc),
                gc_grace: effective(&settings.queue.gc_grace),
            },
            run: config::RunSection {
                worktrees: effective(&settings.run.worktrees),
                base: settings.run.base.clone(),
                verify: effective(&settings.run.verify),
                // Schema-2 landing is a catalog binding, not a scalar setting.
                landing: String::new(),
            },
            skill: config::SkillSection {
                path: effective(&settings.skill.path),
                links: effective(&settings.skill.links),
            },
            launcher: None,
            harness: BTreeMap::new(),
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

        // Lifecycle operations use the recorded named launcher. Flatten only
        // the typed, whole-record-resolved profiles into their legacy shape.
        let launcher = &settings.launcher;
        let mut profiles = toml::Table::new();
        if let Some(names) = &launcher.use_profiles {
            profiles.insert(
                "use".into(),
                toml::Value::Array(
                    names
                        .iter()
                        .map(|name| toml::Value::String(name.as_str().to_owned()))
                        .collect(),
                ),
            );
        }
        for (name, profile) in &launcher.profiles {
            profiles.insert(
                name.as_str().to_owned(),
                toml::Value::try_from(profile).map_err(invalid)?,
            );
        }
        macro_rules! timing {
            ($($field:ident),+) => {
                $(if let Some(value) = launcher.$field {
                    profiles.insert(
                        stringify!($field).into(),
                        toml::Value::try_from(value).map_err(invalid)?,
                    );
                })+
            };
        }
        timing!(send_delay, send_retries, send_retry_delay);
        user.launcher = Some(toml::Value::Table(profiles));
        Ok(user)
    }

    /// Filing-time snapshots use selectable catalog names, not definition names,
    /// exports, imports, or legacy resource filenames.
    pub fn type_fields(&self) -> BTreeMap<String, FieldList> {
        self.catalog
            .types
            .keys()
            .map(|name| (name.clone(), self.type_field(name).expect("active type")))
            .collect()
    }

    pub fn type_field(&self, name: &str) -> Option<FieldList> {
        let active = self.catalog.types.get(name)?;
        let definition = &self.catalog.resources.types[&active.selection.value.identity];
        let fields = definition
            .fields
            .as_ref()
            .expect("resolved active types declare or inherit fields");
        Some(FieldList {
            fields: fields
                .value
                .iter()
                .map(|name| name.as_str().to_owned())
                .collect(),
            origin: serde_json::json!({
                "reference": active.selection.value,
                "selection_origins": active.selection.origins,
                "origins": fields.origins,
                "lineage": definition.lineage,
            }),
        })
    }
}
