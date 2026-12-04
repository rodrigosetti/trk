use trk_core::error::Result;

use crate::Cmd;
use crate::env::Env;
use crate::render::Out;

use super::{SHOWN, read_value};
use crate::{editor, run};
use serde_json::Value;
use trk_core::error::Error;
use trk_core::model::{BlockerMode, DEFAULT_PRIORITY};
use trk_core::ops::NewIssue;

pub(super) fn run(env: &Env, cmd: Cmd) -> Result<Out> {
    match cmd {
        Cmd::Create {
            title_arg,
            title,
            description,
            fields,
            priority,
            difficulty,
            issue_type,
            epic,
            blocked_by,
            blocks,
            blocker_mode,
            id,
            run,
            dry_run,
        } => create(
            env,
            NewIssue {
                id,
                title: title.or(title_arg).unwrap_or_default(),
                description: description
                    .as_deref()
                    .map(read_value)
                    .transpose()?
                    .unwrap_or_default(),
                answers: if fields.is_empty() {
                    None
                } else {
                    Some(
                        fields
                            .into_iter()
                            .map(|field| {
                                let (name, text) = field.split_once('=').ok_or_else(|| {
                                    trk_core::error::bad_args("--field requires NAME=TEXT")
                                })?;
                                Ok((name.to_owned(), text.to_owned()))
                            })
                            .collect::<Result<_>>()?,
                    )
                },
                priority,
                difficulty,
                issue_type,
                epic,
                blocked_by,
                blocks,
                blocker_mode: BlockerMode::parse(&blocker_mode)
                    .expect("clap validates blocker mode"),
                ..Default::default()
            },
            dry_run,
            run,
        ),
        _ => unreachable!(),
    }
}

fn create(env: &Env, new: NewIssue, dry_run: bool, run: bool) -> Result<Out> {
    let actor = env.actor()?.to_string();
    let mut store = env.store()?;
    let mut attempt = |new: NewIssue| -> Result<Value> {
        store.write(&actor, dry_run, |c| {
            let id = c.create(new)?;
            c.show(&id, SHOWN)
        })
    };
    let v = if new.title.trim().is_empty() && editor::is_tty() && !dry_run {
        let type_fields = env
            .schema2
            .as_ref()
            .map(crate::schema2::Schema2::type_fields);
        let mut doc = editor::Doc {
            title: String::new(),
            priority: new
                .priority
                .clone()
                .unwrap_or_else(|| DEFAULT_PRIORITY.to_string()),
            issue_type: new
                .issue_type
                .clone()
                .unwrap_or_else(|| env.user.issues.default_type.clone()),
            epic: new.epic.clone().unwrap_or_default(),
            difficulty: new.difficulty.clone().unwrap_or_default(),
            answers: new.answers.clone(),
            description: if type_fields.is_some() {
                new.description.clone()
            } else if new.description.is_empty() {
                "<!-- What is needed and why, with enough context to start cold. -->\n".into()
            } else {
                new.description.clone()
            },
        };
        if let Some(fields) = type_fields
            .as_ref()
            .and_then(|types| types.get(&doc.issue_type))
        {
            doc.set_fields(&fields.fields);
        }
        editor::edit_loop(&doc, type_fields.as_ref(), |d| {
            let description = d.description.trim();
            let placeholder = type_fields.is_none()
                && description.starts_with("<!--")
                && description.ends_with("-->");
            attempt(NewIssue {
                title: d.title,
                priority: Some(d.priority).filter(|p| !p.trim().is_empty()),
                difficulty: (!d.difficulty.trim().is_empty()).then_some(d.difficulty),
                issue_type: Some(d.issue_type),
                epic: (!d.epic.trim().is_empty()).then(|| d.epic.trim().to_string()),
                description: if placeholder {
                    String::new()
                } else {
                    d.description
                },
                answers: d.answers,
                ..new.clone()
            })
        })?
    } else {
        attempt(new)?
    };
    if run {
        let id = v["id"].as_str().unwrap_or_default();
        return run::run(
            env,
            run::RunArgs {
                id: Some(id.to_string()),
                query: None,
                limit: None,
                agent: None,
                harness: None,
                model: None,
                foreground: false,
                print: false,
                dry_run: false,
            },
        )
        .map_err(|err| {
            let err = match err {
                Error::Coded(_) => err,
                other => Error::new(other.code(), other.to_string()),
            };
            err.with_issue(id)
        });
    }
    Ok(Out::Issue(v))
}
