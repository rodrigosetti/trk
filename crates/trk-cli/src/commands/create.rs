use trk_core::error::Result;

use crate::Cmd;
use crate::env::Env;
use crate::render::{Out, Renderer};

use super::{read_value, receipt::Receipt};
use crate::{editor, server};
use trk_app::tracking::issues::{Change, CreateEditor, Read};
use trk_app::tracking::runtime::{Action, Launch};
use trk_core::error::Error;
use trk_core::model::DEFAULT_PRIORITY;
use trk_core::ops::NewIssue;
use trk_core::repository::Checkout;

pub(super) fn run(
    env: &Env,
    cmd: Cmd,
    checkout: Option<Checkout>,
    renderer: &Renderer,
) -> Result<Out> {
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
            full,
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
                blocker_mode: super::blocker_mode(&blocker_mode)?,
                ..Default::default()
            },
            dry_run,
            run,
            Receipt { renderer, full },
        ),
        _ => unreachable!(),
    }
}

fn create(
    env: &Env,
    mut new: NewIssue,
    dry_run: bool,
    run: bool,
    receipt: Receipt<'_>,
) -> Result<Out> {
    env.actor()?;
    let interactive = new.title.trim().is_empty() && editor::is_tty() && !dry_run;
    let attempt = |new| server::write(env, Change::Create { new }, dry_run);
    let v = if interactive {
        let CreateEditor {
            issue_type,
            label,
            catalog,
        } = server::read(
            env,
            Read::CreateEditor {
                repository: new.repository.clone(),
                issue_type: new.issue_type.take(),
            },
        )?;
        let checkout = new.repository.as_ref();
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
        if let Some(fields) = catalog.fields.get(&doc.issue_type) {
            doc.set_fields(fields);
        }
        editor::edit_loop(&catalog, &doc, target, |d| {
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
            attempt(draft)
        })?
    } else {
        attempt(new)?
    };
    if run {
        let id = v["id"].as_str().unwrap_or_default();
        let launch = server::action(
            env,
            Action::Launch(Launch {
                note: None,
                id: Some(id.to_string()),
                query: None,
                limit: None,
                agent: None,
                harness: None,
                model: None,
                foreground: false,
                print: false,
                full: false,
            }),
            false,
            &[],
        )
        .map_err(|err| {
            let err = match err {
                Error::Coded(_) => err,
                other => Error::new(other.code(), other.to_string()),
            };
            err.with_issue(id)
        })?;
        if !receipt.pretty() {
            return Ok(launch);
        }
        let Out::Text(mut detail, data) = launch else {
            unreachable!("a tracked start returns a launch receipt");
        };
        let warning = (data["briefing_delivery"] == "not_delivered")
            .then_some("initial briefing was not delivered");
        let text = if receipt.full {
            if let Some(warning) = warning {
                detail.push_str("\n  warning: ");
                detail.push_str(warning);
            }
            detail
        } else if let Some(warning) = warning {
            receipt.text(&v, "Created", &format!("agent session started; {warning}"))
        } else {
            receipt.text(&v, "Created", "agent session started")
        };
        Ok(Out::Text(text, data))
    } else {
        let (action, outcome) = if dry_run {
            ("Would create", "proposed, not saved")
        } else {
            ("Created", "open")
        };
        Ok(receipt.issue(v, action, outcome))
    }
}
