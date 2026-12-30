use trk_core::error::Result;

use crate::Cmd;
use crate::env::Env;
use crate::render::{Out, Renderer};

use super::{read_value, receipt::Receipt};
use crate::{editor, server};
use trk_app::tracking::issues::{Change, EditEditor, Read, empty, needs_stored};
use trk_core::error::bad_args;
use trk_core::ops::Edit;
use trk_core::repository::Checkout;

pub(super) fn run(
    env: &Env,
    cmd: Cmd,
    checkout: Option<Checkout>,
    renderer: &Renderer,
) -> Result<Out> {
    match cmd {
        Cmd::Edit {
            id,
            repo: _,
            clear_repo,
            title,
            description,
            fields,
            priority,
            difficulty,
            clear_difficulty,
            issue_type,
            epic,
            clear_epic,
            add_tags,
            remove_tags,
            clear_tags,
            blocker_mode,
            dry_run,
            full,
        } => edit(
            env,
            id,
            Edit {
                repository: if clear_repo {
                    Some(None)
                } else {
                    checkout.map(Some)
                },
                title,
                description: description.as_deref().map(read_value).transpose()?,
                answers: super::fields::parse_answers(fields)?,
                priority,
                difficulty: if clear_difficulty {
                    Some(None)
                } else {
                    difficulty.map(Some)
                },
                issue_type,
                epic: if clear_epic {
                    Some(None)
                } else {
                    epic.map(Some)
                },
                tags: None,
                add_tags: add_tags.into_iter().collect(),
                remove_tags: remove_tags.into_iter().collect(),
                clear_tags,
                blocker_mode: blocker_mode
                    .as_deref()
                    .map(super::blocker_mode)
                    .transpose()?,
            },
            dry_run,
            Receipt { renderer, full },
        ),
        _ => unreachable!(),
    }
}

fn edit(env: &Env, id: String, e: Edit, dry_run: bool, receipt: Receipt<'_>) -> Result<Out> {
    env.actor()?;
    let render = |data| {
        if dry_run {
            receipt.issue(data, "Would edit", "proposed, not saved")
        } else {
            receipt.issue(data, "Edited", "saved")
        }
    };
    if !empty(&e) {
        let expected_repository = if needs_stored(&e) {
            Some(server::read(env, Read::EditRepository { id: id.clone() })?)
        } else {
            None
        };
        return server::write(
            env,
            Change::Edit {
                id,
                edit: e,
                expected_repository,
            },
            dry_run,
        )
        .map(render);
    }
    let EditEditor {
        issue: cur,
        repository,
        catalog,
    } = server::read(env, Read::EditEditor { id: id.clone() })?;
    if !editor::is_tty() {
        return Err(bad_args("nothing to change").with_hint(
            "pass --repo PATH, --clear-repo, -t TITLE, -d DESCRIPTION, --field NAME=TEXT, -p PRIORITY, --difficulty small|standard|hard, --clear-difficulty, --type NAME, --epic NAME, --clear-epic, --add-tag NAME, --remove-tag NAME, --clear-tags or --blocker-mode all|any",
        ));
    }
    let doc = editor::Doc {
        title: cur.title.clone(),
        priority: cur.priority.clone(),
        issue_type: cur.issue_type.clone(),
        epic: cur.epic.clone().unwrap_or_default(),
        difficulty: cur.difficulty.clone().unwrap_or_default(),
        tags: cur.tags.clone(),
        description: cur.description.clone(),
        answers: match &cur.content {
            trk_core::content::IssueContent::Fields {
                fields, answers, ..
            } => Some(
                fields
                    .iter()
                    .map(|name| (name.clone(), answers[name].clone()))
                    .collect(),
            ),
            trk_core::content::IssueContent::LegacyDescription { .. } => None,
        },
    };
    let target = editor::Target::Edit(repository.as_ref());
    let v = editor::edit_loop(&catalog, &doc, target, |d| {
        if d.answers.is_some() && !d.description.is_empty() {
            return Err(bad_args("named answers replace the generic description")
                .with_hint("preserve needed legacy text in the named fields, then explicitly remove the body below +++"));
        }
        let edit = Edit {
            title: Some(d.title),
            description: d.answers.is_none().then_some(d.description),
            answers: (d.answers != doc.answers || d.issue_type.trim() != cur.issue_type)
                .then_some(d.answers)
                .flatten(),
            priority: Some(d.priority),
            difficulty: {
                let difficulty = (!d.difficulty.trim().is_empty()).then_some(d.difficulty);
                (difficulty != cur.difficulty).then_some(difficulty)
            },
            issue_type: (d.issue_type.trim() != cur.issue_type).then_some(d.issue_type),
            epic: {
                let epic = (!d.epic.trim().is_empty()).then(|| d.epic.trim().to_string());
                (epic != cur.epic).then_some(epic)
            },
            blocker_mode: None,
            tags: (d.tags != cur.tags).then_some(d.tags),
            ..Default::default()
        };
        server::write(
            env,
            Change::Edit {
                id: id.clone(),
                edit,
                expected_repository: Some(repository.clone().map(Box::new)),
            },
            dry_run,
        )
    })?;
    Ok(render(v))
}
