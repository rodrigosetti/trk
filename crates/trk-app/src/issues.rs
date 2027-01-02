//! Human issue operations. Discovery is host-selected; requests never supply
//! store options, actor identity, Git metadata or force flags.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use trk_core::config_v2::RepositoryPolicy;
use trk_core::error::bad_args;
use trk_core::model::{BlockerMode, State};
use trk_core::ops::{ClaimOpts, Edit, NewIssue};
use trk_core::repository::Checkout;
use trk_core::view::{IssueView, With};
use trk_core::{Code, Ctx, Error, Result, Store, StoreOpts};

fn fingerprint(value: &impl Serialize) -> Result<String> {
    let digest = Sha256::digest(serde_json::to_vec(value)?);
    Ok(data_encoding::HEXLOWER.encode(&digest))
}

#[derive(Serialize)]
pub struct VersionedIssue {
    #[serde(flatten)]
    issue: IssueView,
    revision: String,
}

impl VersionedIssue {
    /// Follow exactly the same canonical and historical mentions as the terminal.
    ///
    /// # Errors
    /// Propagates lookup failures while resolving references in issue text and notes.
    pub fn references(&self, c: &Ctx<'_>) -> Result<Vec<trk_core::mentions::IssueReference>> {
        use trk_core::content::IssueContent;
        let issue = &self.issue;
        let mut references = Vec::new();
        let mut seen = BTreeSet::new();
        let mut collect = |text: &str| -> Result<()> {
            for reference in c.issue_references(&issue.id, text)? {
                if reference.resolved && seen.insert(reference.id.clone()) {
                    references.push(reference);
                }
            }
            Ok(())
        };
        match &issue.content {
            IssueContent::LegacyDescription { text } => collect(text)?,
            IssueContent::Fields { answers, .. } => {
                for text in answers.values() {
                    collect(text)?;
                }
            }
        }
        for note in issue.notes.as_deref().unwrap_or_default() {
            if let Some(body) = note["body"].as_str() {
                collect(body)?;
            }
        }
        Ok(references)
    }
}

/// Compute the browser revision from a view loaded with dependencies in this
/// transaction. The event cursor catches changes within a single clock tick
/// and ABA; related records also capture epic renames, moves and blocker state.
///
/// # Errors
/// Returns an error if the event cursor or fingerprint cannot be computed.
pub fn revision(c: &Ctx, issue: &IssueView) -> Result<String> {
    let seq: i64 = c.conn.query_row(
        "SELECT coalesce(max(seq), 0) FROM event WHERE issue_id = ?1",
        [&issue.id],
        |row| row.get(0),
    )?;
    fingerprint(&(&issue.id, seq, &issue.epic, &issue.repository, &issue.deps))
}

/// Read issue details and the revision needed for a subsequent guarded change.
///
/// # Errors
/// Returns an error if the issue, related records or revision cannot be retrieved.
pub fn inspect(c: &Ctx, id: &str) -> Result<VersionedIssue> {
    let issue = crate::detail(
        c,
        id,
        With {
            deps: true,
            notes: true,
            events: true,
            claims: true,
        },
    )?;
    Ok(VersionedIssue {
        revision: revision(c, &issue)?,
        issue,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub checkout: Option<String>,
}

fn discover(path: &str) -> Result<Checkout> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err(bad_args("select an absolute checkout path"));
    }
    Checkout::discover(path)
}

#[derive(Serialize)]
struct IssueType<'a> {
    name: &'a str,
    fields: &'a [String],
    repository: &'a RepositoryPolicy,
}

#[derive(Serialize)]
pub struct Discovery<'a> {
    checkout: Option<&'a str>,
    catalog: &'a str,
    default_type: &'a str,
    types: Vec<IssueType<'a>>,
    tags: Vec<&'a String>,
    epics: Vec<String>,
}

pub struct Catalog {
    checkout: Option<Checkout>,
    opts: StoreOpts,
    token: String,
}

impl Catalog {
    fn load(
        checkout: Option<Checkout>,
        load: impl FnOnce(Option<&Checkout>) -> Result<StoreOpts>,
    ) -> Result<Self> {
        let opts = load(checkout.as_ref())?;
        let token = fingerprint(&(
            &checkout,
            &opts.default_type,
            &opts.type_fields,
            &opts.tags,
            &opts.issue_prefix,
        ))?;
        Ok(Self {
            checkout,
            opts,
            token,
        })
    }

    /// # Errors
    /// Returns an error for a relative or undiscoverable checkout, or if the
    /// selected catalog cannot be loaded or fingerprinted.
    pub fn select(
        selection: Selection,
        load: impl FnOnce(Option<&Checkout>) -> Result<StoreOpts>,
    ) -> Result<Self> {
        Self::load(
            selection.checkout.map(|path| discover(&path)).transpose()?,
            load,
        )
    }

    /// # Errors
    /// Returns an error if the checkout cannot be identified, the catalog has
    /// no resolved issue types, or active epics cannot be read.
    pub fn describe(&self, c: &Ctx) -> Result<Discovery<'_>> {
        if let Some(checkout) = &self.checkout {
            c.repository_id(checkout)?;
        }
        let types = self.opts.type_fields.as_ref().ok_or_else(|| {
            Error::new(Code::ConfigInvalid, "catalog has no resolved issue types")
        })?;
        Ok(Discovery {
            checkout: self.checkout.as_ref().map(|r| r.primary_root.as_str()),
            catalog: &self.token,
            default_type: &self.opts.default_type,
            types: types
                .iter()
                .map(|(name, ty)| IssueType {
                    name,
                    fields: &ty.fields,
                    repository: &ty.repository,
                })
                .collect(),
            tags: self.opts.tags.keys().collect(),
            epics: c.epics(false)?.into_iter().map(|e| e.name).collect(),
        })
    }

    fn context<'a>(&'a self, c: &'a Ctx, token: &str) -> Result<Ctx<'a>> {
        if self.token != token {
            return Err(Error::new(
                Code::StaleCatalog,
                "reload the destination catalog",
            ));
        }
        if let Some(checkout) = &self.checkout {
            checkout.check_metadata()?;
        }
        Ok(Ctx {
            opts: &self.opts,
            actor: c.actor.clone(),
            ..*c
        })
    }
}

// Do not silently accept the last of two answers for the same field.
#[derive(Serialize)]
pub struct Answers(BTreeMap<String, String>);

impl<'de> Deserialize<'de> for Answers {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Answers;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("named text answers")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                mut map: M,
            ) -> std::result::Result<Answers, M::Error> {
                let mut answers = BTreeMap::new();
                while let Some((key, value)) = map.next_entry()? {
                    if answers.insert(key, value).is_some() {
                        return Err(serde::de::Error::custom("duplicate field"));
                    }
                }
                Ok(Answers(answers))
            }
        }
        d.deserialize_map(Visitor)
    }
}

impl Answers {
    fn pairs(&self) -> Vec<(String, String)> {
        self.0.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum IssueChange {
    Create {
        catalog: String,
        checkout: Option<String>,
        title: String,
        #[serde(rename = "type")]
        issue_type: Option<String>,
        answers: Option<Answers>,
        priority: Option<String>,
        difficulty: Option<String>,
        epic: Option<String>,
        #[serde(default)]
        tags: BTreeSet<String>,
        #[serde(default)]
        blocker_mode: BlockerMode,
        #[serde(default)]
        blocked_by: Vec<String>,
        #[serde(default)]
        blocks: Vec<String>,
    },
    Edit {
        issue: String,
        revision: String,
        catalog: String,
        checkout: Option<String>,
        title: Option<String>,
        #[serde(rename = "type")]
        issue_type: Option<String>,
        answers: Option<Answers>,
        priority: Option<String>,
        difficulty: Option<String>,
        epic: Option<String>,
        tags: Option<BTreeSet<String>>,
        blocker_mode: Option<BlockerMode>,
    },
    Link {
        issue: String,
        revision: String,
        url: String,
        label: Option<String>,
    },
    Unlink {
        issue: String,
        revision: String,
        url: String,
    },
    Dependency {
        issue: String,
        revision: String,
        blocker: String,
        remove: bool,
    },
    Claim {
        issue: String,
        revision: String,
    },
    Release {
        issue: String,
        revision: String,
        message: Option<String>,
    },
    Close {
        issue: String,
        revision: String,
        abandoned: bool,
        message: Option<String>,
    },
    Reopen {
        issue: String,
        revision: String,
        message: Option<String>,
    },
}

#[derive(Serialize)]
pub struct Preview {
    state: State,
    ready: bool,
    title: String,
}

impl IssueChange {
    pub(crate) fn resolve(
        &self,
        store: &Store,
        load: impl FnOnce(Option<&Checkout>) -> Result<StoreOpts>,
    ) -> Result<Option<Catalog>> {
        let checkout = match self {
            Self::Create { checkout, .. } => checkout.as_deref().map(discover).transpose()?,
            Self::Edit {
                checkout: Some(path),
                ..
            } => (!path.is_empty()).then(|| discover(path)).transpose()?,
            Self::Edit {
                issue,
                checkout: None,
                ..
            } => store.read(None, |c| {
                c.issue(issue)?
                    .repository_id
                    .map(|id| Ok(c.repository(&id)?.checkout))
                    .transpose()
            })?,
            _ => return Ok(None),
        };
        Catalog::load(checkout, load).map(Some)
    }

    /// Apply the change in a transaction that rolls back after inspection.
    ///
    /// # Errors
    /// Returns an error if catalog discovery, session or revision checks,
    /// the proposed change, or the resulting issue lookup fails.
    pub fn preview(
        &self,
        store: &mut Store,
        actor: &str,
        load: impl FnOnce(Option<&Checkout>) -> Result<StoreOpts>,
        check_session: impl FnOnce() -> Result<()>,
    ) -> Result<Preview> {
        let catalog = self.resolve(store, load)?;
        store.opts.run_authority = None;
        store.write(actor, true, |c| {
            check_session()?;
            let id = self.apply(c, catalog.as_ref())?;
            let issue = c.issue(&id)?;
            let ready = c.derived(&issue, &c.edges(&id, false)?, &[]).ready;
            Ok(Preview {
                state: issue.state,
                ready,
                title: issue.title,
            })
        })
    }

    pub(crate) fn apply(&self, c: &Ctx, selected: Option<&Catalog>) -> Result<String> {
        let require_catalog = || {
            selected.ok_or_else(|| Error::new(Code::StaleCatalog, "reload the destination catalog"))
        };
        let (id, expected) = match self {
            Self::Create {
                catalog,
                title,
                issue_type,
                answers,
                priority,
                difficulty,
                epic,
                tags,
                blocker_mode,
                blocked_by,
                blocks,
                ..
            } => {
                let selected = require_catalog()?;
                return selected.context(c, catalog)?.create(NewIssue {
                    repository: selected.checkout.clone(),
                    title: title.clone(),
                    issue_type: issue_type.clone(),
                    answers: answers.as_ref().map(Answers::pairs),
                    priority: priority.clone(),
                    difficulty: difficulty.clone(),
                    epic: epic.clone(),
                    tags: tags.clone(),
                    blocker_mode: *blocker_mode,
                    blocked_by: blocked_by.clone(),
                    blocks: blocks.clone(),
                    ..Default::default()
                });
            }
            Self::Edit {
                issue, revision, ..
            }
            | Self::Link {
                issue, revision, ..
            }
            | Self::Unlink {
                issue, revision, ..
            }
            | Self::Dependency {
                issue, revision, ..
            }
            | Self::Claim { issue, revision }
            | Self::Release {
                issue, revision, ..
            }
            | Self::Close {
                issue, revision, ..
            }
            | Self::Reopen {
                issue, revision, ..
            } => (issue, revision),
        };
        let current = checked_issue(c, id, expected)?;
        match self {
            Self::Create { .. } => unreachable!(),
            Self::Edit {
                catalog,
                checkout,
                title,
                issue_type,
                answers,
                priority,
                difficulty,
                epic,
                tags,
                blocker_mode,
                ..
            } => {
                let selected = require_catalog()?;
                if checkout.is_none()
                    && current.repository.as_ref().map(|r| &r.checkout)
                        != selected.checkout.as_ref()
                {
                    return Err(Error::new(
                        Code::StaleIssue,
                        "repository changed during edit",
                    ));
                }
                let optional = |s: &String| (!s.is_empty()).then(|| s.clone());
                selected.context(c, catalog)?.edit(
                    id,
                    Edit {
                        repository: checkout.as_ref().map(|_| selected.checkout.clone()),
                        title: title.clone(),
                        issue_type: issue_type.clone(),
                        answers: answers.as_ref().map(Answers::pairs),
                        priority: priority.clone(),
                        difficulty: difficulty.as_ref().map(optional),
                        epic: epic.as_ref().map(optional),
                        tags: tags.clone(),
                        blocker_mode: *blocker_mode,
                        ..Default::default()
                    },
                )?;
            }
            Self::Link { url, label, .. } => {
                c.link_add(id, url, label.as_deref())?;
            }
            Self::Unlink { url, .. } => c.link_rm(id, url)?,
            Self::Dependency {
                blocker, remove, ..
            } => {
                if *remove {
                    c.dep_rm(blocker, id)?;
                } else {
                    c.dep_add(blocker, id)?;
                }
            }
            Self::Claim { .. } => {
                c.claim(id, ClaimOpts::default())?;
            }
            Self::Release { message, .. } => c.release_claim(id, false, message.as_deref())?,
            Self::Close {
                abandoned, message, ..
            } => c.close(
                id,
                if *abandoned { "abandoned" } else { "done" },
                message.as_deref(),
                false,
            )?,
            Self::Reopen { message, .. } => c.reopen(id, message.as_deref())?,
        }
        Ok(current.id)
    }
}

/// Reload the issue and dependencies only if its browser revision still matches.
///
/// # Errors
/// Returns an error for a stale revision or an unreadable issue.
pub fn checked_issue(c: &Ctx, id: &str, expected: &str) -> Result<IssueView> {
    let current = crate::detail(
        c,
        id,
        With {
            deps: true,
            ..Default::default()
        },
    )?;
    if revision(c, &current)? != expected {
        return Err(Error::new(Code::StaleIssue, "review the current issue"));
    }
    Ok(current)
}
