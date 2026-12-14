use trk_core::error::Result;

use crate::Cmd;
use crate::env::Env;
use crate::render::Out;

use super::{SHOWN, read_value};
use crate::editor;
use trk_core::error::bad_args;
use trk_core::model::BlockerMode;
use trk_core::ops::Edit;

pub(super) fn run(env: &Env, cmd: Cmd) -> Result<Out> {
    match cmd {
        Cmd::Edit {
            id,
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
        } => edit(
            env,
            id,
            Edit {
                repository: None,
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
                    .map(|mode| BlockerMode::parse(mode).expect("clap validates blocker mode")),
            },
            dry_run,
        ),
        _ => unreachable!(),
    }
}

fn edit(env: &Env, id: String, e: Edit, dry_run: bool) -> Result<Out> {
    let actor = env.actor()?.to_string();
    let nothing = e.title.is_none()
        && e.repository.is_none()
        && e.description.is_none()
        && e.answers.is_none()
        && e.priority.is_none()
        && e.difficulty.is_none()
        && e.issue_type.is_none()
        && e.epic.is_none()
        && e.blocker_mode.is_none()
        && e.tags.is_none()
        && e.add_tags.is_empty()
        && e.remove_tags.is_empty()
        && !e.clear_tags;
    let mut store = env.store()?;
    let selected =
        if nothing || e.issue_type.is_some() || e.answers.is_some() || !e.add_tags.is_empty() {
            let repository = store.read(None, |c| {
                let issue = c.issue(&c.resolve_id(&id)?)?;
                issue
                    .repository_id
                    .as_deref()
                    .map(|id| c.repository(id))
                    .transpose()
            })?;
            match repository {
                Some(repo) => env.for_stored_checkout(&repo.checkout)?,
                None => None,
            }
        } else {
            None
        };
    let env = if let Some(selected) = &selected {
        store.opts = selected.store_opts()?;
        selected
    } else {
        env
    };
    if !nothing {
        return store
            .write(&actor, dry_run, |c| {
                let id = c.resolve_id(&id)?;
                c.edit(&id, e)?;
                c.show(&id, SHOWN)
            })
            .map(Out::Issue);
    }
    if !editor::is_tty() {
        return Err(bad_args("nothing to change").with_hint(
            "pass -t TITLE, -d DESCRIPTION, --field NAME=TEXT, -p PRIORITY, --difficulty small|standard|hard, --clear-difficulty, --type NAME, --epic NAME, --clear-epic, --add-tag NAME, --remove-tag NAME, --clear-tags or --blocker-mode all|any",
        ));
    }
    let cur = store.read(None, |c| {
        let id = c.resolve_id(&id)?;
        c.issue(&id)
    })?;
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
    let type_fields = env.schema2.type_fields();
    let v = editor::edit_loop(&doc, Some(&type_fields), &env.user.tags, |d| {
        if d.answers.is_some() && !d.description.is_empty() {
            return Err(bad_args("named answers replace the generic description")
                .with_hint("preserve needed legacy text in the named fields, then explicitly remove the body below +++"));
        }
        store.write(&actor, dry_run, |c| {
            c.edit(
                &cur.id,
                Edit {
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
                },
            )?;
            c.show(&cur.id, SHOWN)
        })
    })?;
    Ok(Out::Issue(v))
}
