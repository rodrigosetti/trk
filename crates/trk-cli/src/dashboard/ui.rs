//! Drawing the dashboard. Everything here is a pure view of `Ui`: no store,
//! no processes, so a test can render it into a buffer.

use std::collections::{BTreeMap, BTreeSet};

use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use serde_json::Value;
use trk_core::State;
use trk_core::content::IssueContent;
use trk_core::dashboard::{CheckPhase, DashIssue, Dashboard, Detail, Group, QueueStatus, Waiting};
use trk_core::model::{Edge, Event, OnPass, parse_ts};
use trk_core::worker::WorkerStatus;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::navigation::{Picker, Scope};
use trk_core::repository::Repository;

/// Text the person is typing in the footer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Note,
    Send,
}

/// Bound to the waiting lifecycle shown when the person pressed `v`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumePrompt {
    pub(super) id: String,
    pub(super) wait_id: String,
    pub(super) text: String,
    pub(super) start_if_gone: bool,
}

/// Something that asks for a yes first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Confirm {
    Run,
    Reopen,
    Release,
    Reap,
    StopQueue,
    Worker { name: String, start: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Filter,
    Pick(Picker),
    Tags {
        id: Option<String>,
        selected: usize,
        tags: BTreeSet<String>,
    },
    Input {
        kind: Input,
        text: String,
    },
    Resume(ResumePrompt),
    Confirm(Confirm),
    CloseReason,
    Priority,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomationFocus {
    Workers,
    Detail,
    Checks,
}

pub struct Status {
    pub text: String,
    pub error: bool,
}

/// Stable identities survive snapshot replacement and list reconstruction.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Focus {
    Section(Group),
    Epic(Group, Option<String>),
    Issue(String),
}

#[derive(Debug, Clone)]
pub enum Node {
    Section {
        group: Group,
        count: usize,
    },
    Epic {
        group: Group,
        epic: Option<String>,
        count: usize,
    },
    Issue {
        index: usize,
        indent: usize,
    },
}

struct LinkTarget {
    area: Rect,
    issue: Option<usize>,
    link: usize,
}

pub struct Ui {
    pub project: String,
    pub light: bool,
    pub snap: Dashboard,
    pub(super) attention: Option<super::attention::Attention>,
    pub(super) attention_only: bool,
    pub now: jiff::Timestamp,
    pub filter: String,
    pub(super) scope: Scope,
    last_scope: Scope,
    labels: BTreeMap<String, String>,
    pub(super) reader: Option<trk_core::view::IssueView>,
    pub(super) back: Vec<(String, u16)>,
    /// `Some("")` selects issues with no assigned tags.
    pub tag_filter: Option<String>,
    /// Add epic buckets inside each state group; never changes the snapshot.
    pub group_epics: bool,
    /// Filtered snapshot indexes, including folded descendants, in display order.
    pub rows: Vec<usize>,
    /// The single hierarchy used by both rendering and keyboard navigation.
    pub visible: Vec<Node>,
    folded: BTreeSet<Focus>,
    filtered_folds: BTreeSet<Focus>,
    last_filter: String,
    last_tag_filter: Option<String>,
    tag_scroll: u16,
    /// Index into `visible`; continuation lines are never focusable.
    pub selected: usize,
    pub detail: Option<(String, Detail)>,
    pub detail_scroll: u16,
    /// The detail pane fills the screen.
    pub zoom: bool,
    pub mode: Mode,
    pub status: Option<Status>,
    /// Labels of background commands still running.
    pub busy: Vec<String>,
    /// First list line shown; kept so the selection scrolls smoothly.
    pub list_top: usize,
    pub automation: bool,
    pub automation_focus: AutomationFocus,
    pub worker_selected: usize,
    pub worker_top: usize,
    pub worker_slot: usize,
    pub automation_scroll: u16,
    pub checks_scroll: u16,
    /// Read-only command results stay available independently of transient status.
    pub previews: BTreeMap<String, Status>,
    link_targets: Vec<LinkTarget>,
}

impl Ui {
    pub fn new(project: String, snap: Dashboard, now: jiff::Timestamp) -> Ui {
        let mut ui = Ui {
            project,
            light: false,
            snap,
            attention: None,
            attention_only: false,
            now,
            filter: String::new(),
            scope: Scope::All,
            last_scope: Scope::All,
            labels: BTreeMap::new(),
            reader: None,
            back: Vec::new(),
            tag_filter: None,
            group_epics: true,
            rows: vec![],
            visible: vec![],
            folded: BTreeSet::new(),
            filtered_folds: BTreeSet::new(),
            last_filter: String::new(),
            last_tag_filter: None,
            tag_scroll: 0,
            selected: 0,
            detail: None,
            detail_scroll: 0,
            zoom: false,
            mode: Mode::Normal,
            status: None,
            busy: vec![],
            list_top: 0,
            automation: false,
            automation_focus: AutomationFocus::Workers,
            worker_selected: 0,
            worker_top: 0,
            worker_slot: 0,
            automation_scroll: 0,
            checks_scroll: 0,
            previews: BTreeMap::new(),
            link_targets: Vec::new(),
        };
        ui.update_labels();
        ui.refilter(None);
        ui
    }

    pub(super) fn update_labels(&mut self) {
        let repositories = &self.snap.repositories;
        let name = |r: &Repository| {
            r.label
                .as_deref()
                .unwrap_or_else(|| crate::render::repo_name(&r.checkout.primary_root))
                .to_owned()
        };
        let mut names = BTreeMap::new();
        for repo in repositories {
            *names.entry(name(repo)).or_insert(0) += 1;
        }
        self.labels.clear();
        for repo in repositories {
            let mut label = name(repo);
            if names[&label] > 1 {
                // Keep enough of the path to distinguish same-named checkouts.
                let root = std::path::Path::new(&repo.checkout.primary_root);
                for parent in root.ancestors().skip(1) {
                    let suffix = root.strip_prefix(parent).unwrap();
                    if repositories.iter().all(|other| {
                        other.id == repo.id
                            || !std::path::Path::new(&other.checkout.primary_root).ends_with(suffix)
                    }) {
                        label = suffix.display().to_string();
                        break;
                    }
                    label.clone_from(&repo.checkout.primary_root);
                }
            }
            self.labels.insert(repo.id.clone(), label);
        }
    }

    fn repository_label(&self, issue: &DashIssue) -> &str {
        issue
            .repository
            .as_ref()
            .and_then(|r| self.labels.get(&r.id))
            .map_or("—", String::as_str)
    }

    fn filtered(&self) -> bool {
        !self.filter.is_empty() || self.tag_filter.is_some() || self.scope != Scope::All
    }

    pub fn link_at(&self, column: u16, row: u16) -> Option<&str> {
        if !matches!(self.mode, Mode::Normal) || self.automation {
            return None;
        }
        let target = self
            .link_targets
            .iter()
            .find(|target| target.area.contains(Position::new(column, row)))?;
        let links = match target.issue {
            Some(index) => &self.snap.issues[index].links,
            None => &self.reader.as_ref()?.links,
        };
        Some(&links[target.link].url)
    }

    pub fn issue(&self) -> Option<&DashIssue> {
        match self.visible.get(self.selected)? {
            Node::Issue { index, .. } => self.snap.issues.get(*index),
            _ => None,
        }
    }

    pub fn focus(&self) -> Option<Focus> {
        Some(match self.visible.get(self.selected)? {
            Node::Section { group, .. } => Focus::Section(*group),
            Node::Epic { group, epic, .. } => Focus::Epic(*group, epic.clone()),
            Node::Issue { index, .. } => Focus::Issue(self.snap.issues.get(*index)?.id.clone()),
        })
    }

    fn node_focus(&self, node: &Node) -> Focus {
        match node {
            Node::Section { group, .. } => Focus::Section(*group),
            Node::Epic { group, epic, .. } => Focus::Epic(*group, epic.clone()),
            Node::Issue { index, .. } => Focus::Issue(self.snap.issues[*index].id.clone()),
        }
    }

    pub fn restore_focus(&mut self, keep: Option<Focus>) {
        let kept = keep.as_ref().and_then(|key| {
            self.visible
                .iter()
                .position(|node| self.node_focus(node) == *key)
        });
        // If a matching issue is now folded, focus its nearest visible ancestor.
        let ancestor = match keep.as_ref() {
            Some(Focus::Issue(id)) => self
                .rows
                .iter()
                .map(|idx| &self.snap.issues[*idx])
                .find(|i| i.id == *id)
                .and_then(|i| {
                    self.visible.iter().position(|node| matches!(
                    node, Node::Epic { group, epic, .. } if *group == i.group && *epic == i.epic
                )).or_else(|| self.visible.iter().position(|node| matches!(
                    node, Node::Section { group, .. } if *group == i.group
                )))
                }),
            Some(Focus::Epic(group, _)) => self.visible.iter().position(|node| {
                matches!(
                    node, Node::Section { group: g, .. } if g == group
                )
            }),
            _ => None,
        };
        self.selected = kept.or(ancestor).unwrap_or_else(|| {
            self.visible
                .iter()
                .position(|node| matches!(node, Node::Issue { .. }))
                .unwrap_or(0)
        });
        if self.issue().is_none() {
            self.detail = None;
            self.zoom = false;
        }
    }

    pub(super) fn begin_resume(&mut self) -> bool {
        let Some(issue) = self.issue().filter(|issue| issue.state == State::Waiting) else {
            return false;
        };
        let Some(wait) = issue
            .waiting
            .as_ref()
            .and_then(|wait| wait.accepted.as_ref())
        else {
            return false;
        };
        self.mode = Mode::Resume(ResumePrompt {
            id: issue.id.clone(),
            wait_id: wait.wait_id.clone(),
            text: String::new(),
            start_if_gone: true,
        });
        true
    }

    pub(super) fn resume_key(&mut self, code: KeyCode) -> Option<ResumePrompt> {
        let Mode::Resume(prompt) = &mut self.mode else {
            return None;
        };
        match code {
            KeyCode::Esc => self.mode = Mode::Normal,
            KeyCode::Enter if !prompt.text.trim().is_empty() => {
                let Mode::Resume(prompt) = std::mem::replace(&mut self.mode, Mode::Normal) else {
                    unreachable!();
                };
                return Some(prompt);
            }
            KeyCode::Tab | KeyCode::BackTab => prompt.start_if_gone = !prompt.start_if_gone,
            KeyCode::Backspace => {
                prompt.text.pop();
            }
            KeyCode::Char(c) => prompt.text.push(c),
            _ => {}
        }
        None
    }

    fn is_folded(&self, key: &Focus) -> bool {
        if !self.filtered() {
            self.folded.contains(key)
        } else {
            self.filtered_folds.contains(key)
        }
    }

    pub fn toggle_header(&mut self) -> bool {
        let Some(key @ (Focus::Section(_) | Focus::Epic(..))) = self.focus() else {
            return false;
        };
        let folds = if !self.filtered() {
            &mut self.folded
        } else {
            &mut self.filtered_folds
        };
        if !folds.remove(&key) {
            folds.insert(key);
        }
        self.refilter(None);
        true
    }

    pub fn worker(&self) -> Option<&WorkerStatus> {
        self.snap.workers.get(self.worker_selected)
    }

    pub fn slot_issue(&self) -> Option<&str> {
        self.worker()?.attempts.get(self.worker_slot)?["issue"].as_str()
    }

    pub fn select_worker(&mut self, to: usize) {
        let to = to.min(self.snap.workers.len().saturating_sub(1));
        if to != self.worker_selected {
            self.worker_selected = to;
            self.worker_slot = 0;
            self.automation_scroll = 0;
        }
    }

    pub fn select_slot(&mut self, to: usize) {
        self.worker_slot = to.min(
            self.worker()
                .map_or(0, |w| w.attempts.len())
                .saturating_sub(1),
        );
    }

    pub fn open_owned_issue(&mut self) -> bool {
        let Some(id) = self.slot_issue().map(str::to_owned) else {
            return false;
        };
        let Some(issue) = self.snap.issues.iter().find(|i| i.id == id) else {
            return false;
        };
        self.folded.remove(&Focus::Section(issue.group));
        self.folded
            .remove(&Focus::Epic(issue.group, issue.epic.clone()));
        self.filter.clear();
        self.tag_filter = None;
        self.scope = Scope::All;
        self.attention_only = false;
        self.refilter(Some(&id));
        self.automation = false;
        self.zoom = true;
        true
    }

    pub fn toggle_epics(&mut self) {
        self.group_epics = !self.group_epics;
        self.refilter(None);
    }

    /// Configured, assigned and in-progress names, including removed definitions.
    pub fn tag_options(&self) -> Vec<String> {
        let mut options: BTreeSet<&String> = self.snap.tags.keys().collect();
        for issue in &self.snap.issues {
            options.extend(&issue.tags);
        }
        if let Mode::Tags { tags, .. } = &self.mode {
            options.extend(tags);
        }
        options.into_iter().cloned().collect()
    }

    /// Filter pickers apply immediately; membership pickers return a replacement
    /// only on Enter. Clearing membership changes the draft, never the snapshot.
    pub fn tag_key(&mut self, code: KeyCode) -> Option<(String, BTreeSet<String>)> {
        let options = self.tag_options();
        let Mode::Tags { id, selected, tags } = &mut self.mode else {
            return None;
        };
        let filter = id.is_none();
        let count = options.len() + usize::from(filter);
        *selected = (*selected).min(count.saturating_sub(1));
        match code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.tag_scroll = 0;
            }
            KeyCode::Enter => {
                let Mode::Tags { id, selected, tags } =
                    std::mem::replace(&mut self.mode, Mode::Normal)
                else {
                    unreachable!()
                };
                self.tag_scroll = 0;
                if let Some(id) = id {
                    return Some((id, tags));
                }
                self.tag_filter = Some(if selected == 0 {
                    String::new()
                } else {
                    options[selected - 1].clone()
                });
                self.refilter(None);
            }
            KeyCode::Char('c') if filter => {
                self.tag_filter = None;
                self.mode = Mode::Normal;
                self.tag_scroll = 0;
                self.refilter(None);
            }
            KeyCode::Char('c') => {
                tags.clear();
                self.tag_scroll = 0;
            }
            KeyCode::Char(' ') if !filter => {
                if let Some(tag) = options.get(*selected) {
                    let original = self.snap.issues.iter().find(|i| Some(&i.id) == id.as_ref());
                    if !tags.remove(tag)
                        && (self.snap.tags.contains_key(tag)
                            || original.is_some_and(|i| i.tags.contains(tag)))
                    {
                        tags.insert(tag.clone());
                    }
                }
                self.tag_scroll = 0;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                *selected = selected.saturating_add(1).min(count.saturating_sub(1));
                self.tag_scroll = 0;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                *selected = selected.saturating_sub(1);
                self.tag_scroll = 0;
            }
            KeyCode::Home | KeyCode::Char('g') => {
                *selected = 0;
                self.tag_scroll = 0;
            }
            KeyCode::End | KeyCode::Char('G') => {
                *selected = count.saturating_sub(1);
                self.tag_scroll = 0;
            }
            KeyCode::PageDown => {
                *selected = selected.saturating_add(10).min(count.saturating_sub(1));
                self.tag_scroll = 0;
            }
            KeyCode::PageUp => {
                *selected = selected.saturating_sub(10);
                self.tag_scroll = 0;
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.tag_scroll = self.tag_scroll.saturating_add(3);
            }
            KeyCode::Left | KeyCode::Char('h') => {
                self.tag_scroll = self.tag_scroll.saturating_sub(3);
            }
            _ => {}
        }
        None
    }

    pub(super) fn show_attention(&mut self) {
        self.attention_only = !self.attention_only;
        self.filter.clear();
        self.tag_filter = None;
        self.scope = Scope::All;
        self.folded.clear();
        self.filtered_folds.clear();
        self.automation = false;
        self.zoom = false;
        self.refilter(None);
        self.selected = 0;
    }

    /// Recompute the visible rows, keeping the selection on `keep` when it
    /// is still visible.
    pub fn refilter(&mut self, keep: Option<&str>) {
        let keep = keep
            .map(|id| Focus::Issue(id.to_owned()))
            .or_else(|| self.focus());
        if let Scope::Unregistered(checkout) = &self.scope
            && let Some(repo) = self
                .snap
                .repositories
                .iter()
                .find(|r| &r.checkout == checkout)
        {
            self.scope = Scope::Repository(repo.id.clone());
        }
        if self.filter != self.last_filter
            || self.tag_filter != self.last_tag_filter
            || self.scope != self.last_scope
        {
            self.last_scope.clone_from(&self.scope);
            self.filtered_folds.clear();
            self.last_filter.clone_from(&self.filter);
            self.last_tag_filter.clone_from(&self.tag_filter);
        }
        let needle = self.filter.to_lowercase();
        self.rows = self
            .snap
            .issues
            .iter()
            .enumerate()
            .filter(|(_, i)| self.scope.matches(i.repository.as_ref()))
            .filter(|(_, i)| {
                !self.attention_only
                    || self
                        .attention
                        .as_ref()
                        .is_some_and(|a| a.issues.contains(&i.id))
            })
            .filter(|(_, i)| {
                needle.is_empty()
                    || i.id.to_lowercase().contains(&needle)
                    || i.title.to_lowercase().contains(&needle)
                    || i.priority.to_lowercase() == needle
                    || i.group.label().to_lowercase().contains(&needle)
            })
            .filter(|(_, i)| match self.tag_filter.as_deref() {
                None => true,
                Some("") => i.tags.is_empty(),
                Some(tag) => i.tags.contains(tag),
            })
            .map(|(n, _)| n)
            .collect();
        if self.group_epics {
            let mut buckets: BTreeMap<_, Vec<usize>> = BTreeMap::new();
            for &idx in &self.rows {
                let i = &self.snap.issues[idx];
                buckets
                    .entry((i.group, i.epic.as_deref()))
                    .or_default()
                    .push(idx);
            }
            let mut buckets: Vec<_> = buckets.into_iter().collect();
            buckets.sort_unstable_by(|((ag, ae), a), ((bg, be), b)| {
                ag.cmp(bg).then_with(|| match (ae, be) {
                    (None, None) => std::cmp::Ordering::Equal,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (Some(ae), Some(be)) => {
                        // The snapshot supplies priority, age, then ID order.
                        // Bucket ranks use priority/age, not the fixed ID tie-break.
                        let a = &self.snap.issues[a[0]];
                        let b = &self.snap.issues[b[0]];
                        a.priority
                            .cmp(&b.priority)
                            .then_with(|| a.created_at.cmp(&b.created_at))
                            .then_with(|| ae.cmp(be))
                    }
                })
            });
            self.rows.clear();
            for (_, members) in buckets {
                self.rows.extend(members);
            }
        }
        self.visible.clear();
        for members in self
            .rows
            .chunk_by(|a, b| self.snap.issues[*a].group == self.snap.issues[*b].group)
        {
            let group = self.snap.issues[members[0]].group;
            self.visible.push(Node::Section {
                group,
                count: members.len(),
            });
            if self.is_folded(&Focus::Section(group)) {
                continue;
            }
            let grouped = self.group_epics
                && self
                    .snap
                    .issues
                    .iter()
                    .any(|i| i.group == group && i.epic.is_some());
            for bucket in members
                .chunk_by(|a, b| !grouped || self.snap.issues[*a].epic == self.snap.issues[*b].epic)
            {
                if grouped {
                    let epic = self.snap.issues[bucket[0]].epic.clone();
                    let folded = self.is_folded(&Focus::Epic(group, epic.clone()));
                    self.visible.push(Node::Epic {
                        group,
                        epic,
                        count: bucket.len(),
                    });
                    if folded {
                        continue;
                    }
                }
                self.visible.extend(bucket.iter().map(|index| Node::Issue {
                    index: *index,
                    indent: if grouped { 3 } else { 0 },
                }));
            }
        }
        self.restore_focus(keep);
    }
}

// ----------------------------------------------------------------------
// Small formatting helpers
// ----------------------------------------------------------------------

/// `s` cut to at most `w` columns, with an ellipsis when cut.
pub fn fit(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw + 1 > w {
            break;
        }
        out.push(c);
        used += cw;
    }
    if w > 0 {
        out.push('…');
    }
    out
}

fn span_secs(secs: i64) -> String {
    let s = secs.abs();
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..172_800 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

/// Seconds from now to `ts`: negative in the past.
fn until(ts: &str, now: jiff::Timestamp) -> Option<i64> {
    Some(parse_ts(ts)?.as_second() - now.as_second())
}

/// `3m ago` or `in 3m`.
pub fn relative(ts: &str, now: jiff::Timestamp) -> String {
    match until(ts, now) {
        None => ts.to_string(),
        Some(d) if d > 0 => format!("in {}", span_secs(d)),
        Some(d) => format!("{} ago", span_secs(d)),
    }
}

/// `alice` for a human, `omp:1a2b3c` for an agent session.
pub fn short_actor(actor: &str) -> String {
    if let Some(email) = actor.strip_prefix("human:") {
        return email.split('@').next().unwrap_or(email).to_string();
    }
    if let Some(rest) = actor.strip_prefix("agent:") {
        let (harness, session) = rest.split_once(':').unwrap_or((rest, ""));
        return format!("{harness}:{}", session.chars().take(6).collect::<String>());
    }
    actor.to_string()
}

/// A path with the home directory written as `~`.
fn tilde(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() => match path.strip_prefix(&home) {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
            _ => path.to_string(),
        },
        _ => path.to_string(),
    }
}

fn first_line(s: &str) -> &str {
    s.lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
}

/// One event as a short phrase.
pub fn describe(e: &Event) -> String {
    let p = &e.payload;
    let reason = p["reason"].as_str();
    match e.op.as_str() {
        "create" => "created".into(),
        "resume_chat" => "session reported a human chat reply; resumed".into(),
        "claim" if p["restoration_cause"]["kind"] == "gate_result" => {
            "woken after a gate result".into()
        }
        "claim" => match p["agent"].as_str() {
            Some(a) => format!("claimed ({a})"),
            None => "claimed".into(),
        },
        "release" => match reason {
            Some("waiting") => "claim ended, waiting".into(),
            Some("closed") => "claim ended (closed)".into(),
            Some("expired") => "lease expired, open again".into(),
            Some("stolen") => "claim taken over".into(),
            _ if p["reaped"] == true && p["worker_attempt"].is_string() => {
                "reservation cancelled before launch, open again".into()
            }
            _ if p["reaped"] == true => "session ended, open again".into(),
            _ => "released, open again".into(),
        },
        "wait" if p["kind"] == "gated" => format!(
            "waiting on gate {}: {}",
            p["gate"].as_str().unwrap_or("unknown"),
            first_line(reason.unwrap_or(""))
        ),
        "wait" => match reason {
            Some(r) => format!("waiting for a decision: {}", first_line(r)),
            None => "waiting for a decision".into(),
        },
        "close" if p["by_gate"] == true => "closed by its gate".into(),
        "close" => format!("closed ({})", reason.unwrap_or("done")),
        "reopen" if p["cause"]["kind"] == "gate_result" => "open again after a gate result".into(),
        "reopen" => "reopened".into(),
        "note" => format!("note: {}", first_line(p["body"].as_str().unwrap_or(""))),
        "set" if p["queue"]["to"].is_boolean() => {
            if p["queue"]["to"] == true {
                "enabled queue merges".into()
            } else {
                "disabled queue merges".into()
            }
        }
        "set" => match p["changes"].as_object() {
            Some(c) => format!(
                "changed {}",
                c.keys().cloned().collect::<Vec<_>>().join(", ")
            ),
            None => "changed".into(),
        },
        "dep_add" => format!(
            "{} is a blocker for {}",
            p["blocker"].as_str().unwrap_or("?"),
            p["blocked"].as_str().unwrap_or("?")
        ),
        "dep_rm" => format!(
            "{} is no longer a blocker for {}",
            p["blocker"].as_str().unwrap_or("?"),
            p["blocked"].as_str().unwrap_or("?")
        ),
        other => other.to_string(),
    }
}

fn group_color(g: Group) -> Color {
    match g {
        Group::Attention => Color::Red,
        Group::Running => Color::Green,
        Group::Waiting => Color::Cyan,
        Group::Ready => Color::Blue,
        Group::Blocked => Color::DarkGray,
    }
}

fn group_glyph(g: Group) -> &'static str {
    match g {
        Group::Attention => "!",
        Group::Running => "▶",
        Group::Waiting => "◷",
        Group::Ready => "○",
        Group::Blocked => "⊘",
    }
}

fn priority_style(p: &str) -> Style {
    match p {
        "P0" => Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
        "P1" => Style::new().fg(Color::Yellow),
        "P3" => Style::new().fg(Color::DarkGray),
        _ => Style::new(),
    }
}

fn dim() -> Style {
    Style::new().fg(Color::DarkGray)
}

fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

/// A person can start a session on it.
pub fn runnable(i: &DashIssue) -> bool {
    i.state == State::Open && i.blocker_mode.is_satisfied(&i.blocked_by)
}

/// The issue's first link as a row chip: `↗ PR #12`, with `+N` for the rest.
fn link_chip(i: &DashIssue) -> Option<String> {
    let first = i.links.first()?;
    let more = match i.links.len() - 1 {
        0 => String::new(),
        n => format!(" +{n}"),
    };
    Some(format!("↗ {}{more}", fit(first.text(), 24)))
}

fn waiting_status(w: &Waiting, now: jiff::Timestamp) -> String {
    if w.phase.is_none() {
        return "needs a human".into();
    }
    match w.phase {
        Some(CheckPhase::Running) => w
            .started_at
            .as_deref()
            .and_then(|t| until(t, now))
            .map(|s| format!("running {}", span_secs((-s).max(0))))
            .unwrap_or_else(|| "running".into()),
        Some(CheckPhase::Queued) => {
            let mut status = match w.queue_position {
                Some(n) => format!("queued #{n}"),
                None => "queued".into(),
            };
            if let Some(s) = w.eta_at.as_deref().and_then(|t| until(t, now)) {
                status.push_str(&format!(" · ~{}", span_secs(s.max(0))));
            }
            status
        }
        Some(CheckPhase::Stalled) => "due · no runner".into(),
        _ => match w.eta_at.as_deref().or(w.next_check_at.as_deref()) {
            Some(t) if !w.due || w.eta_at.is_some() => {
                let seconds = until(t, now).unwrap_or(0);
                if seconds > 0 {
                    format!("gate in {}", span_secs(seconds))
                } else {
                    "gate now".into()
                }
            }
            _ => "due · no runner".into(),
        },
    }
}

/// The short status at the right of a list row.
fn row_info(i: &DashIssue, now: jiff::Timestamp) -> String {
    if let Some(why) = i.attention.first() {
        return why.clone();
    }
    match i.group {
        Group::Running => {
            let who = i
                .session
                .as_ref()
                .map(|s| s.agent.clone().unwrap_or_else(|| short_actor(&s.actor)))
                .unwrap_or_default();
            match i.session.as_ref().and_then(|s| s.lease_until.as_deref()) {
                Some(l) => format!("{who} · lease {}", span_secs(until(l, now).unwrap_or(0))),
                None => who,
            }
        }
        Group::Waiting => match i.waiting.as_ref() {
            Some(w) => {
                if w.phase.is_none() {
                    return waiting_status(w, now);
                }
                let pass = match w.on_pass {
                    OnPass::Close => "pass closes",
                    OnPass::Wake => "pass wakes",
                };
                format!("{} · {pass}", waiting_status(w, now))
            }
            None => String::new(),
        },
        Group::Blocked => {
            let open: Vec<&str> = i
                .blocked_by
                .iter()
                .filter(|b| !b.is_done())
                .map(|b| b.id.as_str())
                .collect();
            format!("← {}", open.join(", "))
        }
        Group::Ready if !i.blocks.is_empty() => format!("blocks {}", i.blocks.len()),
        _ => String::new(),
    }
}

// ----------------------------------------------------------------------
// Panes
// ----------------------------------------------------------------------

fn header(ui: &Ui) -> Line<'static> {
    let c = &ui.snap.counts;
    let mut spans = vec![
        Span::styled(" trk ", bold().add_modifier(Modifier::REVERSED)),
        Span::styled(format!(" {}  ", ui.scope_title()), bold()),
    ];
    if ui.scope != Scope::All {
        spans.push(Span::styled("global: ", dim()));
    }
    for (index, (g, n, label)) in [
        (Group::Attention, c.attention, "attention"),
        (Group::Running, c.running, "wip"),
        (Group::Waiting, c.waiting, "waiting"),
        (Group::Blocked, c.blocked, "blocked"),
    ]
    .into_iter()
    .enumerate()
    {
        let style = if n == 0 {
            dim()
        } else {
            Style::new().fg(group_color(g))
        };
        if index != 0 {
            spans.push(Span::raw(", "));
        }
        spans.push(Span::styled(format!("{label}={n}"), style));
    }
    Line::from(spans)
}

fn checks_status(ui: &Ui) -> Line<'static> {
    let queue = &ui.snap.queue;
    let (status, color) = match queue.status {
        QueueStatus::Running => ("running", Color::Green),
        QueueStatus::Working => ("working", Color::Green),
        QueueStatus::Stopped => ("stopped", Color::DarkGray),
        QueueStatus::Down => ("down", Color::Red),
        QueueStatus::Unmanaged => ("unmanaged", Color::Yellow),
        QueueStatus::Restarting => ("restarting", Color::Yellow),
    };
    let mut spans = vec![Span::styled(
        format!(" queue: {status}"),
        Style::new().fg(color),
    )];
    if let Some(failure) = &queue.last_failure {
        if let Some(retry) = &failure.next_retry_at {
            let seconds = until(retry, ui.now).unwrap_or(0);
            spans.push(Span::styled(
                if seconds > 0 {
                    format!(" · retry in {}", span_secs(seconds))
                } else {
                    " · retry now".into()
                },
                Style::new().fg(Color::Yellow),
            ));
        }
        let mut text = format!(
            " · failures {}: {}",
            failure.consecutive_failures,
            first_line(&failure.message)
        );
        if let Some(exit) = failure.exit {
            text.push_str(&format!(" (exit {exit})"));
        }
        if let Some(signal) = failure.signal {
            text.push_str(&format!(" (signal {signal})"));
        }
        spans.push(Span::styled(text, Style::new().fg(Color::Yellow)));
    }

    let due = ui
        .snap
        .issues
        .iter()
        .filter(|i| i.waiting.as_ref().is_some_and(|w| w.due))
        .count();
    let checks = ui
        .snap
        .issues
        .iter()
        .filter(|i| {
            i.waiting.as_ref().is_some_and(|w| {
                w.accepted.as_ref().is_some_and(|accepted| {
                    matches!(accepted.payload, trk_core::waits::WaitPayload::Gated { .. })
                })
            })
        })
        .count();
    match &queue.runner {
        Some(r) => {
            let mut status = format!(" · pid={}", r.pid);
            if let Some(id) = &r.current_issue_id {
                status.push_str(&format!(" · running {id}"));
                if let Some(s) = r
                    .current_started_at
                    .as_deref()
                    .and_then(|t| until(t, ui.now))
                {
                    status.push_str(&format!(" {}", span_secs((-s).max(0))));
                }
            }
            if let Some(next) = &r.next_pass_at {
                let seconds = until(next, ui.now).unwrap_or(0);
                status.push_str(&format!(
                    " · next pass {}",
                    if seconds > 0 {
                        format!("in {}", span_secs(seconds))
                    } else {
                        "now".into()
                    }
                ));
            }
            if let Some(pause) = r.pause_seconds {
                status.push_str(&format!(" · pause {}", span_secs(pause)));
            }
            spans.push(Span::styled(status, Style::new().fg(Color::Green)));
            let mut queued: Vec<_> = ui
                .snap
                .issues
                .iter()
                .filter_map(|i| {
                    let w = i.waiting.as_ref()?;
                    Some((w.queue_position?, i.id.as_str(), w))
                })
                .collect();
            queued.sort_unstable_by_key(|(position, _, _)| *position);
            for (_, id, waiting) in queued {
                spans.push(Span::styled(
                    format!(" · {id} {}", waiting_status(waiting, ui.now)),
                    Style::new().fg(Color::Cyan),
                ));
            }
        }
        _ if checks > 0 => spans.push(Span::styled(
            format!(" · no runner, {due} due"),
            Style::new().fg(Color::Yellow),
        )),
        _ => {}
    }
    if !ui.busy.is_empty() {
        spans.push(Span::styled(
            format!("   … {}", ui.busy.join(", ")),
            Style::new().fg(Color::Magenta),
        ));
    }
    Line::from(spans)
}

/// The line under an issue's title: who holds it, what it waits for, and
/// what stands in its way.
fn row_more(i: &DashIssue, ui: &Ui) -> String {
    let now = ui.now;
    let mut parts: Vec<String> = i.attention.iter().skip(1).cloned().collect();
    if let Some(w) = &i.waiting {
        if let Some(accepted) = &w.accepted {
            parts.extend(match &accepted.payload {
                trk_core::waits::WaitPayload::Manual => Some("manual".into()),
                trk_core::waits::WaitPayload::Gated { gate } => {
                    Some(format!("gated {}", gate.gate))
                }
            });
        }
        if w.phase.is_some() {
            parts.push(waiting_status(w, now));
        }
        if let Some(result) = &w.result {
            parts.push(crate::gate_view::record_summary(result));
        }
        if let Some(r) = &w.reason {
            parts.push(format!("for {}", first_line(r)));
        }
    }
    if let Some(result) = &i.gate_result {
        parts.push(crate::gate_view::record_summary(result));
    }
    if i.wake_count > 0 {
        parts.push(format!("wakes {}/{}", i.wake_count, ui.snap.max_wakes));
    }
    if let Some(s) = &i.session {
        if s.actor.starts_with("agent:") {
            let mut who = match (&s.agent, &s.harness) {
                (Some(a), Some(h)) => format!("{a} ({h})"),
                (Some(a), None) => a.clone(),
                _ => short_actor(&s.actor),
            };
            if let Some(t) = &s.terminal {
                who.push_str(&format!(" in {t}"));
            }
            parts.push(who);
            if let Some(status) = &s.diagnostics {
                parts.push(format!(
                    "terminal {} · harness {} · claim {}",
                    observed(&status["terminal_presence"], "present", "gone", "unknown"),
                    observed(&status["harness_ready"], "ready", "not ready", "unverified"),
                    status["claim_authority"].as_str().unwrap_or("none"),
                ));
            } else {
                parts.push(
                    match s.alive {
                        Some(true) => "session alive",
                        Some(false) => "session ended",
                        None => "session unknown",
                    }
                    .into(),
                );
            }
        } else {
            parts.push(format!("claimed by {}", short_actor(&s.actor)));
        }
        if s.active {
            parts.push(format!("since {}", relative(&s.claimed_at, now)));
            // The lease of an agent in flight is already at the right.
            if i.group != Group::Running
                && let Some(l) = &s.lease_until
            {
                let left = until(l, now).unwrap_or(0);
                parts.push(if left >= 0 {
                    format!("lease {}", span_secs(left))
                } else {
                    format!("lease expired {} ago", span_secs(left))
                });
            }
        }
    }
    let satisfied = i.blocker_mode.is_satisfied(&i.blocked_by);
    let open: Vec<String> = i
        .blocked_by
        .iter()
        .filter(|b| !satisfied && !b.is_done())
        .map(|b| {
            let status = b.close_reason.as_deref().unwrap_or(b.state.as_str());
            if b.epic != i.epic {
                format!(
                    "{} [{}] {} ({})",
                    b.id,
                    b.epic.as_deref().unwrap_or("No epic"),
                    b.title,
                    status
                )
            } else {
                format!("{} {} ({status})", b.id, b.title)
            }
        })
        .collect();
    if !open.is_empty() {
        parts.push(format!("blocked by {}", open.join(", ")));
    }
    if !i.blocks.is_empty() {
        let ids: Vec<&str> = i.blocks.iter().map(|b| b.id.as_str()).collect();
        parts.push(format!("blocker for {}", ids.join(", ")));
    }
    parts.join(" · ")
}

enum Row {
    Node(usize),
    /// The second line of an issue, with its hierarchy gutter.
    More(String, usize),
}

fn disclosure(
    ui: &Ui,
    key: Focus,
    label: &str,
    count: usize,
    indent: usize,
    width: usize,
) -> Line<'static> {
    let selected = ui.focus().as_ref() == Some(&key);
    let arrow = if ui.is_folded(&key) { "▸" } else { "▾" };
    let prefix = format!(
        "{}{} {arrow} ",
        " ".repeat(indent),
        if selected { "›" } else { " " }
    );
    let count = match &key {
        Focus::Section(_) => format!(" {count}"),
        Focus::Epic(_, Some(epic)) => format!(" · {count}/{}", ui.snap.epic_totals[epic]),
        _ => format!(" · {count}"),
    };
    let style = match key {
        Focus::Section(group) => bold().fg(group_color(group)),
        _ => dim(),
    };
    let label_style = if matches!(key, Focus::Epic(_, Some(_))) {
        style.add_modifier(Modifier::BOLD)
    } else {
        style
    };
    let label_style = match key {
        Focus::Section(Group::Blocked) => label_style.fg(Color::Red),
        _ => label_style,
    };
    let line = Line::from(vec![
        Span::styled(prefix, style),
        Span::styled(
            fit(label, width.saturating_sub(indent + 4 + count.width())),
            label_style,
        ),
        Span::styled(count, dim()),
    ]);
    if selected {
        line.style(Style::new().add_modifier(Modifier::REVERSED))
    } else {
        line
    }
}

fn list(frame: &mut Frame, area: Rect, ui: &mut Ui) {
    let mut title = if !ui.filtered() {
        format!(" Issues · {} ", ui.rows.len())
    } else {
        format!(" Issues · {} of {} ", ui.rows.len(), ui.snap.issues.len())
    };
    if !ui.filter.is_empty() {
        title.push_str(&format!("· /{} ", ui.filter));
    }
    if let Some(tag) = &ui.tag_filter {
        title.push_str(&format!(
            "· tag: {} ",
            if tag.is_empty() { "[unset]" } else { tag }
        ));
    }
    let block = Block::bordered().title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if ui.visible.is_empty() {
        let text = if ui.snap.issues.is_empty() {
            "No open issues. Press c to create one."
        } else {
            "Nothing matches the filter. Esc clears all filters."
        };
        frame.render_widget(Paragraph::new(text).style(dim()), inner);
        return;
    }

    let mut rows = vec![];
    let mut selected_line = 0;
    for (n, node) in ui.visible.iter().enumerate() {
        if n == ui.selected {
            selected_line = rows.len();
        }
        rows.push(Row::Node(n));
        if let Node::Issue { index, indent } = node {
            let more = row_more(&ui.snap.issues[*index], ui);
            if !more.is_empty() {
                rows.push(Row::More(more, *indent));
            }
        }
    }

    // Keep both issue lines in view, plus its headings when they fit.
    let height = inner.height as usize;
    let mut first_wanted = selected_line;
    while first_wanted > 0
        && matches!(
            &rows[first_wanted - 1],
            Row::Node(n) if !matches!(ui.visible[*n], Node::Issue { .. })
        )
    {
        first_wanted -= 1;
    }
    let last_wanted = match rows.get(selected_line + 1) {
        Some(Row::More(..)) => selected_line + 1,
        _ => selected_line,
    };
    first_wanted = first_wanted.max((last_wanted + 1).saturating_sub(height));
    if last_wanted >= ui.list_top + height {
        ui.list_top = last_wanted + 1 - height;
    }
    if first_wanted < ui.list_top {
        ui.list_top = first_wanted;
    }
    ui.list_top = ui.list_top.min(rows.len().saturating_sub(height));

    let width = inner.width as usize;
    let (id_width, type_width) = ui.rows.iter().fold((0, 0), |(id_width, type_width), idx| {
        let i = &ui.snap.issues[*idx];
        (
            id_width.max(i.id.width()),
            type_width.max(i.issue_type.width()),
        )
    });
    // Use the same columns in every bucket and reserve the hierarchy gutter
    // before assigning room to columns, title, and right-hand status.
    let gutter = ui
        .visible
        .iter()
        .map(|node| match node {
            Node::Issue { indent, .. } => *indent,
            _ => 0,
        })
        .max()
        .unwrap_or(0);
    let id_width = id_width.min(width.saturating_sub(gutter + 20));
    let type_width = type_width.min(width.saturating_sub(gutter + id_width + 18));
    let fixed = 2 + 2 + 1 + id_width + 2 + type_width + 2;
    let repo_width = if ui.labels.is_empty() {
        0
    } else {
        ui.rows
            .iter()
            .map(|idx| ui.repository_label(&ui.snap.issues[*idx]).width())
            .max()
            .unwrap_or(0)
            .min(24)
            .min(width.saturating_sub(gutter + fixed + 14))
    };
    let title_indent = fixed + if repo_width > 0 { repo_width + 2 } else { 0 };
    let mut targets = Vec::new();
    let lines: Vec<Line> = rows
        .iter()
        .skip(ui.list_top)
        .take(height)
        .enumerate()
        .map(|(y, row)| match row {
            Row::Node(n) => match &ui.visible[*n] {
                Node::Section { group, count } => disclosure(
                    ui,
                    Focus::Section(*group),
                    &group.label().to_uppercase(),
                    *count,
                    0,
                    width,
                ),
                Node::Epic { group, epic, count } => disclosure(
                    ui,
                    Focus::Epic(*group, epic.clone()),
                    epic.as_deref().unwrap_or("No epic"),
                    *count,
                    2,
                    width,
                ),
                Node::Issue { index, indent } => {
                    let i = &ui.snap.issues[*index];
                    let selected = *n == ui.selected;
                    // A reversed row carries no colours of its own.
                    let st = |s: Style| if selected { Style::new() } else { s };
                    let info = fit(
                        &row_info(i, ui.now),
                        (width * 2 / 5)
                            .min(36)
                            .min(width.saturating_sub(title_indent + gutter + 9)),
                    );
                    let room = width.saturating_sub(title_indent + indent + info.width() + 1);
                    // The link chip gives way before the title does.
                    let chip = link_chip(i)
                        .map(|c| format!("  {c}"))
                        .filter(|c| room >= c.width() + 16)
                        .unwrap_or_default();
                    // Epic tags use only spare room: drop them before clipping
                    // the title, link chip, or right-hand status.
                    let tag_room = room.saturating_sub(i.title.width() + chip.width());
                    let tag = i
                        .epic
                        .as_deref()
                        .filter(|_| !ui.group_epics && tag_room > 4)
                        .map(|epic| format!("  [{}]", fit(epic, tag_room - 4)))
                        .unwrap_or_default();
                    let mut tag = tag;
                    let mut spare = tag_room.saturating_sub(tag.width());
                    for name in &i.tags {
                        let needed = name.width() + 4;
                        if needed <= spare {
                            tag.push_str("  [");
                            tag.push_str(name);
                            tag.push(']');
                            spare -= needed;
                        }
                    }
                    let title = fit(&i.title, room.saturating_sub(chip.width() + tag.width()));
                    let pad = room.saturating_sub(title.width() + chip.width() + tag.width()) + 1;
                    if !chip.is_empty() {
                        // Leading padding and the +N count are not part of the link.
                        let label_width = 2 + fit(i.links[0].text(), 24).width();
                        targets.push(LinkTarget {
                            area: Rect::new(
                                inner.x + (indent + title_indent + title.width() + 2) as u16,
                                inner.y + y as u16,
                                label_width as u16,
                                1,
                            ),
                            issue: Some(*index),
                            link: 0,
                        });
                    }
                    let info_style = if i.group == Group::Attention {
                        Style::new().fg(Color::Red)
                    } else {
                        dim()
                    };
                    let mut repository = fit(ui.repository_label(i), repo_width);
                    if repo_width > 0 {
                        repository.push_str(
                            &" ".repeat(repo_width.saturating_sub(repository.width()) + 2),
                        );
                    }
                    let line = Line::from(vec![
                        Span::raw(" ".repeat(*indent)),
                        Span::raw(if selected { "› " } else { "  " }),
                        Span::styled(i.priority.clone(), st(priority_style(&i.priority))),
                        Span::raw(" "),
                        Span::styled(fit(&i.id, id_width), id_style(ui.light)),
                        Span::raw(" ".repeat(id_width.saturating_sub(i.id.width()))),
                        Span::raw("  "),
                        Span::styled(
                            format!("{:<type_width$}", fit(&i.issue_type, type_width)),
                            st(dim()),
                        ),
                        Span::raw("  "),
                        Span::styled(repository, st(Style::new().fg(Color::Cyan))),
                        Span::raw(title),
                        Span::styled(chip, st(Style::new().fg(Color::Cyan))),
                        Span::styled(tag, st(dim())),
                        Span::raw(" ".repeat(pad)),
                        Span::styled(info, st(info_style)),
                    ]);
                    if selected {
                        line.style(Style::new().add_modifier(Modifier::REVERSED))
                    } else {
                        line
                    }
                }
            },
            Row::More(more, gutter) => {
                // Under the title, including the grouped issue's gutter.
                let indent = (title_indent + gutter).min(width);
                Line::from(vec![
                    Span::raw(" ".repeat(indent)),
                    Span::styled(fit(more, width.saturating_sub(indent)), dim()),
                ])
            }
        })
        .collect();
    ui.link_targets.extend(targets);
    frame.render_widget(Paragraph::new(lines), inner);
}

fn field(label: &str, value: impl Into<String>) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("  {label:<9} "), dim()),
        Span::raw(value.into()),
    ])
}

fn section(title: &str) -> Line<'static> {
    let color = if title == "BLOCKED" {
        Color::Red
    } else {
        Color::Blue
    };
    Line::from(Span::styled(
        title.to_string(),
        Style::new().fg(color).add_modifier(Modifier::BOLD),
    ))
}

fn observed<'a>(value: &Value, yes: &'a str, no: &'a str, unknown: &'a str) -> &'a str {
    match value.as_bool() {
        Some(true) => yes,
        Some(false) => no,
        None => unknown,
    }
}

fn run_diagnostics(status: &Value) -> Vec<Line<'static>> {
    let mut lines = vec![
        field("run", status["id"].as_str().unwrap_or("?")),
        field(
            "launcher",
            status["launcher"].as_str().unwrap_or("(unrecorded)"),
        ),
        field(
            "authority",
            status["claim_authority"].as_str().unwrap_or("none"),
        ),
        field(
            "presence",
            observed(
                &status["terminal_presence"],
                "terminal present",
                "terminal gone",
                "unknown",
            ),
        ),
        field(
            "harness",
            status["harness_activity"]
                .as_str()
                .zip(status["harness"].as_str())
                .map(|(state, harness)| format!("{harness}({state})"))
                .unwrap_or_else(|| {
                    observed(
                        &status["harness_ready"],
                        "verified ready",
                        "not ready",
                        "unverified",
                    )
                    .into()
                }),
        ),
    ];
    if let Some(result) = status
        .get("result")
        .filter(|result| result["evidence"].is_object())
    {
        lines.extend(
            crate::gate_view::fields(result)
                .into_iter()
                .map(|(label, value)| field(&label, value)),
        );
    }
    for receipt in status["delivery"]["inbox"].as_array().into_iter().flatten() {
        lines.push(field(
            "delivery",
            format!(
                "{} · {}{}",
                receipt["message_id"].as_str().unwrap_or("?"),
                receipt["state"].as_str().unwrap_or("unknown"),
                receipt["reason"]
                    .as_str()
                    .map_or_else(String::new, |reason| format!(" · {reason}")),
            ),
        ));
    }
    if let Some(detail) = status["delivery"]["wake"]["detail"].as_str() {
        lines.push(field("wake", detail));
    }
    if let Some(action) = status["recovery"].as_str() {
        lines.push(field("recovery", action));
    }
    lines
}

fn edge(e: &Edge, light: bool) -> Line<'static> {
    let (glyph, style) = match e.state {
        State::Closed if e.is_done() => ("✓", dim()),
        State::Closed => ("×", Style::new().fg(Color::Yellow)),
        State::Claimed => ("▶", Style::new().fg(Color::Green)),
        State::Waiting => ("◷", Style::new().fg(Color::Cyan)),
        State::Open => ("○", Style::new()),
    };
    Line::from(vec![
        Span::styled(format!("  {glyph} "), style),
        Span::styled(e.id.clone(), id_style(light)),
        Span::raw(" "),
        Span::styled(format!("{} ", e.priority), priority_style(&e.priority)),
        Span::styled(e.title.clone(), style),
        Span::styled(
            format!(
                "  {}",
                e.close_reason.as_deref().unwrap_or(e.state.as_str())
            ),
            dim(),
        ),
        Span::styled(
            format!(" · {}", repository_path(e.repository.as_ref())),
            dim(),
        ),
    ])
}

/// Markdown shown as text: headings bold, code dimmed, the rest as written.
fn markdown(text: &str, out: &mut Vec<Line<'static>>) {
    let mut code = false;
    for l in text.lines() {
        if l.trim_start().starts_with("```") {
            code = !code;
            continue;
        }
        let style = if code {
            Style::new().fg(Color::Cyan)
        } else if l.starts_with('#') {
            bold()
        } else {
            Style::new()
        };
        out.push(Line::from(Span::styled(format!("  {l}"), style)));
    }
}

fn repository_path(repository: Option<&Repository>) -> &str {
    repository.map_or("No repository", |r| &r.checkout.primary_root)
}

fn detail_lines(
    i: &DashIssue,
    detail: Option<&Detail>,
    ui: &Ui,
) -> (Vec<Line<'static>>, Vec<(usize, usize)>) {
    let mut links = Vec::new();
    let now = ui.now;
    let mut out = vec![
        Line::from(Span::styled(i.title.clone(), bold())),
        Line::from(vec![
            Span::styled(i.priority.clone(), priority_style(&i.priority)),
            Span::styled(format!(" · {} · ", i.issue_type), dim()),
            Span::styled(
                format!(
                    "{} {}",
                    group_glyph(i.group),
                    if i.group == Group::Running {
                        "WIP".into()
                    } else {
                        i.group.label().to_lowercase()
                    }
                ),
                Style::new().fg(group_color(i.group)),
            ),
            Span::styled(
                format!(" · {} · updated {}", i.state, relative(&i.updated_at, now)),
                dim(),
            ),
        ]),
    ];
    out.push(field("repository", repository_path(i.repository.as_ref())));
    out.push(Line::default());
    out.push(section("Tags"));
    if i.tags.is_empty() {
        out.push(field("tags", "[unset]"));
    } else {
        for tag in &i.tags {
            out.push(field("tag", tag.clone()));
            match ui.snap.tags.get(tag) {
                Some(instructions) if !instructions.is_empty() => markdown(instructions, &mut out),
                Some(_) => out.push(Line::from(Span::styled("  No instructions.", dim()))),
                None => out.push(Line::from(Span::styled(
                    "  Definition removed — membership retained; no instructions available.",
                    dim(),
                ))),
            }
        }
    }
    out.push(Line::default());
    out.push(field(
        "blockers",
        match i.blocker_mode {
            trk_core::model::BlockerMode::All => "all",
            trk_core::model::BlockerMode::Any => "any",
        },
    ));
    for why in &i.attention {
        out.push(Line::from(Span::styled(
            format!("! {why}"),
            Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
        )));
    }
    if let Some(wake) = &i.wake {
        out.push(Line::default());
        out.push(section("Automation wake"));
        out.push(field("reason", wake.detail.clone()));
        if let Some(action) = &wake.next_action {
            out.push(field("next", action.clone()));
        }
    }
    if let Some(result) = &i.gate_result {
        out.push(Line::default());
        out.push(section("Last accepted gate result"));
        out.extend(
            crate::gate_view::fields(&serde_json::json!(result))
                .into_iter()
                .map(|(label, value)| field(&label, value)),
        );
        out.push(field(
            "recovery",
            if i.state == State::Open {
                format!("Inspect evidence before retrying; trk run {} --json", i.id)
            } else {
                format!(
                    "Inspect claim before repair; trk show {} --with runs,claims --json",
                    i.id
                )
            },
        ));
    }

    link_lines(&i.links, &mut out, &mut links);

    if let Some(s) = &i.session {
        out.push(Line::default());
        let agent = s.actor.starts_with("agent:");
        out.push(section(match (agent, s.active) {
            (true, true) => "Session",
            (true, false) => "Session (ended its claim, waiting)",
            (false, true) => "Claim",
            (false, false) => "Claim (ended to wait)",
        }));
        if agent {
            out.push(field(
                "agent",
                match (&s.agent, &s.harness) {
                    (Some(a), Some(h)) => format!("{a} ({h})"),
                    (Some(a), None) => a.clone(),
                    _ => short_actor(&s.actor),
                },
            ));
        }
        out.push(field("actor", s.actor.clone()));
        if let Some(t) = &s.terminal {
            out.push(field("terminal", t.clone()));
        }
        if let Some(w) = &s.worktree {
            out.push(field("worktree", tilde(w)));
        }
        out.push(field("claimed", relative(&s.claimed_at, now)));
        if s.active
            && let Some(l) = &s.lease_until
        {
            let left = until(l, now).unwrap_or(0);
            out.push(field(
                "lease",
                if left >= 0 {
                    format!("expires in {}", span_secs(left))
                } else {
                    format!("expired {} ago", span_secs(left))
                },
            ));
        }
        if let Some(status) = &s.diagnostics {
            out.extend(run_diagnostics(status));
        } else if agent {
            let (text, style) = match s.alive {
                Some(true) => ("running", Style::new().fg(Color::Green)),
                Some(false) => ("gone", Style::new().fg(Color::Red)),
                None => ("unknown (another host, or not started yet)", dim()),
            };
            out.push(Line::from(vec![
                Span::styled(format!("  {:<10}", "server"), dim()),
                Span::styled(text, style),
            ]));
        }
    }

    if let Some(w) = &i.waiting {
        out.push(Line::default());
        out.push(section("Waiting"));
        if let Some(r) = &w.reason {
            out.push(field("for", r.clone()));
        }
        let gated = w
            .accepted
            .as_ref()
            .and_then(|accepted| match &accepted.payload {
                trk_core::waits::WaitPayload::Gated { gate } => Some(gate),
                _ => None,
            });
        if let Some(gate) = gated {
            out.push(field("kind", "gated"));
            out.push(field("gate", gate.gate.clone()));
            out.push(field(
                "pass",
                match gate.on_pass {
                    OnPass::Close => "closes the issue",
                    OnPass::Wake => "wakes the same session",
                },
            ));
            out.push(field("state", waiting_status(w, now)));
            if let Some(next) = &w.next_check_at {
                out.push(field("next", next.clone()));
            }
            if let Some(result) = &w.result {
                out.extend(
                    crate::gate_view::fields(&serde_json::json!(result))
                        .into_iter()
                        .map(|(label, value)| field(&label, value)),
                );
            } else {
                out.push(field("last check", "not checked"));
            }
        } else {
            out.push(field("kind", "manual"));
            out.push(field(
                "recovery",
                format!("Human: trk resume {} --message \"<decision>\" --json; or trk close {} --json / trk reopen {} --json", i.id, i.id, i.id),
            ));
        }
    }
    if i.wake_count > 0 {
        out.push(field(
            "wakes",
            format!(
                "{} of {} gate-attention wakes used",
                i.wake_count, ui.snap.max_wakes
            ),
        ));
    }

    if !i.blocked_by.is_empty() {
        out.push(Line::default());
        out.push(section("Blockers"));
        out.extend(i.blocked_by.iter().map(|issue| edge(issue, ui.light)));
    }
    if !i.blocks.is_empty() {
        out.push(Line::default());
        out.push(section("Blocker for"));
        out.extend(i.blocks.iter().map(|issue| edge(issue, ui.light)));
    }
    let mut runs = ui
        .snap
        .check_runs
        .iter()
        .filter(|run| run.issue_id == i.id)
        .peekable();
    if runs.peek().is_some() {
        out.push(Line::default());
        out.push(section("Gate check history · newest first"));
        for run in runs {
            out.push(field(
                "check",
                format!(
                    "{} · {} · {}ms",
                    run.result,
                    relative(&run.at, now),
                    run.duration_ms
                ),
            ));
            if let Some(wake) = &run.wake {
                out.push(field("wake", wake.detail.clone()));
                if let Some(action) = &wake.next_action {
                    out.push(field("next", action.clone()));
                }
            }
            if !run.output.is_empty() {
                out.extend(run.output.lines().map(|line| Line::from(line.to_owned())));
            }
        }
    }

    let Some(d) = detail else {
        return (out, links);
    };
    prose(&d.content, &d.notes, &d.events, now, &mut out);
    (out, links)
}

fn link_lines(
    items: &[trk_core::model::Link],
    out: &mut Vec<Line<'static>>,
    links: &mut Vec<(usize, usize)>,
) {
    if !items.is_empty() {
        out.push(Line::default());
        out.push(section("Links"));
        for (n, l) in items.iter().enumerate() {
            links.push((out.len(), n));
            let style = Style::new()
                .fg(Color::Cyan)
                .add_modifier(Modifier::UNDERLINED);
            let mut spans = vec![Span::raw("  "), Span::styled("↗ ", style)];
            if let Some(label) = &l.label {
                spans.push(Span::styled(format!("{label}  "), style));
            }
            spans.push(Span::styled(
                l.url.clone(),
                Style::new()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::UNDERLINED),
            ));
            if n == 0 {
                spans.push(Span::styled("  (l opens it)", dim()));
            }
            out.push(Line::from(spans));
        }
    }
}

fn prose(
    content: &IssueContent,
    notes: &[Value],
    events: &[Event],
    now: jiff::Timestamp,
    out: &mut Vec<Line<'static>>,
) {
    match content {
        IssueContent::LegacyDescription { text } => {
            out.push(Line::default());
            out.push(section("Description"));
            if text.trim().is_empty() {
                out.push(Line::from(Span::styled("  (none)", dim())));
            } else {
                markdown(text, out);
            }
        }
        IssueContent::Fields {
            fields, answers, ..
        } => {
            for label in fields {
                out.push(Line::default());
                out.push(section(label));
                markdown(&answers[label], out);
            }
        }
    }

    let notes: Vec<&Value> = notes.iter().filter(|n| n["body"].is_string()).collect();
    if !notes.is_empty() {
        out.push(Line::default());
        out.push(section(&format!("Notes · {}", notes.len())));
        for (nth, n) in notes.iter().rev().enumerate() {
            if nth > 0 {
                out.push(Line::default());
            }
            out.push(Line::from(Span::styled(
                format!(
                    "  {} · {}",
                    relative(n["at"].as_str().unwrap_or(""), now),
                    short_actor(n["actor"].as_str().unwrap_or(""))
                ),
                Style::new().fg(Color::Yellow),
            )));
            markdown(n["body"].as_str().unwrap_or(""), out);
        }
    }

    out.push(Line::default());
    out.push(section("History"));
    for e in events.iter().rev().filter(|e| e.op != "note") {
        out.push(Line::from(vec![
            Span::styled(format!("  {:>8}  ", relative(&e.at, now)), dim()),
            Span::raw(describe(e)),
            Span::styled(format!("  {}", short_actor(&e.actor)), dim()),
        ]));
    }
}

fn detail(frame: &mut Frame, area: Rect, ui: &mut Ui) {
    let (id, index, lines, links) = if let Some(view) = &ui.reader {
        let mut lines = vec![
            Line::from(Span::styled(view.title.clone(), bold())),
            field("state", view.state.as_str()),
            field("repository", repository_path(view.repository.as_ref())),
        ];
        let mut links = Vec::new();
        link_lines(&view.links, &mut lines, &mut links);
        if let Some(deps) = &view.deps
            && !deps.blocked_by.is_empty()
        {
            lines.push(section("Blockers"));
            lines.extend(deps.blocked_by.iter().map(|e| edge(e, ui.light)));
        }
        prose(
            &view.content,
            view.notes.as_deref().unwrap_or_default(),
            view.events.as_deref().unwrap_or_default(),
            ui.now,
            &mut lines,
        );
        (&view.id, None, lines, links)
    } else if let Some(i) = ui.issue() {
        let loaded = ui
            .detail
            .as_ref()
            .filter(|(id, _)| *id == i.id)
            .map(|(_, d)| d);
        let (lines, links) = detail_lines(i, loaded, ui);
        let Node::Issue { index, .. } = ui.visible[ui.selected] else {
            unreachable!()
        };
        (&i.id, Some(index), lines, links)
    } else {
        frame.render_widget(Block::bordered().title(" Details "), area);
        return;
    };
    let block = Block::bordered().title(Line::from(vec![
        Span::raw(" "),
        Span::styled(id.as_str(), id_style(ui.light)),
        Span::raw(" "),
    ]));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.is_empty() {
        return;
    }
    let paragraphs: Vec<_> = lines
        .into_iter()
        .map(|line| {
            let paragraph = Paragraph::new(line).wrap(Wrap { trim: false });
            let height = paragraph.line_count(inner.width);
            (paragraph, height)
        })
        .collect();
    let height: usize = paragraphs.iter().map(|(_, height)| height).sum();
    ui.detail_scroll = ui.detail_scroll.min(
        height
            .saturating_sub(inner.height as usize)
            .min(u16::MAX as usize) as u16,
    );
    let mut top = 0;
    let mut links = links.into_iter().peekable();
    for (line, (paragraph, height)) in paragraphs.into_iter().enumerate() {
        let link = if links.peek().is_some_and(|(n, _)| *n == line) {
            links.next().map(|(_, link)| link)
        } else {
            None
        };
        let skip = (ui.detail_scroll as usize).saturating_sub(top).min(height);
        let y = top.saturating_sub(ui.detail_scroll as usize);
        top += height;
        if skip == height || y >= inner.height as usize {
            continue;
        }
        let area = Rect::new(
            inner.x,
            inner.y + y as u16,
            inner.width,
            (height - skip).min(inner.height as usize - y) as u16,
        );
        frame.render_widget(paragraph.scroll((skip as u16, 0)), area);
        let Some(link) = link else { continue };
        // Only link spans are underlined: padding and keyboard hints are excluded.
        for y in area.y..area.bottom() {
            let mut x = area.x;
            while x < area.right() {
                if !frame.buffer_mut()[(x, y)]
                    .modifier
                    .contains(Modifier::UNDERLINED)
                {
                    x += 1;
                    continue;
                }
                let left = x;
                while x < area.right()
                    && frame.buffer_mut()[(x, y)]
                        .modifier
                        .contains(Modifier::UNDERLINED)
                {
                    x += 1;
                }
                ui.link_targets.push(LinkTarget {
                    area: Rect::new(left, y, x - left, 1),
                    issue: index,
                    link,
                });
            }
        }
    }
}

fn activity(frame: &mut Frame, area: Rect, ui: &Ui) {
    let block = Block::bordered().title(if ui.scope == Scope::All {
        " Activity "
    } else {
        " Activity · all repositories "
    });
    let inner = block.inner(area);
    let width = inner.width as usize;
    let lines: Vec<Line> = ui
        .snap
        .activity
        .iter()
        .take(inner.height as usize)
        .map(|e| {
            let when = format!("{:>8}  ", relative(&e.at, ui.now));
            let id = e.issue_id.as_deref().unwrap_or("");
            let who = format!("  {}", short_actor(&e.actor));
            let room = width.saturating_sub(when.width() + id.width() + 2 + who.width());
            let color = match e.op.as_str() {
                "close" => Color::Green,
                "claim" => Color::Cyan,
                "note" => Color::Yellow,
                _ => Color::Reset,
            };
            Line::from(vec![
                Span::styled(when, dim()),
                Span::styled(id, id_style(ui.light)),
                Span::raw("  "),
                Span::styled(fit(&describe(e), room), Style::new().fg(color)),
                Span::styled(who, dim()),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn worker_state(worker: &WorkerStatus) -> String {
    let mut states = vec![];
    if !worker.configured {
        states.push("unconfigured");
    }
    if !worker.setting.enabled {
        states.push("paused (new starts disabled)");
    }
    match worker.status.as_str() {
        "down" => states.push("service down"),
        "backoff" => states.push("failed / retry backoff"),
        "running" => states.push("running"),
        _ => {}
    }
    if worker.attempts.iter().any(|a| a["phase"] != "started") {
        states.push("uncertain launch (slot retained)");
    }
    if worker
        .setting
        .last_dispatch
        .as_ref()
        .is_some_and(|d| d["decision"] == "failed")
    {
        states.push("failed last dispatch");
    }
    if worker.selection.error.is_some() {
        states.push("selection error");
    }
    match worker.selection.decision.as_str() {
        "full" => states.push("full"),
        "no_match" => states.push("no ready match"),
        "view_limit" => states.push("saved view limit zero"),
        _ => {}
    }
    if worker.attempts.iter().any(|a| a["state"] == "waiting") {
        states.push("waiting-to-land (owns slot)");
    }
    if states.is_empty() {
        states.push("ready selection");
    }
    states.join(" · ")
}

fn worker_lines(ui: &Ui) -> Vec<Line<'static>> {
    let Some(w) = ui.worker() else {
        return vec![Line::from("No workers configured or retained.")];
    };
    let mut lines = vec![];
    if let Some(preview) = ui.previews.get(&w.worker) {
        lines.push(section("Preview · read-only · p refresh"));
        lines.push(Line::from(if preview.error {
            "Preview failed:"
        } else {
            "Preview result (no launches):"
        }));
        lines.extend(preview.text.lines().map(|s| Line::from(s.to_owned())));
        lines.push(Line::default());
    }
    lines.extend([
        field("Worker", &w.worker),
        field(
            "Owned issue (←/→ select, Enter open)",
            ui.slot_issue().unwrap_or("(no occupied slot)"),
        ),
        field("State", worker_state(w)),
        field("Intent / service", format!("{} / {}", w.intent, w.status)),
        field("Query", w.query.as_deref().unwrap_or("(not configured)")),
        field(
            "Slots",
            format!(
                "{} occupied / {} total · {} available",
                w.occupied,
                w.slots.map_or_else(|| "?".into(), |n| n.to_string()),
                w.available,
            ),
        ),
        field("Selection", &w.selection.decision),
        field(
            "Selected IDs (snapshot, not reserved)",
            if w.selection.issues.is_empty() {
                "(none)".into()
            } else {
                w.selection.issues.join(", ")
            },
        ),
        field("Next action", &w.next_action),
        Line::from("s start worker · x pause new starts · p preview (read-only)"),
        Line::from("Pausing does not cancel existing sessions or waiting checks."),
    ]);
    if !ui.previews.contains_key(&w.worker) {
        lines.push(Line::from(
            "Preview not requested. p runs worker tick NAME --dry-run only.",
        ));
    }
    if let Some(error) = &w.selection.error {
        lines.push(field("Selection error", error.to_string()));
    }
    lines.push(section("Occupied slots · ←/→ select · Enter owned issue"));
    if w.attempts.is_empty() {
        lines.push(Line::from("(none)"));
    }
    // Show the selected slot first, so any slot remains reachable without
    // scrolling past every earlier diagnostic.
    if let Some(a) = w.attempts.get(ui.worker_slot) {
        lines.push(field(
            "Selected slot",
            format!(
                "{} / {} · {} · {} · {}",
                ui.worker_slot + 1,
                w.attempts.len(),
                a["issue"].as_str().unwrap_or("?"),
                if a["state"] == "waiting" {
                    "waiting-to-land (owns slot)"
                } else {
                    a["state"].as_str().unwrap_or("?")
                },
                a["phase"].as_str().unwrap_or("?"),
            ),
        ));
        for key in ["actor", "host", "pid", "created_at", "diagnostic"] {
            if let Some(value) = a.get(key) {
                lines.push(field(
                    key,
                    value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_owned),
                ));
            }
        }
        if let Some(status) = a.get("diagnostics") {
            lines.extend(run_diagnostics(status));
        }
    }
    for (n, a) in w.attempts.iter().enumerate() {
        lines.push(Line::from(format!(
            "{} slot {}: {} · {} · {}",
            if n == ui.worker_slot { ">" } else { " " },
            n + 1,
            a["issue"].as_str().unwrap_or("?"),
            if a["state"] == "waiting" {
                "waiting-to-land (owns slot)"
            } else {
                a["state"].as_str().unwrap_or("?")
            },
            a["phase"].as_str().unwrap_or("?"),
        )));
    }
    lines.push(section("Retained diagnostics"));
    if let Some(failure) = &w.setting.last_failure {
        lines.push(field(
            "Last failure",
            format!("{} · {}", failure.at, failure.message),
        ));
        lines.push(field(
            "Failure details",
            format!(
                "{} consecutive · exit {:?} · signal {:?}",
                failure.consecutive_failures, failure.exit, failure.signal,
            ),
        ));
        lines.push(field(
            "Next retry",
            failure
                .next_retry_at
                .as_deref()
                .unwrap_or("(none scheduled)"),
        ));
    } else {
        lines.push(field("Last failure", "(none recorded)"));
    }
    lines.push(section("Last dispatch"));
    if let Some(dispatch) = &w.setting.last_dispatch {
        lines.extend(
            serde_json::to_string_pretty(dispatch)
                .unwrap_or_else(|_| dispatch.to_string())
                .lines()
                .map(|s| Line::from(s.to_owned())),
        );
    } else {
        lines.push(Line::from("(none recorded)"));
    }
    lines.push(field(
        "Intent set by",
        w.setting.set_by.as_deref().unwrap_or("(not recorded)"),
    ));
    lines.push(field(
        "Intent set at",
        w.setting.set_at.as_deref().unwrap_or("(not recorded)"),
    ));
    lines.push(field(
        "Supervisor",
        w.supervisor.as_ref().map_or_else(
            || "none observed".into(),
            |s| format!("pid {} on {}", s.pid, s.host),
        ),
    ));
    lines.push(field("Log", w.log_path.display().to_string()));
    lines
}

fn scrolling_pane(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    lines: Vec<Line<'static>>,
    scroll: &mut u16,
) {
    let block = Block::bordered().title(format!(" {title} "));
    let inner = block.inner(area);
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    let max = paragraph
        .line_count(inner.width.max(1))
        .saturating_sub(inner.height as usize)
        .min(u16::MAX as usize) as u16;
    *scroll = (*scroll).min(max);
    frame.render_widget(paragraph.scroll((*scroll, 0)).block(block), area);
}

fn automation(frame: &mut Frame, area: Rect, ui: &mut Ui) {
    let focused = |focus| {
        if ui.automation_focus == focus {
            " [focus]"
        } else {
            ""
        }
    };
    let worker_title = format!(
        "Workers · {}{}",
        ui.snap.workers.len(),
        focused(AutomationFocus::Workers)
    );
    let detail_title = format!("Worker details{}", focused(AutomationFocus::Detail));
    let checks_title = format!("Waiting checks{}", focused(AutomationFocus::Checks));
    let checks_focus = ui.automation_focus == AutomationFocus::Checks;
    let [workers, details, checks] = Layout::vertical([
        Constraint::Length(if checks_focus {
            3
        } else {
            (area.height / 4).clamp(3, 8)
        }),
        Constraint::Min(if checks_focus { 3 } else { 5 }),
        Constraint::Length(if checks_focus {
            area.height.saturating_sub(6)
        } else {
            4
        }),
    ])
    .areas(area);
    let block = Block::bordered().title(format!(" {worker_title} "));
    let inner = block.inner(workers);
    let visible = (inner.height as usize).max(1);
    ui.worker_selected = ui
        .worker_selected
        .min(ui.snap.workers.len().saturating_sub(1));
    ui.worker_top = ui.worker_top.min(ui.worker_selected);
    if ui.worker_selected >= ui.worker_top + visible {
        ui.worker_top = ui.worker_selected + 1 - visible;
    }
    let rows: Vec<_> = ui
        .snap
        .workers
        .iter()
        .enumerate()
        .skip(ui.worker_top)
        .take(visible)
        .map(|(n, w)| {
            Line::from(format!(
                "{} {} · {}/{} · {}",
                if n == ui.worker_selected { ">" } else { " " },
                w.worker,
                w.occupied,
                w.slots.map_or_else(|| "?".into(), |n| n.to_string()),
                worker_state(w),
            ))
        })
        .collect();
    frame.render_widget(
        Paragraph::new(if rows.is_empty() {
            vec![Line::from("(none)")]
        } else {
            rows
        })
        .block(block),
        workers,
    );
    let lines = worker_lines(ui);
    scrolling_pane(
        frame,
        details,
        &detail_title,
        lines,
        &mut ui.automation_scroll,
    );
    let mut lines = vec![
        checks_status(ui),
        field(
            "Queue intent",
            if ui.snap.queue.setting.enabled {
                "enabled"
            } else {
                "paused"
            },
        ),
        Line::from("Use w to return to issues."),
    ];
    for issue in &ui.snap.issues {
        if let Some(waiting) = &issue.waiting {
            lines.push(field(&issue.id, waiting_status(waiting, ui.now)));
        }
    }
    if !ui.snap.issues.iter().any(|i| i.waiting.is_some()) {
        lines.push(Line::from("No waiting issues or checks."));
    }
    if let Some(failure) = &ui.snap.queue.last_failure {
        lines.push(field(
            "Last queue failure",
            format!("{} · {}", failure.at, failure.message),
        ));
    }
    scrolling_pane(frame, checks, &checks_title, lines, &mut ui.checks_scroll);
}

fn hints(ui: &Ui) -> String {
    if ui.reader.is_some() {
        return " Esc back  # mentions  j/k scroll  l open link  q quit".into();
    }
    if ui.automation {
        return match ui.automation_focus {
            AutomationFocus::Workers => {
                " j/k workers · Enter details · s start · x pause · p preview"
            }
            AutomationFocus::Detail => " j/k scroll · ←/→ slot · Enter issue · p preview",
            AutomationFocus::Checks => " j/k scroll · S start queue · X stop queue · L queue log",
        }
        .into();
    }
    let mut keys = vec!["w Automation", "j/k move", "B repo", "T filter tags"];
    if ui.zoom {
        keys.insert(0, "# mentions");
    }
    if ui.attention.is_some() {
        keys.insert(0, "! attention");
    }
    if let Some(i) = ui.issue() {
        if i.state == State::Waiting {
            keys.push("v resume");
        }
        keys.push("t edit tags");
    }
    keys.push(if ui.zoom { "⏎ list" } else { "⏎ details" });
    keys.push(if ui.group_epics {
        "E group: epic"
    } else {
        "E group: off"
    });
    keys.extend(["? help", "q quit"]);
    if let Some(i) = ui.issue() {
        if !i.links.is_empty() {
            keys.push("l open link");
        }
        if runnable(i) {
            keys.push("r run");
        }
        if i.session.as_ref().is_some_and(|s| s.terminal.is_some()) {
            keys.push("a attach");
            keys.push("s send");
        }
        keys.push("m note");
        keys.push("x close");
        if i.state == State::Waiting {
            keys.push("o reopen");
        }
        if i.state == State::Claimed {
            keys.push("u release");
        }
        keys.push("p priority");
        keys.push("e edit");
    }
    keys.extend(["c create", "/ filter"]);
    format!(" {}", keys.join("  "))
}

fn resume_footer(frame: &mut Frame, area: Rect, prompt: &ResumePrompt) {
    // Keep the end of the append-only input and its cursor visible.
    let mut room = usize::from(area.width.saturating_sub(4));
    let mut start = prompt.text.len();
    for (index, ch) in prompt.text.char_indices().rev() {
        let Some(left) = room.checked_sub(ch.width().unwrap_or(0)) else {
            break;
        };
        room = left;
        start = index;
    }
    let text = &prompt.text[start..];
    let label = if area.width < 44 {
        " Replacement if gone: "
    } else {
        " Start replacement if original is gone: "
    };
    let choice = if prompt.start_if_gone { "ON" } else { "OFF" };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(format!(" Resume {} — instructions (required):", prompt.id)).style(bold()),
            Line::from(vec![Span::raw(" > "), Span::raw(text)]),
            Line::from(vec![Span::raw(label), Span::styled(choice, bold())]),
            Line::from(" Tab toggle · Enter resume · Esc cancel").style(dim()),
        ]),
        area,
    );
    if area.height >= 2 && area.width > 0 {
        frame.set_cursor_position(Position::new(
            area.x + ((3 + text.width()) as u16).min(area.width - 1),
            area.y + 1,
        ));
    }
}

fn footer(frame: &mut Frame, area: Rect, ui: &Ui) {
    if let Mode::Resume(prompt) = &ui.mode {
        resume_footer(frame, area, prompt);
        return;
    }
    let prompt = |label: &str, text: &str| -> (Line<'static>, usize) {
        let label = format!(" {label} ");
        let x = label.width() + text.width();
        (
            Line::from(vec![
                Span::styled(label, bold().add_modifier(Modifier::REVERSED)),
                Span::raw(format!(" {text}")),
            ]),
            x + 1,
        )
    };
    let typed = match &ui.mode {
        Mode::Filter => Some(prompt("filter", &ui.filter)),
        Mode::Input { kind, text } => Some(prompt(
            match kind {
                Input::Note => "note",
                Input::Send => "send text only",
            },
            text,
        )),
        _ => None,
    };
    if let Some((line, x)) = typed {
        frame.render_widget(Paragraph::new(line), area);
        frame.set_cursor_position(Position::new(
            area.x + (x as u16).min(area.width.saturating_sub(1)),
            area.y,
        ));
        return;
    }
    let paragraph = match &ui.status {
        Some(s) if s.error => Paragraph::new(s.text.as_str())
            .style(Style::new().fg(Color::Red).add_modifier(Modifier::BOLD)),
        Some(s) => {
            Paragraph::new(format!(" {}", first_line(&s.text))).style(Style::new().fg(Color::Green))
        }
        None => Paragraph::new(hints(ui)).style(dim()),
    };
    frame.render_widget(paragraph.wrap(Wrap { trim: false }), area);
}

fn popup(frame: &mut Frame, title: &str, lines: Vec<Line<'static>>) {
    let area = frame.area();
    let width = lines
        .iter()
        .map(Line::width)
        .max()
        .unwrap_or(0)
        .max(title.width() + 2) as u16
        + 4;
    let width = width.min(area.width);
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    let height = paragraph
        .line_count(width.saturating_sub(4).max(1))
        .saturating_add(2)
        .min(area.height as usize) as u16;
    let rect = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 3,
        width,
        height,
    );
    frame.render_widget(Clear, rect);
    frame.render_widget(
        paragraph.block(
            Block::bordered()
                .title(format!(" {title} "))
                .border_style(Style::new().fg(Color::Yellow))
                .padding(ratatui::widgets::Padding::horizontal(1)),
        ),
        rect,
    );
}

const HELP: &[(&str, &str)] = &[
    (
        "B",
        "filter: all repositories, no repository, or a checkout",
    ),
    (
        "c",
        "create: No repository by default, or choose a checkout",
    ),
    (
        "#",
        "in details: follow a mention; Esc returns to the origin",
    ),
    ("r", "run: start an agent session on a ready issue"),
    (
        "click",
        "open a link chip or a link in details (no modifier)",
    ),
    (
        "w",
        "Automation: Workers and separate Waiting checks; w/Esc back",
    ),
    (
        "Tab",
        "Automation: focus workers, worker details, waiting checks",
    ),
    (
        "s / x / p",
        "Automation: start / pause new starts / read-only preview",
    ),
    (
        "← → / Enter",
        "Automation details: select occupied slot / open owned issue",
    ),
    (
        "j k ↑ ↓",
        "move through visible section headers, epic headers and issues",
    ),
    ("g G", "first, last visible header or issue"),
    (
        "Enter",
        "fold/unfold a header; on an issue open details, again returns",
    ),
    ("j k  PgDn PgUp", "scroll the details when they are open"),
    ("/", "filter by id, title, priority or group; Esc clears"),
    (
        "T",
        "filter by one tag or [unset]; combines with text; c clears tag filter",
    ),
    (
        "t",
        "edit issue tags: Space toggle, c clear draft, Enter save, Esc cancel",
    ),
    (
        "",
        "Tag picker: j/k choose, PgUp/PgDn pages, Home/End first/last",
    ),
    (
        "",
        "Tag picker: ←/→ or h/l scroll full name and instructions",
    ),
    (
        "",
        "Text/tag filters reveal folded matches; Esc clears both and restores folds",
    ),
    (
        "",
        "Folds start expanded and persist until this dashboard exits",
    ),
    (
        "E",
        "group: epic/off; toggle epic grouping inside every state group",
    ),
    ("", ""),
    (
        "a",
        "attach: go to the existing session terminal (focus or attach)",
    ),
    ("s", "send text only; does not restore a waiting claim"),
    (
        "v",
        "resume with instructions; start a replacement if confirmed gone",
    ),
    (
        "",
        "Resume: replacement is on by default; Tab toggles it; Esc cancels",
    ),
    ("l", "open link: open the issue's first link in the browser"),
    ("m", "add a note"),
    ("x", "close as done or abandoned"),
    ("o", "reopen a waiting issue"),
    ("u", "release: return the claimed issue to open"),
    ("R", "reap: end claims whose session has ended"),
    ("p", "set the priority"),
    ("e edit", " ($EDITOR)"),
    ("", ""),
    ("?", "this help"),
    ("q  Ctrl-C", "quit"),
];

fn tag_picker(
    frame: &mut Frame,
    ui: &Ui,
    id: Option<&str>,
    selected: usize,
    tags: &BTreeSet<String>,
) -> u16 {
    let options = ui.tag_options();
    let filter = id.is_none();
    let count = options.len() + usize::from(filter);
    let selected = selected.min(count.saturating_sub(1));
    let area = frame.area();
    let width = area.width.min(88);
    let height = area.height.min(26);
    let rect = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 3,
        width,
        height,
    );
    let title = match id {
        Some(id) => format!(
            " Tags · {id} · {}/{} ",
            usize::from(count > 0) + selected,
            count
        ),
        None => format!(" Filter tags · {}/{} ", selected + 1, count),
    };
    let block = Block::bordered()
        .title(title)
        .border_style(Style::new().fg(Color::Yellow));
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if inner.is_empty() {
        return 0;
    }
    let hints = Paragraph::new(vec![
        Line::from("↑/↓ j/k choose · PgUp/PgDn · Home/End"),
        Line::from(if filter {
            "Enter apply · c clear filter · Esc cancel"
        } else {
            "Space toggle · Enter save · c clear draft · Esc cancel"
        }),
        Line::from("←/→ h/l scroll name/instructions"),
    ])
    .style(dim())
    .wrap(Wrap { trim: false });
    let hint_height = hints
        .line_count(inner.width)
        .min(inner.height.saturating_sub(1) as usize) as u16;
    let content_height = inner.height.saturating_sub(hint_height);
    let description_height = content_height.saturating_sub(1) / 2;
    let [choices, description, keys] = Layout::vertical([
        Constraint::Min(1),
        Constraint::Length(description_height),
        Constraint::Length(hint_height),
    ])
    .areas(inner);
    let top = selected.saturating_sub(choices.height.saturating_sub(1) as usize);
    let names = std::iter::once("")
        .take(usize::from(filter))
        .chain(options.iter().map(String::as_str));
    let lines: Vec<Line> = names
        .enumerate()
        .skip(top)
        .take(choices.height as usize)
        .map(|(n, name)| {
            let chosen = if filter {
                ui.tag_filter.as_deref() == Some(name)
            } else {
                tags.contains(name)
            };
            let label = if filter && n == 0 {
                "[unset]".to_string()
            } else if !ui.snap.tags.contains_key(name) {
                format!("{name} (definition removed)")
            } else {
                name.to_string()
            };
            let line = Line::from(format!(
                "{}{} {}",
                if n == selected { "›" } else { " " },
                if chosen { "[x]" } else { "[ ]" },
                fit(&label, choices.width.saturating_sub(5) as usize),
            ));
            if n == selected {
                line.style(Style::new().add_modifier(Modifier::REVERSED))
            } else {
                line
            }
        })
        .collect();
    if count == 0 {
        frame.render_widget(
            Paragraph::new("No tags defined or assigned.").style(dim()),
            choices,
        );
    } else {
        frame.render_widget(Paragraph::new(lines), choices);
    }
    let name = if filter && selected == 0 {
        None
    } else {
        options.get(selected.saturating_sub(usize::from(filter)))
    };
    let mut lines = vec![];
    if let Some(name) = name {
        lines.push(Line::from(Span::styled(name.clone(), bold())));
        match ui.snap.tags.get(name) {
            Some(text) if !text.is_empty() => markdown(text, &mut lines),
            Some(_) => lines.push(Line::from("No instructions.")),
            None => lines.push(Line::from(
                "Definition removed — existing membership may be retained or removed; cannot newly assign.",
            )),
        }
    } else if filter {
        lines.push(Line::from(Span::styled("[unset]", bold())));
        lines.push(Line::from(
            "Matches issues with no assigned tags, not removed definitions.",
        ));
    }
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    let max_scroll = paragraph
        .line_count(description.width.max(1))
        .saturating_sub(description.height as usize)
        .min(u16::MAX as usize) as u16;
    frame.render_widget(
        paragraph.scroll((ui.tag_scroll.min(max_scroll), 0)),
        description,
    );
    frame.render_widget(hints, keys);
    ui.tag_scroll.min(max_scroll)
}

fn overlay(frame: &mut Frame, ui: &mut Ui) {
    let id = ui.issue().map(|i| i.id.clone()).unwrap_or_default();
    let keys = |text: &str| Line::from(Span::styled(text.to_string(), dim()));
    match &ui.mode {
        Mode::Pick(menu) => {
            let count = usize::from(frame.area().height.saturating_sub(5)).max(1);
            let start = menu
                .selected
                .saturating_sub(count / 2)
                .min(menu.choices.len().saturating_sub(count));
            let mut lines: Vec<_> = menu
                .choices
                .iter()
                .enumerate()
                .skip(start)
                .take(count)
                .map(|(index, (label, _))| {
                    let width = frame.area().width.saturating_sub(6) as usize;
                    // Paths frequently share a long prefix. Preserve the distinguishing
                    // end on narrow terminals and wrap the selected entry in full.
                    let text = if index == menu.selected || label.width() <= width {
                        label.clone()
                    } else {
                        let mut start = label.len();
                        let mut used = 1;
                        for (pos, ch) in label.char_indices().rev() {
                            used += ch.width().unwrap_or(0);
                            if used > width {
                                break;
                            }
                            start = pos;
                        }
                        format!("…{}", &label[start..])
                    };
                    if index == menu.selected {
                        Line::from(Span::styled(
                            format!("› {text}"),
                            bold().add_modifier(Modifier::REVERSED),
                        ))
                    } else {
                        Line::from(format!("  {text}"))
                    }
                })
                .collect();
            lines.push(keys("↑↓ choose   Enter select   Esc cancel"));
            popup(frame, menu.title, lines);
        }
        Mode::Tags { id, selected, tags } => {
            ui.tag_scroll = tag_picker(frame, ui, id.as_deref(), *selected, tags);
        }
        Mode::Help => popup(
            frame,
            "Keys",
            HELP.iter()
                .map(|(k, what)| {
                    Line::from(vec![
                        Span::styled(format!("{k:<16}"), Style::new().fg(Color::Yellow)),
                        Span::raw(what.to_string()),
                    ])
                })
                .collect(),
        ),
        Mode::Confirm(c) => {
            let (title, text) = match c {
                Confirm::Run => ("Run", format!("Start an agent session on {id}?")),
                Confirm::Reopen => ("Reopen", format!("Return {id} to open and end its wait?")),
                Confirm::Release => (
                    "Release",
                    format!("Release the claim on {id}? Its session is not stopped."),
                ),
                Confirm::Reap => (
                    "Reap",
                    "Release every claim whose session has ended?".to_string(),
                ),
                Confirm::StopQueue => (
                    "Stop queue",
                    "Disable the queue and stop its local runner? Automatic restarts stop too."
                        .to_string(),
                ),
                Confirm::Worker { name, start } => (
                    if *start {
                        "Start worker"
                    } else {
                        "Pause new starts"
                    },
                    format!(
                        "{} worker {name}? Existing sessions and waiting checks are not cancelled.",
                        if *start {
                            "Start automatic admissions for"
                        } else {
                            "Pause new starts for"
                        },
                    ),
                ),
            };
            popup(
                frame,
                title,
                vec![
                    Line::from(text),
                    Line::default(),
                    keys("y yes    n / Esc no"),
                ],
            );
        }
        Mode::CloseReason => {
            let mut lines = vec![Line::from(format!("Close {id} as:"))];
            if ui.issue().is_some_and(|i| i.state == State::Claimed) {
                lines.push(Line::from(Span::styled(
                    "It is claimed: closing overrides the claimant.",
                    Style::new().fg(Color::Red),
                )));
            }
            lines.push(Line::default());
            lines.push(keys("d done    a abandoned    Esc cancel"));
            popup(frame, "Close", lines);
        }
        Mode::Priority => popup(
            frame,
            "Priority",
            vec![
                Line::from(format!("Priority of {id}:")),
                Line::default(),
                keys("0 urgent   1 high   2 normal   3 low   Esc cancel"),
            ],
        ),
        _ => {}
    }
}

pub fn draw(frame: &mut Frame, ui: &mut Ui) {
    ui.link_targets.clear();
    let area = frame.area();
    if ui.automation {
        let [top, body, bottom] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Min(1),
            Constraint::Length(if ui.status.is_some() { 3 } else { 2 }),
        ])
        .areas(area);
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(format!(" {} · Automation", ui.project)).style(bold()),
                Line::from("w back · Tab focus · ? help"),
            ]),
            top,
        );
        automation(frame, body, ui);
        footer(frame, bottom, ui);
        overlay(frame, ui);
        return;
    }
    let activity_height = match area.height {
        _ if ui.zoom || ui.reader.is_some() => 0,
        0..18 => 0,
        18..30 => 6,
        _ => 9,
    };
    // Leave room for actionable command-error hints rather than clipping
    // them off the right edge of the terminal.
    let footer_height = match &ui.mode {
        Mode::Resume(_) => 4,
        Mode::Normal if ui.status.as_ref().is_some_and(|s| s.error) => {
            4.min((area.height / 3).max(1))
        }
        _ => 1,
    };
    let [top, body, feed, bottom] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(3),
        Constraint::Length(activity_height),
        Constraint::Length(footer_height),
    ])
    .areas(area);
    let status = match &ui.attention {
        Some(attention) if !attention.summary.is_empty() => Line::from(format!(
            " {} · ! attention · w Automation",
            attention.summary
        ))
        .style(Style::new().fg(Color::Yellow)),
        _ if ui.attention_only => Line::from(" Attention only · ! or Esc to show all").style(dim()),
        _ => checks_status(ui),
    };
    frame.render_widget(Paragraph::new(vec![header(ui), status]), top);
    if ui.zoom || ui.reader.is_some() {
        detail(frame, body, ui);
    } else {
        list(frame, body, ui);
    }
    if activity_height > 0 {
        activity(frame, feed, ui);
    }
    footer(frame, bottom, ui);
    overlay(frame, ui);
}

/// Style IDs at their structured render sites, not words in prose.
fn id_style(light: bool) -> Style {
    let mint = Color::Rgb(190, 245, 221);
    let teal = Color::Rgb(13, 67, 62);
    let (fg, bg) = if light { (teal, mint) } else { (mint, teal) };
    Style::new()
        .fg(fg)
        .bg(bg)
        .remove_modifier(Modifier::REVERSED | Modifier::DIM | Modifier::HIDDEN)
}

#[cfg(test)]
mod wake_tests {
    use super::*;
    use trk_core::ops::{CheckResult, CheckRun, NewIssue};
    use trk_core::wake::{WakeDisposition, WakeStatus};
    use trk_core::{Store, StoreOpts};

    #[test]
    fn issue_detail_explains_automation_and_check_history() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
        let id = store
            .write("human:test@example.com", false, |c| {
                c.create(NewIssue {
                    title: "Missed wake".into(),
                    ..Default::default()
                })
            })
            .unwrap();
        store
            .write("human:test@example.com", false, |c| {
                c.check_run_record(
                    &id,
                    CheckResult::Failed,
                    &CheckRun {
                        exit: Some(1),
                        timed_out: false,
                        output: "**gate diagnostics**\n<raw output>".into(),
                    },
                    25,
                    Some(&WakeDisposition {
                        status: WakeStatus::GoneTerminal,
                        detail: "Original terminal is gone".into(),
                        next_action: Some("Start a new session".into()),
                    }),
                )
            })
            .unwrap();
        let snap = store
            .read(None, |c| c.dashboard(0, &|_, _, _| None))
            .unwrap();
        let ui = Ui::new("test".into(), snap, store.now());
        let (lines, _) = detail_lines(ui.issue().unwrap(), None, &ui);
        let text = lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Automation wake"));
        assert!(text.contains("Original terminal is gone"));
        assert!(text.contains("Start a new session"));
        assert!(text.contains("Gate check history"));
        assert!(text.contains("**gate diagnostics**\n<raw output>"));
        assert!(!text.contains("waiting for your decision"));
    }
}

#[cfg(test)]
mod automation_tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use trk_core::worker::{WorkerSelection, WorkerSetting};

    fn worker(name: &str) -> WorkerStatus {
        WorkerStatus {
            setting: WorkerSetting {
                name: name.into(),
                enabled: false,
                set_by: Some("human:alice@example.com".into()),
                set_at: Some("2026-11-20T10:00:00Z".into()),
                last_failure: None,
                last_dispatch: None,
            },
            worker: name.into(),
            configured: true,
            query: Some("type=bug".into()),
            slots: Some(2),
            occupied: 0,
            available: 2,
            intent: "paused".into(),
            status: "disabled".into(),
            selection: WorkerSelection {
                decision: "no_match".into(),
                issues: vec![],
                error: None,
            },
            attempts: vec![],
            supervisor: None,
            log_path: "queue.log".into(),
            next_action: "Inspect ready issues.".into(),
        }
    }

    fn fixture() -> (tempfile::TempDir, trk_core::Store, Ui) {
        let dir = tempfile::tempdir().unwrap();
        let store = trk_core::Store::install(
            &dir.path().join("trk.db"),
            trk_core::StoreOpts {
                now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
                ..Default::default()
            },
        )
        .unwrap();
        let snap = store
            .read(None, |c| c.dashboard(0, &|_, _, _| None))
            .unwrap();
        let mut ui = Ui::new("test".into(), snap, store.now());
        ui.group_epics = false;
        ui.automation = true;
        (dir, store, ui)
    }

    fn screen(ui: &mut Ui, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| draw(f, ui)).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .chunks(width as usize)
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn release_activity_renders_actual_claim_ending_causes() {
        use serde_json::json;

        let (_dir, _store, mut ui) = fixture();
        for (payload, phrase) in [
            (json!({"reason": "waiting"}), "claim ended, waiting"),
            (json!({"reason": "closed"}), "claim ended (closed)"),
            (json!({"reason": "expired"}), "lease expired, open again"),
            (json!({"reason": "stolen"}), "claim taken over"),
            (json!({"reaped": true}), "session ended, open again"),
            (
                json!({"reaped": true, "worker_attempt": "attempt-1"}),
                "reservation cancelled before launch, open again",
            ),
            (
                json!({"worker_attempt": "attempt-1"}),
                "released, open again",
            ),
            (
                json!({"reaped": true, "worker_attempt": null}),
                "session ended, open again",
            ),
            (json!({"reason": "unclaimed"}), "released, open again"),
            (json!({}), "released, open again"),
        ] {
            ui.snap.activity = vec![Event {
                seq: 1,
                issue_id: Some("t-test".into()),
                actor: "human:test@example.com".into(),
                at: "2026-11-20T10:00:00Z".into(),
                op: "release".into(),
                payload,
            }];
            let mut terminal = Terminal::new(TestBackend::new(120, 5)).unwrap();
            terminal
                .draw(|f| {
                    let area = f.area();
                    activity(f, area, &ui);
                })
                .unwrap();
            let text = terminal
                .backend()
                .buffer()
                .content()
                .chunks(120)
                .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(text.contains(phrase), "{phrase}: {text}");
            if phrase.starts_with("reservation cancelled") {
                assert!(!text.contains("session ended"), "{text}");
            }
        }
    }

    #[test]
    fn automation_many_workers_remain_selectable_on_narrow_screens() {
        let (_dir, _store, mut ui) = fixture();
        ui.snap.workers = (0..35).map(|n| worker(&format!("worker-{n:02}"))).collect();
        for width in [32, 80] {
            ui.select_worker(usize::MAX);
            let text = screen(&mut ui, width, 18);
            assert!(text.contains("> worker-34"), "{text}");
            assert!(text.contains("Workers"), "{text}");
            assert!(text.contains("Waiting checks"), "{text}");
            ui.select_worker(0);
            let text = screen(&mut ui, width, 18);
            assert!(text.contains("> worker-00"), "{text}");
        }
    }

    #[test]
    fn automation_waiting_slot_opens_owned_issue_despite_filter_and_epic_grouping() {
        use trk_core::ops::{ClaimOpts, NewIssue, WaitOpts};
        let (_dir, mut store, mut ui) = fixture();
        let (running, waiting) = store
            .write("agent:omp:test", false, |c| {
                let running = c.create(NewIssue {
                    title: "Running".into(),
                    ..Default::default()
                })?;
                let waiting = c.create(NewIssue {
                    title: "Waiting".into(),
                    ..Default::default()
                })?;
                c.claim(&waiting, ClaimOpts::default())?;
                c.wait(
                    &waiting,
                    WaitOpts {
                        reason: Some("landing".into()),
                        ..Default::default()
                    },
                )?;
                Ok((running, waiting))
            })
            .unwrap();
        ui.snap = store
            .read(None, |c| c.dashboard(0, &|_, _, _| None))
            .unwrap();
        ui.snap
            .issues
            .iter_mut()
            .find(|i| i.id == waiting)
            .unwrap()
            .epic = Some("Owned".into());
        ui.group_epics = true;
        ui.refilter(None);
        let group = ui
            .snap
            .issues
            .iter()
            .find(|i| i.id == waiting)
            .unwrap()
            .group;
        ui.restore_focus(Some(Focus::Epic(group, Some("Owned".into()))));
        assert!(ui.toggle_header());
        ui.restore_focus(Some(Focus::Section(group)));
        assert!(ui.toggle_header());
        let mut w = worker("owned");
        w.occupied = 2;
        w.available = 0;
        w.selection.decision = "full".into();
        w.attempts = vec![
            serde_json::json!({"issue": running, "state": "claimed", "phase": "started"}),
            serde_json::json!({"issue": waiting, "state": "waiting", "phase": "started"}),
        ];
        assert!(worker_state(&w).contains("waiting-to-land (owns slot)"));
        assert!(worker_state(&w).contains("full"));
        ui.snap.workers.push(w);
        ui.filter = "hidden-by-filter".into();
        ui.tag_filter = Some("hidden-tag".into());
        ui.group_epics = true;
        ui.refilter(None);
        ui.select_slot(usize::MAX);
        assert_eq!(ui.slot_issue(), Some(waiting.as_str()));
        assert!(ui.open_owned_issue());
        assert_eq!(ui.issue().unwrap().id, waiting);
        assert_eq!(ui.issue().unwrap().state, State::Waiting);
        assert!(ui.zoom);
        assert!(!ui.automation);
        assert!(ui.group_epics);
        assert!(ui.filter.is_empty());
        assert!(ui.tag_filter.is_none());
    }

    #[test]
    fn automation_disabled_down_selection_errors_and_uncertain_launch_are_textual() {
        let mut w = worker("broken");
        assert!(worker_state(&w).contains("paused"));
        assert!(worker_state(&w).contains("no ready match"));
        w.setting.enabled = true;
        w.status = "down".into();
        assert!(worker_state(&w).contains("service down"));
        w.selection.error = Some(serde_json::json!({"message": "invalid saved view"}));
        w.attempts.push(serde_json::json!({
            "issue": "t-owned", "phase": "launching", "state": "claimed",
            "diagnostic": "Inspect launcher before releasing this claim.",
        }));
        w.setting.last_dispatch = Some(serde_json::json!({
            "decision": "failed",
            "results": [{"issue": "t-owned", "status": "failed", "error": {"message": "launcher failed"}}],
        }));
        w.setting.last_failure = Some(trk_core::queue::QueueFailure {
            at: "2026-11-20T09:59:55Z".into(),
            message: "external launch error".into(),
            exit: Some(3),
            signal: None,
            consecutive_failures: 2,
            next_retry_at: Some("2026-11-20T10:00:10Z".into()),
        });
        let state = worker_state(&w);
        for expected in [
            "selection error",
            "uncertain launch (slot retained)",
            "failed last dispatch",
        ] {
            assert!(state.contains(expected), "{state}");
        }
        let (_dir, _store, mut ui) = fixture();
        ui.snap.workers.push(w);
        ui.automation_focus = AutomationFocus::Detail;
        let mut seen = String::new();
        for _ in 0..180 {
            let text = screen(&mut ui, 38, 20);
            seen.push_str(
                &text
                    .replace('│', " ")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            seen.push(' ');
            ui.automation_scroll = ui.automation_scroll.saturating_add(1);
        }
        for expected in [
            "invalid saved view",
            "Inspect launcher",
            "launcher failed",
            "Next action",
            "external launch error",
        ] {
            assert!(seen.contains(expected), "missing {expected}");
        }
    }

    #[test]
    fn automation_preview_results_and_errors_survive_worker_navigation() {
        let (_dir, _store, mut ui) = fixture();
        ui.snap.workers = vec![worker("first"), worker("second")];
        ui.previews.insert(
            "first".into(),
            Status {
                text: "{\"results\":[{\"issue\":\"t-selected\",\"status\":\"preview\"}]}".into(),
                error: false,
            },
        );
        ui.previews.insert(
            "second".into(),
            Status {
                text: "saved view missing".into(),
                error: true,
            },
        );
        ui.select_worker(1);
        let text = worker_lines(&ui)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Preview failed:"));
        assert!(text.contains("saved view missing"));
        assert!(!text.contains("t-selected"));
        ui.select_worker(0);
        let text = worker_lines(&ui)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Preview result (no launches):"));
        assert!(text.contains("t-selected"));
        assert!(text.contains("\"status\":\"preview\""));
    }

    #[test]
    fn automation_pause_confirmation_keeps_worker_name_and_wraps_at_narrow_width() {
        let (_dir, _store, mut ui) = fixture();
        ui.snap.workers = vec![worker("alpha"), worker("beta")];
        ui.mode = Mode::Confirm(Confirm::Worker {
            name: "alpha".into(),
            start: false,
        });
        ui.select_worker(1);
        let text = screen(&mut ui, 38, 20);
        let flattened = text
            .replace('│', " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(flattened.contains("worker alpha?"), "{text}");
        assert!(!flattened.contains("worker beta?"), "{text}");
        assert!(flattened.contains("not cancelled"), "{text}");
        assert!(flattened.contains("y yes"), "{text}");
    }
}

#[cfg(test)]
mod gate_tests {
    use super::*;
    use serde_json::json;
    use trk_core::ops::NewIssue;
    use trk_core::{Store, StoreOpts};

    #[test]
    fn unknown_gate_detail_and_rows_render_evidence_not_manual_instructions() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
        store
            .write("human:test@example.com", false, |c| {
                c.create(NewIssue {
                    title: "External report".into(),
                    ..Default::default()
                })
            })
            .unwrap();
        let mut snap = store
            .read(None, |c| c.dashboard(0, &|_, _, _| None))
            .unwrap();
        let accepted = json!({
            "wait_id":"w-report", "revision":1, "accepted_at":"2026-12-08T10:00:00Z",
            "pending_work":"Read deployment report", "obligations":{}, "kind":"gated",
            "gate":"project.gates.unknown", "definition_fingerprint":"pinned",
            "inputs":{}, "context":{}, "handler":{},
            "display":{"fields":[{"key":"ready", "label":"Report readiness", "type":"boolean"}]},
            "schedule":{"interval_seconds":60, "timeout_ms":1000, "next_check_at":"2026-12-08T10:00:00Z"},
            "on_pass":"wake", "purpose":"prerequisite"
        });
        let result = json!({
            "result_id":"result-report", "wait_id":"w-report", "attempt_id":"attempt-report",
            "started_at":"2026-12-08T10:00:00Z", "finished_at":"2026-12-08T10:00:01Z",
            "last_checked_at":"2026-12-08T10:00:01Z", "accepted":accepted,
            "evidence":{"kind":"observation", "observation":{
                "protocol":"gate-v1", "outcome":"needs_attention", "summary":"Report unavailable",
                "primary_link":{"label":"Report", "url":"https://reports.example.org/42"},
                "facts":{"ready":{"type":"boolean", "value":null, "unknown_reason":"provider unavailable"}}
            }},
            "wake":{"status":"failed", "detail":"Original terminal gone"}
        });
        let mut waiting = accepted;
        waiting["phase"] = json!("stalled");
        waiting["due"] = json!(true);
        waiting["result"] = result;
        snap.issues[0].state = State::Waiting;
        snap.issues[0].group = Group::Waiting;
        snap.issues[0].waiting = Some(serde_json::from_value(waiting).unwrap());
        let ui = Ui::new("test".into(), snap, store.now());
        let issue = &ui.snap.issues[0];
        assert!(row_info(issue, ui.now).contains("due · no runner"));
        let row = row_more(issue, &ui);
        assert!(row.contains("gated project.gates.unknown"));
        assert!(row.contains("needs_attention: Report unavailable"));
        let text = detail_lines(issue, None, &ui)
            .0
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "Report readiness",
            "unknown: provider unavailable",
            "https://reports.example.org/42",
            "2026-12-08T10:00:01Z",
            "needs_attention",
            "delivery",
            "Original terminal gone",
            "Read deployment report",
        ] {
            assert!(text.contains(expected), "{expected}: {text}");
        }
        assert!(!text.contains("a person decides"));
        assert!(!text.contains("trk resume"));
    }
}

#[cfg(test)]
mod tag_tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use trk_core::ops::NewIssue;
    use trk_core::{Store, StoreOpts};

    fn fixture() -> Ui {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
        store
            .write("human:test@example.com", false, |c| {
                for title in ["Roof repair", "Roof paint", "Garden"] {
                    c.create(NewIssue {
                        title: title.into(),
                        ..Default::default()
                    })?;
                }
                Ok(())
            })
            .unwrap();
        let snap = store
            .read(None, |c| c.dashboard(0, &|_, _, _| None))
            .unwrap();
        let mut ui = Ui::new("test".into(), snap, store.now());
        ui.group_epics = false;
        ui.snap
            .tags
            .insert("repair".into(), "Inspect every joint.".into());
        ui.snap.tags.insert("paint".into(), String::new());
        for issue in &mut ui.snap.issues {
            match issue.title.as_str() {
                "Roof repair" => {
                    issue.tags.insert("repair".into());
                }
                "Garden" => {
                    issue.tags.insert("removed".into());
                }
                _ => {}
            }
        }
        ui.refilter(None);
        ui
    }

    fn screen(ui: &mut Ui, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| draw(f, ui)).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .chunks(width as usize)
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn tag_filter_composes_with_text_and_unset_excludes_removed_definitions() {
        let mut ui = fixture();
        ui.filter = "roof".into();
        ui.tag_filter = Some("repair".into());
        ui.refilter(None);
        assert_eq!(
            ui.rows
                .iter()
                .map(|n| ui.snap.issues[*n].title.as_str())
                .collect::<Vec<_>>(),
            ["Roof repair"]
        );
        ui.tag_filter = Some(String::new());
        ui.refilter(None);
        assert_eq!(
            ui.rows
                .iter()
                .map(|n| ui.snap.issues[*n].title.as_str())
                .collect::<Vec<_>>(),
            ["Roof paint"]
        );
        ui.filter.clear();
        ui.tag_filter = Some("removed".into());
        ui.refilter(None);
        assert_eq!(ui.issue().unwrap().title, "Garden");
    }

    #[test]
    fn tag_filter_reveals_matches_and_restores_unfiltered_folds() {
        let mut ui = fixture();
        let group = ui.snap.issues[0].group;
        ui.restore_focus(Some(Focus::Section(group)));
        assert!(ui.toggle_header());
        assert!(ui.visible.iter().all(|n| !matches!(n, Node::Issue { .. })));
        ui.tag_filter = Some("repair".into());
        ui.refilter(None);
        assert!(ui.visible.iter().any(|node| matches!(
            node, Node::Issue { index, .. } if ui.snap.issues[*index].title == "Roof repair"
        )));
        ui.restore_focus(Some(Focus::Section(group)));
        assert!(ui.toggle_header());
        ui.tag_filter = Some(String::new());
        ui.refilter(None);
        assert!(ui.visible.iter().any(|node| matches!(
            node, Node::Issue { index, .. } if ui.snap.issues[*index].title == "Roof paint"
        )));
        ui.tag_filter = None;
        ui.refilter(None);
        assert!(ui.visible.iter().all(|n| !matches!(n, Node::Issue { .. })));
    }

    #[test]
    fn membership_can_remove_draft_only_tag_after_snapshot_refresh() {
        let mut ui = fixture();
        let id = ui
            .snap
            .issues
            .iter()
            .find(|i| i.title == "Garden")
            .unwrap()
            .id
            .clone();
        let selected = ui
            .tag_options()
            .iter()
            .position(|name| name == "removed")
            .unwrap();
        ui.mode = Mode::Tags {
            id: Some(id.clone()),
            selected,
            tags: BTreeSet::from(["removed".into()]),
        };
        for issue in &mut ui.snap.issues {
            issue.tags.remove("removed");
        }
        assert!(ui.tag_options().contains(&"removed".to_string()));
        assert!(ui.tag_key(KeyCode::Char(' ')).is_none());
        let saved = ui.tag_key(KeyCode::Enter).unwrap();
        assert_eq!(saved, (id, BTreeSet::new()));
        assert_eq!(ui.mode, Mode::Normal);
    }

    #[test]
    fn membership_cancel_discards_clear_and_removed_tags_cannot_be_newly_assigned() {
        let mut ui = fixture();
        let issue = ui
            .snap
            .issues
            .iter()
            .find(|i| i.title == "Roof repair")
            .unwrap();
        let id = issue.id.clone();
        let original = issue.tags.clone();
        let selected = ui
            .tag_options()
            .iter()
            .position(|name| name == "removed")
            .unwrap();
        ui.mode = Mode::Tags {
            id: Some(id.clone()),
            selected,
            tags: original.clone(),
        };
        ui.tag_key(KeyCode::Char(' '));
        assert!(matches!(&ui.mode, Mode::Tags { tags, .. } if tags == &original));
        ui.tag_key(KeyCode::Char('c'));
        assert!(matches!(&ui.mode, Mode::Tags { tags, .. } if tags.is_empty()));
        assert!(ui.tag_key(KeyCode::Esc).is_none());
        assert_eq!(
            ui.snap.issues.iter().find(|i| i.id == id).unwrap().tags,
            original
        );
        ui.tag_filter = Some("repair".into());
        ui.mode = Mode::Tags {
            id: None,
            selected: 0,
            tags: BTreeSet::new(),
        };
        ui.tag_key(KeyCode::Esc);
        assert_eq!(ui.tag_filter.as_deref(), Some("repair"));
        ui.mode = Mode::Tags {
            id: None,
            selected: 0,
            tags: BTreeSet::new(),
        };
        ui.tag_key(KeyCode::Enter);
        assert_eq!(ui.tag_filter.as_deref(), Some(""));
        assert_eq!(ui.issue().unwrap().title, "Roof paint");
        ui.mode = Mode::Tags {
            id: None,
            selected: 0,
            tags: BTreeSet::new(),
        };
        ui.tag_key(KeyCode::Char('c'));
        assert!(ui.tag_filter.is_none());
        assert_eq!(ui.rows.len(), 3);
    }

    #[test]
    fn list_tags_only_use_spare_width_and_detail_keeps_full_names_and_instructions() {
        let mut ui = fixture();
        let name = "長いタグ".repeat(30);
        let issue = ui
            .snap
            .issues
            .iter_mut()
            .find(|i| i.title == "Roof repair")
            .unwrap();
        issue.tags.insert(name.clone());
        let id = issue.id.clone();
        ui.refilter(Some(&id));
        let text = screen(&mut ui, 38, 14);
        assert!(text.contains("Roof"), "{text}");
        assert!(!text.contains("[repair]"), "{text}");
        let text = screen(&mut ui, 140, 18);
        assert!(text.contains("[repair]"), "{text}");
        let details = detail_lines(ui.issue().unwrap(), None, &ui)
            .0
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(details.contains(&name));
        assert!(details.contains("Inspect every joint."));
        assert!(details.contains("Definition removed"));
        let unset = ui
            .snap
            .issues
            .iter()
            .find(|i| i.title == "Roof paint")
            .unwrap();
        let details = detail_lines(unset, None, &ui)
            .0
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(details.contains("[unset]"));
        assert!(!details.contains("no assigned tags"));
        assert!(!details.contains("t edit tags"));
        assert!(!details.contains("Definition removed"));
    }

    #[test]
    fn many_picker_options_keep_selection_and_controls_visible_on_narrow_screen() {
        let mut ui = fixture();
        for n in 0..60 {
            ui.snap
                .tags
                .insert(format!("tag-{n:02}"), format!("Instructions {n}"));
        }
        ui.mode = Mode::Tags {
            id: None,
            selected: 0,
            tags: BTreeSet::new(),
        };
        ui.tag_key(KeyCode::End);
        let text = screen(&mut ui, 34, 20);
        assert!(text.contains("›[ ] tag-59"), "{text}");
        assert!(text.contains("Enter apply"), "{text}");
        assert!(text.contains("Esc cancel"), "{text}");
        assert!(text.contains("Instructions 59"), "{text}");
        let name = "z".repeat(200);
        ui.snap.tags.insert(
            name,
            format!("{}\nFINAL INSTRUCTIONS", "long instructions ".repeat(50)),
        );
        ui.tag_key(KeyCode::End);
        for _ in 0..100 {
            ui.tag_key(KeyCode::Right);
        }
        let text = screen(&mut ui, 34, 20);
        assert!(text.contains("FINAL INSTRUCTIONS"), "{text}");
        assert!(text.contains("Esc cancel"), "{text}");
    }
}
