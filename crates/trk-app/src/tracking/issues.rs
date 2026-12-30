//! Authored issue changes, relationships and epic membership. Catalog selection
//! happens before the transaction; a stored destination is checked again in it.
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use trk_core::error::bad_args;
use trk_core::model::{BlockerMode, Issue};
use trk_core::ops::{Edit, NewIssue};
use trk_core::repository::{Checkout, Repository};
use trk_core::view::With;
use trk_core::{Code, Ctx, Error, Result, StoreOpts};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Read {
    MutationIssue {
        id: String,
        full: bool,
    },
    CreateEditor {
        repository: Option<Checkout>,
        issue_type: Option<String>,
    },
    EditEditor {
        id: String,
    },
    EditRepository {
        id: String,
    },
    Epics {
        all: bool,
        query: String,
        sort: Option<String>,
        limit: Option<usize>,
        repository: Option<Checkout>,
    },
}

/// Only project the field names and tag definitions needed by the editor.
#[derive(Serialize, Deserialize)]
pub struct EditorCatalog {
    pub fields: BTreeMap<String, Vec<String>>,
    pub tags: BTreeMap<String, String>,
}

impl EditorCatalog {
    #[must_use]
    pub fn new(opts: &StoreOpts, has_repository: bool) -> Self {
        Self {
            fields: opts
                .type_fields
                .iter()
                .flatten()
                .filter(|(_, ty)| ty.repository.allows(has_repository))
                .map(|(name, ty)| (name.clone(), ty.fields.clone()))
                .collect(),
            tags: opts.tags.clone(),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct CreateEditor {
    pub issue_type: String,
    pub label: Option<String>,
    pub catalog: EditorCatalog,
}

#[derive(Serialize, Deserialize)]
pub struct EditEditor {
    pub issue: Issue,
    pub repository: Option<Repository>,
    pub catalog: EditorCatalog,
}

// Keep ordered, potentially duplicate answers until domain validation. Creation
// through this command does not have the implicit follow-up lease side effect.
#[derive(Serialize, Deserialize)]
#[serde(remote = "NewIssue", deny_unknown_fields)]
struct Creation {
    id: Option<String>,
    repository: Option<Checkout>,
    title: String,
    description: String,
    answers: Option<Vec<(String, String)>>,
    priority: Option<String>,
    difficulty: Option<String>,
    issue_type: Option<String>,
    tags: BTreeSet<String>,
    epic: Option<String>,
    blocker_mode: BlockerMode,
    blocked_by: Vec<String>,
    blocks: Vec<String>,
    #[serde(skip)]
    followup_of: Option<String>,
}

// A missing property preserves the value. A present null explicitly clears it.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[allow(
    clippy::option_option,
    reason = "serde remote fields must match Edit and distinguish omitted, null and replacement values"
)]
#[derive(Serialize, Deserialize)]
#[serde(remote = "Edit", deny_unknown_fields)]
struct Patch {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    repository: Option<Option<Checkout>>,
    title: Option<String>,
    description: Option<String>,
    answers: Option<Vec<(String, String)>>,
    priority: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    difficulty: Option<Option<String>>,
    issue_type: Option<String>,
    tags: Option<BTreeSet<String>>,
    add_tags: BTreeSet<String>,
    remove_tags: BTreeSet<String>,
    clear_tags: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    epic: Option<Option<String>>,
    blocker_mode: Option<BlockerMode>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Create {
        #[serde(with = "Creation")]
        new: NewIssue,
    },
    Edit {
        id: String,
        #[serde(with = "Patch")]
        edit: Edit,
        /// Omitted for catalog-independent edits and explicit moves. Null
        /// protects an issue that had no repository when the editor opened.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "present"
        )]
        expected_repository: Option<Option<Box<Repository>>>,
    },
    DepAdd {
        blocker: String,
        blocked: String,
    },
    DepRemove {
        blocker: String,
        blocked: String,
    },
    Link {
        id: String,
        url: String,
        label: Option<String>,
    },
    Unlink {
        id: String,
        url: String,
    },
    EpicCreate {
        name: String,
        description: String,
    },
    EpicEdit {
        name: String,
        description: String,
    },
    EpicRename {
        old: String,
        new: String,
    },
    EpicArchive {
        name: String,
    },
}

#[must_use]
pub fn needs_stored(edit: &Edit) -> bool {
    edit.repository.is_none()
        && (edit.issue_type.is_some()
            || edit.answers.is_some()
            || edit.tags.is_some()
            || !edit.add_tags.is_empty())
}

#[must_use]
pub fn empty(edit: &Edit) -> bool {
    edit.repository.is_none()
        && !needs_stored(edit)
        && edit.title.is_none()
        && edit.description.is_none()
        && edit.priority.is_none()
        && edit.difficulty.is_none()
        && edit.epic.is_none()
        && edit.blocker_mode.is_none()
        && edit.remove_tags.is_empty()
        && !edit.clear_tags
}

/// # Errors
/// Returns an error if the issue or its associated repository cannot be loaded.
pub fn stored(c: &Ctx<'_>, id: &str) -> Result<(Issue, Option<Repository>)> {
    let issue = c.issue(id)?;
    let repository = issue
        .repository_id
        .as_deref()
        .map(|id| c.repository(id))
        .transpose()?;
    Ok((issue, repository))
}

/// # Errors
/// Returns an error if the stored association changed since the editor opened
/// or the issue or repository cannot be loaded.
pub fn checked_repository(
    c: &Ctx<'_>,
    id: &str,
    expected: Option<&Repository>,
) -> Result<Option<Repository>> {
    let (_, current) = stored(c, id)?;
    if current.as_ref() != expected {
        return Err(Error::new(
            Code::InvalidState,
            "repository changed during edit; retry with the current issue",
        ));
    }
    Ok(current)
}

impl Change {
    /// # Errors
    /// Rejects empty edits, stale repositories and invalid changes. Propagates
    /// failures to persist the change or read the resulting view.
    pub fn apply(self, c: &Ctx<'_>, shown: With) -> Result<Value> {
        match self {
            Self::Create { new } => {
                if let Some(checkout) = &new.repository {
                    checkout.check_metadata()?;
                }
                let id = c.create(new)?;
                c.show(&id, shown)
            }
            Self::Edit {
                id,
                edit,
                expected_repository,
            } => {
                if empty(&edit) {
                    return Err(bad_args("nothing to change"));
                }
                if let Some(destination) = &edit.repository {
                    if expected_repository.is_some() {
                        return Err(bad_args("a move uses the explicit destination catalog"));
                    }
                    if let Some(checkout) = destination {
                        checkout.check_metadata()?;
                    }
                } else if let Some(expected) = expected_repository {
                    if let Some(repo) = checked_repository(c, &id, expected.as_deref())? {
                        repo.checkout.check_metadata()?;
                    }
                } else if needs_stored(&edit) {
                    return Err(bad_args("a catalog edit requires the current repository"));
                }
                c.edit(&id, edit)?;
                c.show(&id, shown)
            }
            Self::DepAdd { blocker, blocked } => {
                let added = c.dep_add(&blocker, &blocked)?;
                Ok(json!({"blocker": blocker, "blocked": blocked, "added": added}))
            }
            Self::DepRemove { blocker, blocked } => {
                c.dep_rm(&blocker, &blocked)?;
                Ok(json!({"blocker": blocker, "blocked": blocked}))
            }
            Self::Link { id, url, label } => {
                let id = c.resolve_id(&id)?;
                let changed = c.link_add(&id, &url, label.as_deref())?;
                Ok(json!({"id": id, "changed": changed, "links": c.links(&id)?}))
            }
            Self::Unlink { id, url } => {
                let id = c.resolve_id(&id)?;
                c.link_rm(&id, &url)?;
                Ok(json!({"id": id, "links": c.links(&id)?}))
            }
            Self::EpicCreate { name, description } => {
                Ok(json!(c.create_epic(&name, &description)?))
            }
            Self::EpicEdit { name, description } => Ok(json!(c.edit_epic(&name, &description)?)),
            Self::EpicRename { old, new } => Ok(json!(c.rename_epic(&old, &new)?)),
            Self::EpicArchive { name } => Ok(json!(c.archive_epic(&name)?)),
        }
    }
}
