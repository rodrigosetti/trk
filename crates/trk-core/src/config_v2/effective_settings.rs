//! Ordinary settings resolve only the explicitly selected roots, never imports.
//!
//! Launcher profiles replace whole records: a higher layer must repeat every
//! operation it wants to retain, rather than inherit hidden executable authority.
//! Views retain the legacy per-key settings convention; their list fields still
//! replace whole lists. No arbitrary TOML/JSON merge participates in resolution.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use super::graph::{ImportGraph, SourceLocation};
use super::{Name, settings};
use crate::config;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum SettingOrigin {
    Builtin,
    Source(SourceLocation),
}

/// Resolved settings, retaining optionality only where no effective value exists.
/// Launcher operations/driver and unconfigured view fields can remain absent.
/// Filing defaults stay absent unless authored; composition selection and
/// repository policy, not legacy defaults, supply any fallback.
#[derive(Debug, Clone)]
pub struct EffectiveSettings {
    pub user: settings::User,
    pub issues: settings::Issues,
    pub claims: settings::Claims,
    pub wait: settings::Wait,
    pub queue: settings::Queue,
    pub capacity: settings::Capacity,
    pub run: settings::Run,
    pub skill: settings::Skill,
    pub launcher: settings::Launcher,
    pub views: BTreeMap<Name, settings::View>,
    pub workers: BTreeMap<Name, settings::Worker>,
    pub tags: BTreeMap<String, String>,
    /// Field paths map to oldest-to-newest default/replacement origins. A whole
    /// launcher record replacement also records the source that cleared a field.
    pub provenance: BTreeMap<Vec<String>, Vec<SettingOrigin>>,
}

// Enumerating the strict typed model keeps omissions distinct from false, zero,
// empty strings and empty lists, without a generic recursive merge convention.
macro_rules! fields {
    ($apply:ident) => {
        $apply!(user, email);
        $apply!(issues, default_type, default_type_without_repository);
        $apply!(claims, agent_lease);
        $apply!(wait, chat_resume);
        $apply!(
            queue,
            interval,
            timeout,
            max_wakes,
            start_if_gone,
            gc,
            gc_grace
        );
        $apply!(run, worktrees, base, verify);
        $apply!(skill, path, links);
        $apply!(launcher, send_delay, send_retries, send_retry_delay);
    };
}

impl EffectiveSettings {
    #[must_use]
    pub fn resolve(user: Option<&ImportGraph<'_>>, project: &ImportGraph<'_>) -> Self {
        let mut effective = Self::builtins();
        if let Some(user) = user {
            effective.apply(user);
            // Issue prefixes are checkout-local, never inherited from the installation.
            if let Some(prefix) = &project.manifest(&project.root).issues.prefix {
                effective.issues.prefix = Some(prefix.clone());
                effective.record(project, &["issues", "prefix"]);
            }
        }
        effective.apply(project);
        // A standalone root is the installation; with a checkout, the user
        // root is the installation. Never overlay its budget per repository.
        let installation = user.unwrap_or(project);
        if let Some(slots) = installation.manifest(&installation.root).capacity.slots {
            effective.capacity.slots = Some(slots);
            effective.record(installation, &["capacity", "slots"]);
        }
        let queue = &installation.manifest(&installation.root).queue;
        if let Some(limit) = queue.concurrency {
            effective.queue.concurrency = Some(limit);
            effective.record(installation, &["queue", "concurrency"]);
        }
        for (name, limit) in &queue.pools {
            effective.queue.pools.insert(name.clone(), *limit);
            effective.record(installation, &["queue", "pools", name.as_str()]);
        }
        for (name, worker) in &project.manifest(&project.root).workers {
            effective.workers.insert(name.clone(), worker.clone());
            effective.record(project, &["workers", name.as_str()]);
        }
        for (name, description) in &project.manifest(&project.root).tags {
            effective.tags.insert(name.clone(), description.clone());
            effective.record(project, &["tags", name]);
        }
        effective.finish_launcher_defaults(project);
        effective
    }

    fn builtins() -> Self {
        let claims = config::ClaimsSection::default();
        let wait = config::WaitSection::default();
        let queue = config::CheckSection::default();
        let run = config::RunSection::default();
        let skill = config::SkillSection::default();
        let mut effective = Self {
            user: settings::User::default(),
            issues: settings::Issues::default(),
            claims: settings::Claims {
                agent_lease: Some(claims.agent_lease),
            },
            wait: settings::Wait {
                chat_resume: Some(wait.chat_resume),
            },
            queue: settings::Queue {
                concurrency: NonZeroUsize::new(queue.concurrency),
                pools: config::DEFAULT_POOLS
                    .into_iter()
                    .map(|(name, limit)| (Name(name.into()), limit))
                    .collect(),
                interval: Some(queue.interval),
                timeout: Some(queue.timeout),
                max_wakes: Some(queue.max_wakes),
                start_if_gone: Some(queue.start_if_gone),
                gc: Some(queue.gc),
                gc_grace: Some(queue.gc_grace),
            },
            capacity: settings::Capacity::default(),
            run: settings::Run {
                worktrees: Some(run.worktrees),
                base: run.base,
                verify: Some(run.verify),
            },
            skill: settings::Skill {
                path: Some(skill.path),
                links: Some(skill.links),
            },
            launcher: settings::Launcher {
                // These fallbacks live in trk-cli's launch/send implementation.
                send_delay: Some(5),
                send_retries: Some(10),
                send_retry_delay: Some(3),
                ..settings::Launcher::default()
            },
            views: BTreeMap::new(),
            workers: BTreeMap::new(),
            tags: BTreeMap::new(),
            provenance: BTreeMap::new(),
        };
        macro_rules! mark_builtin {
            ($table:ident, $($field:ident),+) => {
                $(effective.provenance.insert(
                    path(&[stringify!($table), stringify!($field)]),
                    vec![SettingOrigin::Builtin],
                );)+
            };
        }
        fields!(mark_builtin);
        mark_builtin!(queue, concurrency);
        for pool in effective.queue.pools.keys() {
            effective.provenance.insert(
                path(&["queue", "pools", pool.as_str()]),
                vec![SettingOrigin::Builtin],
            );
        }
        mark_builtin!(capacity, slots);
        effective
            .provenance
            .insert(path(&["launcher", "use"]), vec![SettingOrigin::Builtin]);
        effective
    }

    fn apply(&mut self, graph: &ImportGraph<'_>) {
        let manifest = graph.manifest(&graph.root);
        macro_rules! replace {
            ($table:ident, $($field:ident),+) => {
                $(if let Some(value) = &manifest.$table.$field {
                    self.$table.$field = Some(value.clone());
                    self.record(graph, &[stringify!($table), stringify!($field)]);
                })+
            };
        }
        fields!(replace);
        if let Some(value) = &manifest.launcher.use_profiles {
            self.launcher.use_profiles = Some(value.clone());
            self.record(graph, &["launcher", "use"]);
        }
        for (name, profile) in &manifest.launcher.profiles {
            let record = ["launcher", "profiles", name.as_str()];
            self.record(graph, &record);
            // Record omitted fields too: replacing the record clears operations
            // and restores builtin profile defaults, not the previous record.
            macro_rules! replace_profile_fields {
                ($($field:ident),+) => {
                    $(self.provenance.entry(path(&[
                        "launcher", "profiles", name.as_str(), stringify!($field),
                    ])).or_insert_with(|| vec![SettingOrigin::Builtin]).push(
                        SettingOrigin::Source(if profile.$field.is_some() {
                            graph.location(
                                &graph.root,
                                &["launcher", "profiles", name.as_str(), stringify!($field)],
                            )
                        } else {
                            graph.location(&graph.root, &record)
                        }),
                    );)+
                };
            }
            replace_profile_fields!(
                name,
                name_chars,
                name_max,
                driver,
                server,
                available,
                start,
                start_output,
                attach,
                send,
                exists,
                focus,
                close,
                rename,
                send_delay,
                send_retries,
                send_retry_delay
            );
            self.launcher.profiles.insert(name.clone(), profile.clone());
        }
        for (name, view) in &manifest.views {
            self.record(graph, &["views", name.as_str()]);
            let effective = self.views.entry(name.clone()).or_default();
            macro_rules! replace_view_fields {
                ($($field:ident),+) => {
                    $(
                        let chain = self.provenance.entry(path(&[
                            "views", name.as_str(), stringify!($field),
                        ])).or_insert_with(|| vec![SettingOrigin::Builtin]);
                        if let Some(value) = &view.$field {
                            effective.$field = Some(value.clone());
                            chain.push(SettingOrigin::Source(graph.location(
                                &graph.root, &["views", name.as_str(), stringify!($field)],
                            )));
                        }
                    )+
                };
            }
            replace_view_fields!(query, fields, sort, limit);
        }
    }

    fn record(&mut self, graph: &ImportGraph<'_>, field: &[&str]) {
        self.provenance
            .entry(path(field))
            .or_default()
            .push(SettingOrigin::Source(graph.location(&graph.root, field)));
    }

    fn finish_launcher_defaults(&mut self, project: &ImportGraph<'_>) {
        for (name, profile) in &mut self.launcher.profiles {
            profile.name.get_or_insert_with(|| "trk-{id}".into());
            profile.name_chars.get_or_insert_with(|| "a-z0-9_-".into());
            profile.name_max.get_or_insert(32);
            profile
                .start_output
                .get_or_insert(settings::StartOutput::Line);
            // Profile values override the final global timing settings, even if
            // the profile and global setting came from different root layers.
            macro_rules! inherit_timing {
                ($($field:ident),+) => {
                    $(if profile.$field.is_none() {
                        profile.$field = self.launcher.$field;
                        let field = path(&[
                            "launcher", "profiles", name.as_str(), stringify!($field),
                        ]);
                        let mut chain = self.provenance.remove(&field).unwrap_or_else(|| vec![SettingOrigin::Builtin]);
                        // Global settings form the fallback before profile
                        // replacements; retain both origin chains.
                        chain.splice(1..1, self.provenance.get(&path(&[
                            "launcher", stringify!($field),
                        ])).into_iter().flatten().skip(1).cloned());
                        // Interleave global/profile replacements by layer, not
                        // by the order in which fallback chains were assembled.
                        chain.sort_by_key(|origin| match origin {
                            SettingOrigin::Builtin => 0,
                            SettingOrigin::Source(origin) if origin.bundle == project.root => 2,
                            SettingOrigin::Source(_) => 1,
                        });
                        self.provenance.insert(field, chain);
                    })+
                };
            }
            inherit_timing!(send_delay, send_retries, send_retry_delay);
        }
    }
}

#[must_use]
pub fn resolve_settings(
    user: Option<&ImportGraph<'_>>,
    project: &ImportGraph<'_>,
) -> EffectiveSettings {
    EffectiveSettings::resolve(user, project)
}

fn path(field: &[&str]) -> Vec<String> {
    field.iter().map(|part| (*part).to_owned()).collect()
}
