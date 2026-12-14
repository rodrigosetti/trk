//! Read-only navigation keeps the issue list, folds and execution target intact.
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::KeyCode;
use trk_core::Store;
use trk_core::content::IssueContent;
use trk_core::error::Result;
use trk_core::repository::{Checkout, Repository};
use trk_core::view::{IssueView, With};

use super::ui::{Mode, Ui};
use super::{App, error_text};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) enum Scope {
    #[default]
    All,
    Unassociated,
    Repository(String),
    // --repo can select a checkout before its first issue has been created.
    Unregistered(Checkout),
}

impl Scope {
    pub fn matches(&self, repository: Option<&Repository>) -> bool {
        match self {
            Self::All => true,
            Self::Unassociated => repository.is_none(),
            Self::Repository(id) => repository.is_some_and(|r| &r.id == id),
            Self::Unregistered(_) => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Action {
    Filter(Scope),
    Create(Option<String>),
    Read(String),
    Unresolved(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Picker {
    pub title: &'static str,
    pub choices: Vec<(String, Action)>,
    pub selected: usize,
}

impl Picker {
    pub fn is_reference(&self) -> bool {
        matches!(
            self.choices[self.selected].1,
            Action::Read(_) | Action::Unresolved(_)
        )
    }
}

impl Ui {
    pub fn scope_title(&self) -> &str {
        match &self.scope {
            Scope::All => &self.project,
            Scope::Unassociated => "No repository",
            Scope::Repository(id) => self
                .snap
                .repositories
                .iter()
                .find(|r| &r.id == id)
                .map_or("Unavailable repository", |r| {
                    r.checkout.primary_root.as_str()
                }),
            Scope::Unregistered(checkout) => &checkout.primary_root,
        }
    }

    pub fn repositories(&mut self, create: bool, current: Option<&str>) {
        // Bind actions to real IDs/paths when the menu opens, not to indexes in
        // a live inventory that can change underneath the cursor.
        let mut choices = if create {
            vec![("No repository".into(), Action::Create(None))]
        } else {
            vec![
                ("All repositories".into(), Action::Filter(Scope::All)),
                ("No repository".into(), Action::Filter(Scope::Unassociated)),
            ]
        };
        if create {
            if let Some(path) = current {
                choices.push((
                    format!("Create in this checkout · {path}"),
                    Action::Create(Some(path.into())),
                ));
            }
            if let Scope::Unregistered(checkout) = &self.scope
                && Some(checkout.primary_root.as_str()) != current
            {
                let path = &checkout.primary_root;
                choices.push((
                    format!("Create in {path}"),
                    Action::Create(Some(path.clone())),
                ));
            }
        }
        for repo in &self.snap.repositories {
            let path = &repo.checkout.primary_root;
            if !create {
                choices.push((
                    path.clone(),
                    Action::Filter(Scope::Repository(repo.id.clone())),
                ));
            } else if Some(path.as_str()) != current {
                choices.push((
                    format!("Create in {path}"),
                    Action::Create(Some(path.clone())),
                ));
            }
        }
        let selected = choices
            .iter()
            .position(|(_, action)| matches!(action, Action::Filter(s) if s == &self.scope))
            .unwrap_or(0);
        self.mode = Mode::Pick(Picker {
            title: if create {
                "Create issue"
            } else {
                "Repository filter"
            },
            choices,
            selected,
        });
    }

    fn references(&self, store: &Store) -> Result<Vec<(String, Action)>> {
        let (id, content, notes) = if let Some(view) = &self.reader {
            (
                &view.id,
                &view.content,
                view.notes.as_deref().unwrap_or_default(),
            )
        } else if let Some((id, detail)) = &self.detail {
            (id, &detail.content, detail.notes.as_slice())
        } else {
            return Ok(Vec::new());
        };
        store.read(None, |c| {
            let mut choices = Vec::new();
            let mut collect = |label: &str, text: &str| -> Result<()> {
                for reference in c.issue_references(id, text)? {
                    let action = if reference.resolved {
                        Action::Read(reference.id)
                    } else {
                        Action::Unresolved(
                            reference
                                .error
                                .unwrap_or_else(|| format!("No issue matches {}", reference.text)),
                        )
                    };
                    choices.push((format!("{} · {label}", reference.text), action));
                }
                Ok(())
            };
            match content {
                IssueContent::LegacyDescription { text } => collect("Description", text)?,
                IssueContent::Fields {
                    fields, answers, ..
                } => {
                    for label in fields {
                        collect(label, &answers[label])?;
                    }
                }
            }
            for note in notes.iter().rev() {
                if let Some(body) = note["body"].as_str() {
                    collect(&format!("Note {}", note["seq"]), body)?;
                }
            }
            Ok(choices)
        })
    }
}

impl App<'_> {
    pub(super) fn pick(&mut self, key: KeyCode, terminal: &mut DefaultTerminal) -> Result<()> {
        let Mode::Pick(menu) = &mut self.ui.mode else {
            unreachable!()
        };
        let last = menu.choices.len() - 1;
        match key {
            KeyCode::Down | KeyCode::Char('j') => menu.selected = (menu.selected + 1).min(last),
            KeyCode::Up | KeyCode::Char('k') => menu.selected = menu.selected.saturating_sub(1),
            KeyCode::Home => menu.selected = 0,
            KeyCode::End => menu.selected = last,
            KeyCode::Esc => self.ui.mode = Mode::Normal,
            KeyCode::Enter => {
                let (_, action) = menu.choices.swap_remove(menu.selected);
                self.ui.mode = Mode::Normal;
                match action {
                    Action::Filter(scope) => {
                        self.ui.scope = scope;
                        self.ui.zoom = false;
                        self.refilter();
                    }
                    Action::Create(None) => self.shell(terminal, &["create"])?,
                    Action::Create(Some(path)) => {
                        self.shell(terminal, &["create", "--repo", &path])?
                    }
                    Action::Unresolved(message) => self.fail(message),
                    Action::Read(id) => self.follow(&id),
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn mentions(&mut self) {
        match self.ui.references(&self.store) {
            Err(e) => self.fail(error_text(&e)),
            Ok(choices) if choices.is_empty() => {
                self.say("No issue mentions in answers, description or notes")
            }
            Ok(choices) => {
                self.ui.mode = Mode::Pick(Picker {
                    title: "Follow mention",
                    choices,
                    selected: 0,
                })
            }
        }
    }

    fn read_issue(&self, id: &str) -> Result<IssueView> {
        self.store.read(None, |c| {
            c.issue_view(&c.issue(id)?, With::parse("notes,events"))
        })
    }

    pub(super) fn refresh_reader(&mut self) {
        if let Some(view) = &self.ui.reader {
            match self.read_issue(&view.id) {
                Ok(fresh) => self.ui.reader = Some(fresh),
                Err(e) => self.fail(error_text(&e)),
            }
        }
    }

    fn follow(&mut self, id: &str) {
        match self.read_issue(id) {
            Err(e) => self.fail(error_text(&e)),
            Ok(view) => {
                let origin = self
                    .ui
                    .reader
                    .as_ref()
                    .map(|v| &v.id)
                    .or_else(|| self.ui.detail.as_ref().map(|(id, _)| id));
                if let Some(origin) = origin {
                    self.ui.back.push((origin.clone(), self.ui.detail_scroll));
                }
                self.ui.reader = Some(view);
                self.ui.detail_scroll = 0;
                self.ui.status = None;
            }
        }
    }

    pub(super) fn reader_key(&mut self, key: KeyCode, page: i32) {
        match key {
            KeyCode::Esc | KeyCode::Backspace | KeyCode::Enter => {
                self.ui.status = None;
                if let Some((id, scroll)) = self.ui.back.pop() {
                    // The origin may itself have closed or left the filter during the visit.
                    if self.ui.back.is_empty() && self.ui.issue().is_some_and(|i| i.id == id) {
                        self.ui.reader = None;
                        self.load_detail();
                    } else {
                        match self.read_issue(&id) {
                            Ok(view) => self.ui.reader = Some(view),
                            Err(e) => self.fail(error_text(&e)),
                        }
                    }
                    self.ui.detail_scroll = scroll;
                } else {
                    self.ui.reader = None;
                    self.load_detail();
                    self.ui.detail_scroll = 0;
                }
            }
            KeyCode::Char('#') => self.mentions(),
            KeyCode::Char('l') => {
                if let Some(link) = self.ui.reader.as_ref().and_then(|v| v.links.first()) {
                    self.open_link(&link.url.clone());
                }
            }
            KeyCode::Down | KeyCode::Char('j') => self.scroll(1),
            KeyCode::Up | KeyCode::Char('k') => self.scroll(-1),
            KeyCode::PageDown | KeyCode::Char('J' | ' ') => self.scroll(page),
            KeyCode::PageUp | KeyCode::Char('K') => self.scroll(-page),
            KeyCode::Home | KeyCode::Char('g') => self.ui.detail_scroll = 0,
            KeyCode::End | KeyCode::Char('G') => self.ui.detail_scroll = u16::MAX,
            KeyCode::Char('q') => self.quit = true,
            _ => {}
        }
    }
}
