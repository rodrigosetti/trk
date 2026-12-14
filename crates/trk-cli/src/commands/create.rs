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
use trk_core::repository::Checkout;

pub(super) fn run(env: &Env, cmd: Cmd, checkout: Option<Checkout>) -> Result<Out> {
    match cmd {
        Cmd::Create {
            repo: _,
            title_arg,
            title,
            description,
            fields,
            priority,
            difficulty,
            issue_type,
            epic,
            tags,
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
                repository: checkout,
                title: title.or(title_arg).unwrap_or_default(),
                description: description
                    .as_deref()
                    .map(read_value)
                    .transpose()?
                    .unwrap_or_default(),
                answers: super::fields::parse_answers(fields)?,
                priority,
                difficulty,
                issue_type,
                epic,
                tags: tags.into_iter().collect(),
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

fn create(env: &Env, mut new: NewIssue, dry_run: bool, run: bool) -> Result<Out> {
    let actor = env.actor()?.to_string();
    let mut store = env.store()?;
    let interactive = new.title.trim().is_empty() && editor::is_tty() && !dry_run;
    let attempt = |store: &mut trk_core::Store, new: NewIssue| -> Result<Value> {
        store.write(&actor, dry_run, |c| {
            let id = c.create(new)?;
            c.show(&id, SHOWN)
        })
    };
    let v = if interactive {
        let issue_type = store
            .opts
            .filing_type(new.issue_type.as_deref(), new.repository.is_some())?
            .to_owned();
        let checkout = new.repository.as_ref();
        let label = match checkout {
            Some(repo) => store.read(None, |c| {
                let Some(id) = c.repository_id(repo)? else {
                    return Ok(None);
                };
                Ok(c.repository(&id)?.label)
            })?,
            None => None,
        };
        let target = editor::Target::Create {
            checkout,
            label: label.as_deref(),
        };
        let mut doc = editor::Doc {
            title: String::new(),
            priority: new
                .priority
                .take()
                .unwrap_or_else(|| DEFAULT_PRIORITY.to_string()),
            issue_type,
            epic: new.epic.take().unwrap_or_default(),
            difficulty: new.difficulty.take().unwrap_or_default(),
            tags: std::mem::take(&mut new.tags),
            answers: new.answers.take(),
            description: std::mem::take(&mut new.description),
        };
        if let Some(fields) = store
            .opts
            .type_fields
            .as_ref()
            .and_then(|types| types.get(&doc.issue_type))
        {
            doc.set_fields(&fields.fields);
        }
        editor::edit_loop(env, &doc, target, |d| {
            let draft = NewIssue {
                title: d.title,
                priority: Some(d.priority).filter(|p| !p.trim().is_empty()),
                difficulty: (!d.difficulty.trim().is_empty()).then_some(d.difficulty),
                issue_type: Some(d.issue_type),
                epic: (!d.epic.trim().is_empty()).then(|| d.epic.trim().to_string()),
                tags: d.tags,
                description: d.description,
                answers: d.answers,
                ..new.clone()
            };
            attempt(&mut store, draft)
        })?
    } else {
        attempt(&mut store, new)?
    };
    if run {
        let id = v["id"].as_str().unwrap_or_default();
        return run::run(
            env,
            run::RunArgs {
                note: None,
                id: Some(id.to_string()),
                query: None,
                limit: None,
                agent: None,
                harness: None,
                model: None,
                foreground: false,
                print: false,
                dry_run: false,
                full: false,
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
