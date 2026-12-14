//! `trk dashboard`: a live installation-wide overview in the terminal.
//!
//! The view is `trk_core::dashboard`'s snapshot, re-read when the database
//! changes. Quick writes (note, close, reopen, priority) go through the
//! store here; commands that take seconds or own the terminal (`run`,
//! `send`, `resume`, `edit`, `create`, attach) run as `trk` itself, so they behave
//! exactly as they do from the shell.

mod attention;
mod navigation;
mod rex;
mod ui;

use std::io::{IsTerminal, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use serde_json::Value;
use trk_core::dashboard::Dashboard;
use trk_core::error::{Code, Error, Result};
use trk_core::ops::Edit;
use trk_core::repository::Checkout;
use trk_core::{State, Store};

use crate::env::Env;
use crate::render::Out;
use crate::run;
use ui::{AutomationFocus, Confirm, Input, Mode, ResumePrompt, Status, Ui};

/// Events shown in the activity pane.
const ACTIVITY: usize = 30;
/// How often to look for changes, and to re-read regardless (clocks, session liveness).
const POLL: Duration = Duration::from_millis(250);
const REFRESH: Duration = Duration::from_secs(2);
const STATUS_TTL: Duration = Duration::from_secs(8);

/// Hand a link to the desktop's opener. Links are http(s) only (core checks).
fn open_url(url: &str) -> std::io::Result<()> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    Command::new(opener)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
}

pub fn snapshot(store: &Store, env: &Env) -> Result<Dashboard> {
    snapshot_for(store, env, None)
}

fn snapshot_for(store: &Store, env: &Env, checkout: Option<&Checkout>) -> Result<Dashboard> {
    store.read(None, |c| {
        let workers = crate::worker::snapshot(env, c, &c.queue()?)?;
        let worker_runs: std::collections::HashMap<_, _> = workers
            .iter()
            .flat_map(|worker| &worker.attempts)
            .filter_map(|attempt| Some((attempt["run_id"].as_str()?, &attempt["diagnostics"])))
            .collect();
        let mut dashboard = c.dashboard_with_sessions(ACTIVITY, checkout, &|session| {
            if let Some(run_id) = &session.run_id {
                let status = match worker_runs.get(run_id.as_str()) {
                    Some(status) => (*status).clone(),
                    None => serde_json::to_value(crate::run_status::inspect(
                        env,
                        c,
                        c.run_record(run_id)?,
                    )?)?,
                };
                session.alive = status["terminal_presence"].as_bool();
                session.diagnostics = Some(status);
            } else if session.actor.starts_with("agent:")
                && let Some(terminal) = session
                    .terminal
                    .as_deref()
                    .filter(|terminal| !terminal.trim().is_empty())
                && let Some(launcher) =
                    crate::launcher::for_claim(env, session.launcher.as_deref())?
            {
                session.alive =
                    run::session_alive(&launcher, session.host.as_deref(), Some(terminal));
            }
            Ok(())
        })?;
        if !workers.is_empty() {
            dashboard.workers = workers;
            dashboard.etag = dashboard.content_etag()?;
        }
        Ok(dashboard)
    })
}

struct Job {
    label: String,
    preview_worker: Option<String>,
    result: std::result::Result<String, String>,
}

enum JobReport {
    Message(String),
    Resume(String),
    Preview(String),
}

struct App<'a> {
    env: &'a Env,
    store: Store,
    ui: Ui,
    data_version: i64,
    refreshed: Instant,
    status_at: Instant,
    jobs: mpsc::Receiver<Job>,
    jobs_tx: mpsc::Sender<Job>,
    quit: bool,
    rex: Option<rex::Presentation>,
    reporter: Option<attention::Reporter>,
}

/// `trk dashboard`: a TUI, one snapshot, or one bounded JSON long poll.
pub fn dashboard(
    env: &Env,
    checkout: Option<&Checkout>,
    json: bool,
    wait_change: Option<&str>,
    timeout: Option<&str>,
    revive_queue: bool,
) -> Result<Out> {
    let timeout = timeout.map(wait_timeout).transpose()?;
    if revive_queue {
        crate::check::lifecycle::revive(env)?;
    }
    if let Some(etag) = wait_change {
        let timeout = timeout.unwrap_or(Duration::from_secs(240));
        let snap = wait_snapshot(env, checkout, etag, timeout)?;
        return Ok(Out::Data(serde_json::to_value(snap)?));
    }
    let interactive = !json && std::io::stdout().is_terminal() && std::io::stdin().is_terminal();
    let store = if interactive {
        env.store()?
    } else {
        Store::open_read_only(&env.loc.home.db, env.store_opts()?)?
    };
    // Interactive filters are local: details, workers and attention always
    // have the global view. A JSON reader receives only the requested rows.
    let snap = snapshot_for(&store, env, if interactive { None } else { checkout })?;
    if !interactive {
        return Ok(Out::Data(serde_json::to_value(&snap)?));
    }
    let project = String::from("All repositories");
    let (jobs_tx, jobs) = mpsc::channel();
    let rex = rex::start(&env.loc.home.dir, &project);
    let reporter = rex.as_ref().map(|_| attention::Reporter::default());
    let mut app = App {
        ui: Ui::new(project, snap, store.now()),
        env,
        store,
        data_version: 0,
        refreshed: Instant::now(),
        status_at: Instant::now(),
        jobs,
        jobs_tx,
        quit: false,
        rex,
        reporter,
    };
    if let Some(checkout) = checkout {
        app.store.read(None, |c| c.repository_id(checkout))?;
        app.ui.scope = navigation::Scope::Unregistered(checkout.clone());
        app.ui.refilter(None);
    }
    // Probe only for the interactive dashboard, before its event loop owns stdin.
    app.ui.light = terminal_light::luma().is_ok_and(|luma| luma > 0.6);
    app.data_version = app.read_version();
    app.after_snapshot();
    let mut terminal = ratatui::init();
    let result = execute!(std::io::stdout(), EnableMouseCapture)
        .map_err(Error::from)
        .and_then(|()| app.run(&mut terminal));
    let mouse_result = execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    mouse_result?;
    result.map(|()| Out::Silent(Value::Null))
}

fn wait_timeout(value: &str) -> Result<Duration> {
    let timeout = trk_core::config::parse_duration(value)?;
    Ok(Duration::from_secs(timeout.as_secs().clamp(0, 300) as u64))
}

fn wait_snapshot(
    env: &Env,
    checkout: Option<&Checkout>,
    etag: &str,
    timeout: Duration,
) -> Result<Dashboard> {
    // Rust ignores SIGPIPE by default. Restore prompt cancellation for clients
    // that explicitly send it; SIGTERM retains its default terminating action.
    struct PipeSignal(signal_hook::SigId);
    impl Drop for PipeSignal {
        fn drop(&mut self) {
            signal_hook::low_level::unregister(self.0);
        }
    }
    let pipe = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _signal = PipeSignal(signal_hook::flag::register(
        libc::SIGPIPE,
        std::sync::Arc::clone(&pipe),
    )?);
    let store = Store::open_read_only(&env.loc.home.db, env.store_opts()?)?;
    let version = || -> Result<i64> {
        Ok(store
            .conn()
            .query_row("PRAGMA data_version", [], |r| r.get(0))?)
    };
    let started = Instant::now();
    // Read the version BEFORE each snapshot, never after it: a writer that
    // commits during the read must still be noticed by the next poll.
    let mut data_version = version()?;
    let mut snap = snapshot_for(&store, env, checkout)?;
    let mut refreshed = Instant::now();
    loop {
        // A closed stdout pipe does not deliver SIGPIPE until the next write.
        // Detect an abandoned consumer while idle instead of waiting for timeout.
        let mut stdout = libc::pollfd {
            fd: libc::STDOUT_FILENO,
            events: libc::POLLOUT,
            revents: 0,
        };
        // SAFETY: stdout points to one initialized pollfd for the whole call.
        if unsafe { libc::poll(&mut stdout, 1, 0) } > 0
            && stdout.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "dashboard output closed",
            )
            .into());
        }
        if pipe.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "dashboard wait interrupted by SIGPIPE",
            )
            .into());
        }
        if snap.etag != etag || started.elapsed() >= timeout {
            return Ok(snap);
        }
        std::thread::sleep(POLL.min(timeout.saturating_sub(started.elapsed())));
        let current_version = version()?;
        if current_version != data_version
            || refreshed.elapsed() >= REFRESH
            || started.elapsed() >= timeout
        {
            data_version = current_version;
            snap = snapshot_for(&store, env, checkout)?;
            refreshed = Instant::now();
        }
    }
}

impl App<'_> {
    fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        while !self.quit {
            self.tick();
            terminal.draw(|f| ui::draw(f, &mut self.ui))?;
            if event::poll(POLL)? {
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        self.key(key, terminal)?;
                    }
                    Event::Mouse(mouse)
                        if mouse.kind == MouseEventKind::Down(MouseButton::Left) =>
                    {
                        if let Some(url) =
                            self.ui.link_at(mouse.column, mouse.row).map(str::to_owned)
                        {
                            self.open_link(&url);
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn open_link(&mut self, url: &str) {
        match open_url(url) {
            Ok(()) => self.say(format!("opened {url}")),
            Err(e) => self.fail(format!("cannot open {url}: {e}")),
        }
    }

    /// Changes whenever another connection commits.
    fn read_version(&self) -> i64 {
        self.store
            .conn()
            .query_row("PRAGMA data_version", [], |r| r.get(0))
            .unwrap_or(0)
    }

    fn tick(&mut self) {
        while let Ok(job) = self.jobs.try_recv() {
            self.ui.busy.retain(|l| *l != job.label);
            if let Some(worker) = job.preview_worker {
                let error = job.result.is_err();
                let text = match job.result {
                    Ok(text) | Err(text) => text,
                };
                self.ui
                    .previews
                    .insert(worker.clone(), Status { text, error });
                if error {
                    self.fail(format!(
                        "preview failed for {worker}; retained in worker details"
                    ));
                } else {
                    self.say(format!(
                        "read-only preview for {worker} retained in worker details"
                    ));
                }
                self.refresh();
                continue;
            }
            match job.result {
                Ok(text) => self.say(text),
                Err(text) => self.fail(text),
            }
            self.refresh();
        }
        if self.ui.status.is_some() && self.status_at.elapsed() > STATUS_TTL {
            self.ui.status = None;
        }
        let version = self.read_version();
        if version != self.data_version || self.refreshed.elapsed() >= REFRESH {
            self.data_version = version;
            self.refresh();
        }
        self.ui.now = self.store.now();
    }

    fn refresh(&mut self) {
        self.refreshed = Instant::now();
        match snapshot(&self.store, self.env) {
            Ok(snap) => {
                let keep = self.ui.focus();
                let zoom = self.ui.zoom;
                let worker = self.ui.worker().map(|w| w.worker.clone());
                let slot = self.ui.slot_issue().map(str::to_owned);
                let inventory_changed = self.ui.snap.repositories != snap.repositories;
                self.ui.snap = snap;
                if inventory_changed {
                    self.ui.update_labels();
                }
                self.ui.refilter(None);
                self.ui.restore_focus(keep.clone());
                self.ui.zoom = zoom && self.ui.issue().is_some() && self.ui.focus() == keep;
                // Never apply a pending mention to a different source issue.
                if self.ui.reader.is_none()
                    && self.ui.focus() != keep
                    && matches!(&self.ui.mode, Mode::Pick(menu) if menu.is_reference())
                {
                    self.ui.mode = Mode::Normal;
                }
                // Resume owns its target rather than acting on the current selection.
                if self.ui.focus() != keep
                    && matches!(
                        self.ui.mode,
                        Mode::Input { .. } | Mode::Confirm(_) | Mode::CloseReason | Mode::Priority
                    )
                {
                    self.ui.mode = Mode::Normal;
                }
                if let Some(worker) = worker {
                    self.ui.worker_selected = self
                        .ui
                        .snap
                        .workers
                        .iter()
                        .position(|w| w.worker == worker)
                        .unwrap_or(0);
                }
                self.ui.worker_selected = self
                    .ui
                    .worker_selected
                    .min(self.ui.snap.workers.len().saturating_sub(1));
                let slot = slot.and_then(|id| {
                    self.ui
                        .worker()?
                        .attempts
                        .iter()
                        .position(|a| a["issue"] == id)
                });
                self.ui.worker_slot = slot.unwrap_or(self.ui.worker_slot).min(
                    self.ui
                        .worker()
                        .map_or(0, |w| w.attempts.len())
                        .saturating_sub(1),
                );
                self.after_snapshot();
            }
            Err(e) => self.fail(e.message()),
        }
    }

    /// Load the selected issue's text, which the snapshot leaves out.
    fn after_snapshot(&mut self) {
        self.ui.now = self.store.now();
        if let Some(reporter) = &mut self.reporter {
            let attention = attention::Attention::project(&self.ui.snap);
            let _ = reporter.update(&mut std::io::stdout(), &attention.summary);
            self.ui.attention = Some(attention);
            self.ui.refilter(None);
        }
        if let Some(rex) = &mut self.rex {
            rex.refresh();
        }
        if self.ui.reader.is_some() {
            self.refresh_reader();
            return;
        }
        self.load_detail();
    }

    fn load_detail(&mut self) {
        let Some(id) = self.ui.issue().map(|i| i.id.clone()) else {
            self.ui.detail = None;
            return;
        };
        if self.ui.detail.as_ref().is_none_or(|(d, _)| *d != id) {
            self.ui.detail_scroll = 0;
        }
        self.ui.detail = self
            .store
            .read(None, |c| c.dashboard_detail(&id))
            .ok()
            .map(|d| (id, d));
    }

    fn say(&mut self, text: impl Into<String>) {
        self.status_at = Instant::now();
        self.ui.status = Some(Status {
            text: text.into(),
            error: false,
        });
    }

    fn fail(&mut self, text: impl Into<String>) {
        self.status_at = Instant::now();
        self.ui.status = Some(Status {
            text: text.into(),
            error: true,
        });
    }

    fn selected(&self) -> Option<(String, State)> {
        self.ui.issue().map(|i| (i.id.clone(), i.state))
    }

    // ------------------------------------------------------------------
    // Keys
    // ------------------------------------------------------------------

    fn key(&mut self, key: KeyEvent, terminal: &mut DefaultTerminal) -> Result<()> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return Ok(());
        }
        match &mut self.ui.mode {
            Mode::Normal => self.normal_key(key, terminal)?,
            Mode::Pick(_) => self.pick(key.code, terminal)?,
            Mode::Help => self.ui.mode = Mode::Normal,
            Mode::Filter => match key.code {
                KeyCode::Esc => {
                    self.ui.filter.clear();
                    self.ui.tag_filter = None;
                    self.ui.mode = Mode::Normal;
                    self.refilter();
                }
                KeyCode::Enter => self.ui.mode = Mode::Normal,
                KeyCode::Backspace => {
                    self.ui.filter.pop();
                    self.refilter();
                }
                KeyCode::Char(c) => {
                    self.ui.filter.push(c);
                    self.refilter();
                }
                _ => {}
            },
            Mode::Tags { .. } => {
                if let Some((id, tags)) = self.ui.tag_key(key.code) {
                    self.write(format!("updated tags on {id}"), |c| {
                        c.edit(
                            &id,
                            Edit {
                                tags: Some(tags),
                                ..Default::default()
                            },
                        )
                        .map(|_| ())
                    });
                }
                self.load_detail();
            }
            Mode::Input { kind, text } => match key.code {
                KeyCode::Esc => self.ui.mode = Mode::Normal,
                KeyCode::Enter => {
                    let kind = *kind;
                    let text = std::mem::take(text);
                    self.ui.mode = Mode::Normal;
                    if !text.trim().is_empty() {
                        self.submit(kind, text);
                    }
                }
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char(c) => {
                    text.push(c);
                }
                _ => {}
            },
            Mode::Resume(_) => {
                if let Some(prompt) = self.ui.resume_key(key.code) {
                    let (id, args) = resume_command(prompt);
                    self.background_command(format!("resuming {id}"), args, JobReport::Resume(id));
                }
            }
            Mode::Confirm(what) => {
                let accepted = matches!(key.code, KeyCode::Char('y' | 'Y') | KeyCode::Enter);
                let what = accepted.then(|| what.clone());
                self.ui.mode = Mode::Normal;
                if let Some(what) = what {
                    self.confirmed(what);
                }
            }
            Mode::CloseReason => {
                self.ui.mode = Mode::Normal;
                let reason = match key.code {
                    KeyCode::Char('d') => "done",
                    KeyCode::Char('a') => "abandoned",
                    _ => return Ok(()),
                };
                if let Some((id, state)) = self.selected() {
                    // The prompt said so when the issue is claimed.
                    let force = state == State::Claimed;
                    self.write(format!("closed {id} ({reason})"), |c| {
                        c.close(&id, reason, None, force)
                    });
                }
            }
            Mode::Priority => {
                self.ui.mode = Mode::Normal;
                if let KeyCode::Char(c @ '0'..='3') = key.code
                    && let Some((id, _)) = self.selected()
                {
                    let priority = format!("P{c}");
                    self.write(format!("{id} is now {priority}"), |c| {
                        c.edit(
                            &id,
                            Edit {
                                priority: Some(priority.clone()),
                                ..Default::default()
                            },
                        )
                        .map(|_| ())
                    });
                }
            }
        }
        Ok(())
    }

    fn refilter(&mut self) {
        self.ui.refilter(None);
        self.load_detail();
    }

    fn select(&mut self, to: usize) {
        let to = to.min(self.ui.visible.len().saturating_sub(1));
        if to != self.ui.selected {
            self.ui.selected = to;
            self.load_detail();
        }
    }

    fn scroll(&mut self, by: i32) {
        self.ui.detail_scroll = self.ui.detail_scroll.saturating_add_signed(by as i16);
    }

    fn normal_key(&mut self, key: KeyEvent, terminal: &mut DefaultTerminal) -> Result<()> {
        let page = (terminal.size()?.height / 2).max(1) as i32;
        if self.ui.reader.is_some() {
            self.reader_key(key.code, page);
            return Ok(());
        }
        if key.code == KeyCode::Char('!') && self.ui.attention.is_some() {
            self.ui.show_attention();
            self.load_detail();
            return Ok(());
        }
        if key.code == KeyCode::Char('w') {
            self.ui.automation = !self.ui.automation;
            return Ok(());
        }
        if self.ui.automation {
            match key.code {
                KeyCode::Char('S') if self.ui.automation_focus == AutomationFocus::Checks => {
                    self.background(
                        "starting queue".into(),
                        vec!["queue".into(), "start".into()],
                        "queue started".into(),
                    );
                }
                KeyCode::Char('X') if self.ui.automation_focus == AutomationFocus::Checks => {
                    self.ui.mode = Mode::Confirm(Confirm::StopQueue);
                }
                KeyCode::Char('L') if self.ui.automation_focus == AutomationFocus::Checks => {
                    self.shell(terminal, &["queue", "log", "-f"])?;
                }
                KeyCode::Char('?' | 'q') => {}
                code => self.automation_key(code),
            }
            return Ok(());
        }
        // With the details full screen, the plain movement keys scroll them.
        let zoom = self.ui.zoom;
        let issue = self.selected();
        let session_terminal = self
            .ui
            .issue()
            .and_then(|i| i.session.as_ref())
            .is_some_and(|s| s.terminal.is_some());
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Esc if zoom => self.ui.zoom = false,
            KeyCode::Esc
                if !self.ui.filter.is_empty()
                    || self.ui.tag_filter.is_some()
                    || self.ui.scope != navigation::Scope::All
                    || self.ui.attention_only =>
            {
                self.ui.filter.clear();
                self.ui.tag_filter = None;
                self.ui.scope = navigation::Scope::All;
                self.ui.attention_only = false;
                self.refilter();
            }
            KeyCode::Esc => self.ui.status = None,
            KeyCode::Enter => {
                if !zoom && self.ui.toggle_header() {
                    self.load_detail();
                } else {
                    self.ui.zoom = !zoom && issue.is_some();
                }
            }
            KeyCode::Char('?') => self.ui.mode = Mode::Help,
            KeyCode::Char('/') => {
                self.ui.zoom = false;
                self.ui.mode = Mode::Filter;
            }
            KeyCode::Char('T') => {
                self.ui.mode = Mode::Tags {
                    id: None,
                    selected: 0,
                    tags: Default::default(),
                };
            }
            KeyCode::Char('E') => {
                self.ui.toggle_epics();
                self.load_detail();
            }
            KeyCode::Char('j') | KeyCode::Down if zoom => self.scroll(1),
            KeyCode::Char('k') | KeyCode::Up if zoom => self.scroll(-1),
            KeyCode::Char('j') | KeyCode::Down => self.select(self.ui.selected + 1),
            KeyCode::Char('k') | KeyCode::Up => self.select(self.ui.selected.saturating_sub(1)),
            KeyCode::Char('g') | KeyCode::Home if zoom => self.ui.detail_scroll = 0,
            KeyCode::Char('G') | KeyCode::End if zoom => self.ui.detail_scroll = u16::MAX,
            KeyCode::Char('g') | KeyCode::Home => self.select(0),
            KeyCode::Char('G') | KeyCode::End => self.select(usize::MAX),
            KeyCode::Char('J') | KeyCode::PageDown | KeyCode::Char(' ') => self.scroll(page),
            KeyCode::Char('K') | KeyCode::PageUp => self.scroll(-page),
            KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.scroll(page)
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.scroll(-page)
            }
            KeyCode::Char('R') => self.ui.mode = Mode::Confirm(Confirm::Reap),
            KeyCode::Char('#') if zoom => self.mentions(),
            KeyCode::Char('B') => self.ui.repositories(false, None),
            KeyCode::Char('c') => {
                self.ui.repositories(
                    true,
                    self.env
                        .loc
                        .git
                        .as_ref()
                        .and_then(|git| git.primary.to_str()),
                );
            }
            _ => {
                let Some((id, state)) = issue else {
                    return Ok(());
                };
                match key.code {
                    KeyCode::Char('r') => match self.ui.issue().filter(|i| !ui::runnable(i)) {
                        None => self.ui.mode = Mode::Confirm(Confirm::Run),
                        Some(i) if i.state == State::Open => {
                            let required = match i.blocker_mode {
                                trk_core::model::BlockerMode::All => "every blocker",
                                trk_core::model::BlockerMode::Any => "one blocker",
                            };
                            self.fail(format!(
                                "{id} is blocked: {required} must finish as done; abandoned does not count"
                            ))
                        }
                        Some(_) => self.fail(format!("{id} is {state}: only open issues can run")),
                    },
                    KeyCode::Char('a') if session_terminal => self.go_to_session(terminal, &id)?,
                    KeyCode::Char('s') if session_terminal => {
                        self.ui.mode = Mode::Input {
                            kind: Input::Send,
                            text: String::new(),
                        }
                    }
                    KeyCode::Char('a' | 's') => self.fail(format!("{id} has no session terminal")),
                    KeyCode::Char('v') if state == State::Waiting => {
                        if self.ui.busy.contains(&format!("resuming {id}")) {
                            self.fail(format!("resume already in progress for {id}"));
                        } else if !self.ui.begin_resume() {
                            self.fail(format!("{id} has no accepted wait to resume"));
                        }
                    }
                    KeyCode::Char('v') => {
                        self.fail(format!("{id} is {state}: only waiting issues can resume"))
                    }
                    KeyCode::Char('m') => {
                        self.ui.mode = Mode::Input {
                            kind: Input::Note,
                            text: String::new(),
                        }
                    }
                    KeyCode::Char('l') => {
                        match self.ui.issue().and_then(|i| i.links.first()).cloned() {
                            None => self.fail(format!("{id} has no link")),
                            Some(link) => self.open_link(&link.url),
                        }
                    }
                    KeyCode::Char('x') => self.ui.mode = Mode::CloseReason,
                    KeyCode::Char('o') if state == State::Waiting => {
                        self.ui.mode = Mode::Confirm(Confirm::Reopen)
                    }
                    KeyCode::Char('o') => self.fail(format!("{id} is {state}: nothing to reopen")),
                    KeyCode::Char('u') if state == State::Claimed => {
                        self.ui.mode = Mode::Confirm(Confirm::Release)
                    }
                    KeyCode::Char('u') => self.fail(format!("{id} is not claimed")),
                    KeyCode::Char('p') => self.ui.mode = Mode::Priority,
                    KeyCode::Char('t') => {
                        self.ui.mode = Mode::Tags {
                            id: Some(id),
                            selected: 0,
                            tags: self.ui.issue().unwrap().tags.clone(),
                        };
                    }
                    KeyCode::Char('e') => {
                        self.shell(terminal, &["edit", &id])?;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn automation_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc => self.ui.automation = false,
            KeyCode::Tab | KeyCode::BackTab => {
                self.ui.automation_focus = match (self.ui.automation_focus, code) {
                    (AutomationFocus::Workers, KeyCode::Tab) => AutomationFocus::Detail,
                    (AutomationFocus::Detail, KeyCode::Tab) => AutomationFocus::Checks,
                    (AutomationFocus::Checks, KeyCode::BackTab) => AutomationFocus::Detail,
                    (AutomationFocus::Detail, KeyCode::BackTab) => AutomationFocus::Workers,
                    (_, KeyCode::BackTab) => AutomationFocus::Checks,
                    _ => AutomationFocus::Workers,
                };
            }
            KeyCode::Char('s' | 'x') if self.ui.automation_focus != AutomationFocus::Checks => {
                if let Some(worker) = self.ui.worker() {
                    self.ui.mode = Mode::Confirm(Confirm::Worker {
                        name: worker.worker.clone(),
                        start: code == KeyCode::Char('s'),
                    });
                }
            }
            KeyCode::Char('p') if self.ui.automation_focus != AutomationFocus::Checks => {
                if let Some(name) = self.ui.worker().map(|w| w.worker.clone()) {
                    let label = format!("previewing worker {name}");
                    if !self.ui.busy.contains(&label) {
                        self.ui.automation_focus = AutomationFocus::Detail;
                        self.ui.automation_scroll = 0;
                        self.background_command(
                            label,
                            vec![
                                "worker".into(),
                                "tick".into(),
                                name.clone(),
                                "--dry-run".into(),
                            ],
                            JobReport::Preview(name),
                        );
                    }
                }
            }
            KeyCode::Enter if self.ui.automation_focus == AutomationFocus::Workers => {
                self.ui.automation_focus = AutomationFocus::Detail;
            }
            KeyCode::Enter if self.ui.automation_focus == AutomationFocus::Detail => {
                if self.ui.open_owned_issue() {
                    self.load_detail();
                } else {
                    self.fail("no occupied issue available in the current snapshot");
                }
            }
            KeyCode::Left | KeyCode::Right
                if self.ui.automation_focus == AutomationFocus::Detail =>
            {
                let to = if code == KeyCode::Left {
                    self.ui.worker_slot.saturating_sub(1)
                } else {
                    self.ui.worker_slot.saturating_add(1)
                };
                self.ui.select_slot(to);
            }
            _ if self.ui.automation_focus == AutomationFocus::Workers => {
                let to = match code {
                    KeyCode::Down | KeyCode::Char('j') => self.ui.worker_selected.saturating_add(1),
                    KeyCode::Up | KeyCode::Char('k') => self.ui.worker_selected.saturating_sub(1),
                    KeyCode::Home | KeyCode::Char('g') => 0,
                    KeyCode::End | KeyCode::Char('G') => usize::MAX,
                    KeyCode::PageDown => self.ui.worker_selected.saturating_add(5),
                    KeyCode::PageUp => self.ui.worker_selected.saturating_sub(5),
                    _ => return,
                };
                self.ui.select_worker(to);
            }
            _ => {
                let scroll = if self.ui.automation_focus == AutomationFocus::Checks {
                    &mut self.ui.checks_scroll
                } else {
                    &mut self.ui.automation_scroll
                };
                *scroll = match code {
                    KeyCode::Down | KeyCode::Char('j') => scroll.saturating_add(1),
                    KeyCode::Up | KeyCode::Char('k') => scroll.saturating_sub(1),
                    KeyCode::PageDown | KeyCode::Char('J' | ' ') => scroll.saturating_add(5),
                    KeyCode::PageUp | KeyCode::Char('K') => scroll.saturating_sub(5),
                    KeyCode::Home | KeyCode::Char('g') => 0,
                    KeyCode::End | KeyCode::Char('G') => u16::MAX,
                    _ => return,
                };
            }
        }
    }

    // ------------------------------------------------------------------
    // Actions
    // ------------------------------------------------------------------

    /// One write transaction as the person, then a fresh snapshot.
    fn write(&mut self, done: String, f: impl FnOnce(&mut trk_core::Ctx) -> Result<()>) {
        let result = self
            .env
            .actor()
            .map(str::to_string)
            .and_then(|actor| self.store.write(&actor, false, f));
        match result {
            Ok(()) => self.say(done),
            Err(e) => self.fail(error_text(&e)),
        }
        self.refresh();
    }

    fn submit(&mut self, kind: Input, text: String) {
        let Some((id, _)) = self.selected() else {
            return;
        };
        match kind {
            Input::Note => {
                self.write(format!("note added to {id}"), |c| {
                    c.note(&id, &text, None).map(|_| ())
                });
            }
            Input::Send => self.background(
                format!("sending to {id}"),
                vec!["send".into(), id.clone(), text],
                format!("sent to the session of {id}"),
            ),
        }
    }

    fn confirmed(&mut self, what: Confirm) {
        if let Confirm::Worker { name, start } = &what {
            let action = if *start { "start" } else { "stop" };
            self.background(
                format!("{action} worker {name}"),
                vec!["worker".into(), action.into(), name.clone()],
                if *start {
                    format!("worker {name} started")
                } else {
                    format!("worker {name}: paused new starts; existing sessions and checks not cancelled")
                },
            );
            return;
        }
        if what == Confirm::Reap {
            match run::reap(self.env) {
                Ok(Out::Text(text, _)) => self.say(text.replace('\n', "; ")),
                Ok(_) => {}
                Err(e) => self.fail(error_text(&e)),
            }
            self.refresh();
            return;
        }
        if what == Confirm::StopQueue {
            self.background(
                "stopping queue".into(),
                vec!["queue".into(), "stop".into()],
                "queue stopped".into(),
            );
            return;
        }
        let Some((id, _)) = self.selected() else {
            return;
        };
        match what {
            Confirm::Run => self.background(
                format!("starting {id}"),
                vec!["run".into(), id.clone()],
                format!("session started on {id}"),
            ),
            Confirm::Reopen => {
                self.write(format!("{id} is open again"), |c| c.reopen(&id, None));
            }
            Confirm::Release => {
                self.write(format!("claim on {id} released"), |c| {
                    c.release_claim(&id, true, None)
                });
            }
            Confirm::Reap | Confirm::StopQueue | Confirm::Worker { .. } => {}
        }
    }

    fn trk(&self) -> Command {
        let exe = std::env::current_exe().unwrap_or_else(|_| "trk".into());
        let mut cmd = Command::new(exe);
        cmd.env("TRK_HOME", &self.env.loc.home.dir)
            .env_remove("TRK_FORMAT");
        if let Some(actor) = &self.env.actor {
            cmd.env("TRK_ACTOR", actor);
        }
        cmd
    }

    /// Run `trk <args> --json` off the UI thread and report how it went.
    fn background(&mut self, label: String, args: Vec<String>, done: String) {
        self.background_command(label, args, JobReport::Message(done));
    }

    fn background_command(&mut self, label: String, args: Vec<String>, mut report: JobReport) {
        let mut cmd = self.trk();
        cmd.args(&args)
            .arg("--json")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        self.ui.busy.push(label.clone());
        let tx = self.jobs_tx.clone();
        std::thread::spawn(move || {
            let preview_worker = match &mut report {
                JobReport::Preview(worker) => Some(std::mem::take(worker)),
                _ => None,
            };
            let result = match cmd.output() {
                Err(e) => Err(format!("cannot run trk: {e}")),
                Ok(out) => command_result(out.status.success(), &out.stdout, &out.stderr, report),
            };
            let _ = tx.send(Job {
                label,
                preview_worker,
                result,
            });
        });
    }

    /// Give the terminal to `f`, then take it back.
    fn suspended<T>(
        &mut self,
        terminal: &mut DefaultTerminal,
        f: impl FnOnce(&Self) -> T,
    ) -> Result<T> {
        disable_raw_mode()?;
        execute!(std::io::stdout(), DisableMouseCapture, LeaveAlternateScreen)?;
        let out = f(self);
        enable_raw_mode()?;
        execute!(std::io::stdout(), EnterAlternateScreen, EnableMouseCapture)?;
        terminal.clear()?;
        // Keys typed into the other program are not for the dashboard.
        while event::poll(Duration::ZERO)? {
            event::read()?;
        }
        Ok(out)
    }

    /// Run an interactive `trk` command (`edit`, `create`, queue log) in the terminal.
    fn shell(&mut self, terminal: &mut DefaultTerminal, args: &[&str]) -> Result<()> {
        // Ctrl-C belongs to the foreground command, not the dashboard waiting
        // for it. Exec resets the child's handler to the default disposition.
        struct InterruptGuard(signal_hook::SigId);
        impl Drop for InterruptGuard {
            fn drop(&mut self) {
                signal_hook::low_level::unregister(self.0);
            }
        }
        let _interrupt = InterruptGuard(signal_hook::flag::register(
            libc::SIGINT,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )?);
        let ok = self.suspended(terminal, |app| {
            let ok = app.trk().args(args).status().is_ok_and(|s| s.success());
            if !ok {
                // The error is on the normal screen: hold it there.
                print!("\nPress Enter to return to the dashboard ");
                let _ = std::io::stdout().flush();
                let _ = std::io::stdin().read_line(&mut String::new());
            }
            ok
        })?;
        if ok {
            self.say(format!("trk {} done", args[0]));
        }
        self.refresh();
        Ok(())
    }

    /// Focus the recorded launcher's terminal, or attach in this terminal.
    fn go_to_session(&mut self, terminal: &mut DefaultTerminal, id: &str) -> Result<()> {
        let attached = self.suspended(terminal, |app| run::attach(app.env, id))?;
        match attached {
            Ok(Out::Text(message, _)) => self.say(message),
            Ok(_) => self.say(format!("returned from session action for {id}")),
            Err(e) => self.fail(error_text(&e)),
        }
        self.refresh();
        Ok(())
    }
}

fn resume_command(prompt: ResumePrompt) -> (String, Vec<String>) {
    let ResumePrompt {
        id,
        wait_id,
        text,
        start_if_gone,
    } = prompt;
    let mut args = Vec::with_capacity(5 + usize::from(start_if_gone));
    args.extend([
        "resume".into(),
        id.clone(),
        format!("--message={text}"),
        "--expect-wait-id".into(),
        wait_id,
    ]);
    if start_if_gone {
        args.push("--start-if-gone".into());
    }
    (id, args)
}

fn command_result(
    success: bool,
    stdout: &[u8],
    stderr: &[u8],
    report: JobReport,
) -> std::result::Result<String, String> {
    let reply: Value = serde_json::from_slice(stdout).unwrap_or(Value::Null);
    if !success || reply["ok"] != true {
        let e = &reply["error"];
        return Err(match (e["message"].as_str(), e["hint"].as_str()) {
            (Some(m), Some(h)) => format!("{m} ({h})"),
            (Some(m), None) => m.to_string(),
            _ => String::from_utf8_lossy(stderr)
                .lines()
                .last()
                .unwrap_or("trk failed")
                .to_string(),
        });
    }
    let data = &reply["data"];
    let done = match report {
        JobReport::Message(done) => done,
        JobReport::Resume(id) => match data["outcome"].as_str() {
            Some("resumed") => format!("resumed original session for {id}"),
            Some("replacement_started") => {
                let warning = if data["briefing_delivery"] == "not_delivered" {
                    " (instructions not delivered)"
                } else {
                    ""
                };
                format!("started replacement session for {id}{warning}")
            }
            _ => {
                return Err(format!(
                    "trk resume returned an unknown outcome for {id}; inspect `trk show {id}`"
                ));
            }
        },
        JobReport::Preview(_) => {
            let mut text = format!(
                "Decision: {}\nSelected IDs/results:\n",
                data["decision"].as_str().unwrap_or("?"),
            );
            if let Some(results) = data["results"].as_array() {
                if results.is_empty() {
                    text.push_str("(none)\n");
                }
                for result in results {
                    text.push_str(&format!(
                        "{}: {}",
                        result["issue"].as_str().unwrap_or("?"),
                        result["status"].as_str().unwrap_or("?"),
                    ));
                    if let Some(error) = result.get("error") {
                        text.push_str(&format!(" · {error}"));
                    }
                    text.push('\n');
                }
            }
            text.push_str(&format!(
                "{} occupied · {} available · {} slots",
                data["occupied"], data["available"], data["slots"],
            ));
            return Ok(text);
        }
    };
    match data["warnings"][0].as_str() {
        Some(w) => Ok(format!("{done} (warning: {w})")),
        None => Ok(done),
    }
}

fn error_text(e: &Error) -> String {
    let hint = match e.code() {
        // The dashboard has no flags to pass.
        Code::NotClaimant => None,
        _ => e.hint(),
    };
    match hint {
        Some(h) => format!("{} ({h})", e.message()),
        None => e.message(),
    }
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use trk_core::ops::{ClaimOpts, NewIssue, WaitOpts};
    use trk_core::{Store, StoreOpts};
    use unicode_width::UnicodeWidthStr;

    use super::ui::{self, AutomationFocus, Focus, Mode, Node, Ui};
    use trk_core::dashboard::Group;

    const HUMAN: &str = "human:alice@example.com";
    const AGENT: &str = "agent:omp:0123456789";

    #[test]
    fn epic_grouping_is_enabled_by_default() {
        let (_dir, store) = sample();
        let snap = store
            .read(None, |c| c.dashboard(super::ACTIVITY, &|_, _, _| None))
            .unwrap();
        let ui = Ui::new("house".into(), snap, store.now());
        assert!(ui.group_epics);
    }
    #[test]
    fn long_poll_timeout_stays_below_remote_exec_deadline() {
        for value in ["301s", "10m", "1h", "1d"] {
            assert_eq!(
                super::wait_timeout(value).unwrap(),
                std::time::Duration::from_secs(300),
                "{value}"
            );
        }
        assert_eq!(
            super::wait_timeout("4m").unwrap(),
            std::time::Duration::from_secs(240)
        );
        assert_eq!(
            super::wait_timeout("0s").unwrap(),
            std::time::Duration::ZERO
        );
    }

    fn screen(ui: &mut Ui, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| ui::draw(f, ui)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        buffer
            .content()
            .chunks(width as usize)
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn dashboard_styles_issue_columns_without_highlighting_words_in_titles() {
        use ratatui::style::{Color, Modifier};

        let (_dir, mut store) = sample();
        store
            .write(HUMAN, false, |c| {
                c.create(NewIssue {
                    id: Some("00abc".into()),
                    title: "00abc is still prose here".into(),
                    priority: Some("P0".into()),
                    ..Default::default()
                })
            })
            .unwrap();
        let mut ui = ui_of(&store);
        for light in [false, true] {
            ui.light = light;
            let mut terminal = Terminal::new(TestBackend::new(100, 28)).unwrap();
            terminal.draw(|f| ui::draw(f, &mut ui)).unwrap();
            let buffer = terminal.backend().buffer();
            let (row, columns) = buffer
                .content()
                .chunks(100)
                .find_map(|row| {
                    let columns = row
                        .windows(5)
                        .enumerate()
                        .filter(|(_, cells)| {
                            cells
                                .iter()
                                .map(|cell| cell.symbol())
                                .eq(["0", "0", "a", "b", "c"])
                        })
                        .map(|(col, _)| col)
                        .collect::<Vec<_>>();
                    (columns.len() == 2).then_some((row, columns))
                })
                .expect("both the issue ID and its title are rendered");
            let (mint, teal) = (Color::Rgb(190, 245, 221), Color::Rgb(13, 67, 62));
            let expected = if light { (teal, mint) } else { (mint, teal) };
            for cell in &row[columns[0]..columns[0] + 5] {
                assert_eq!((cell.fg, cell.bg), expected);
                assert!(!cell.modifier.contains(Modifier::REVERSED));
            }
            assert_eq!(row[columns[1]].bg, Color::Reset);
        }
    }

    #[test]
    fn brand_preserves_project_identity_at_narrow_and_typical_widths() {
        use trk_core::dashboard::QueueStatus;

        let (_dir, store) = sample();
        let mut ui = ui_of(&store);
        ui.project = "Harbor".into();
        for status in [
            QueueStatus::Stopped,
            QueueStatus::Working,
            QueueStatus::Down,
        ] {
            ui.snap.queue.status = status;
            let snapshot = serde_json::to_value(&ui.snap).unwrap();
            for width in [40, 80, 120] {
                let text = screen(&mut ui, width, 24);
                let header = text.lines().next().unwrap();
                assert!(header.starts_with(" trk  Harbor  "));
                assert!(text.lines().nth(1).unwrap().starts_with(" queue: "));
                assert_eq!(serde_json::to_value(&ui.snap).unwrap(), snapshot);
            }
        }
    }

    fn gate() -> trk_core::waits::GatedWait {
        use trk_core::waits::{GatePurpose, GateSchedule, GatedWait};
        GatedWait {
            gate: "project.gates.landed".into(),
            definition_fingerprint: "pinned".into(),
            inputs: serde_json::json!({}),
            context: serde_json::json!({}),
            handler: serde_json::json!({"kind":"executable", "argv":["./landed"], "protocol":"gate-v1"}),
            display: serde_json::from_value(serde_json::json!({"fields":[]})).unwrap(),
            schedule: GateSchedule {
                interval_seconds: 300,
                timeout_ms: 30_000,
                next_check_at: "2026-11-20T10:00:00Z".into(),
                deadline: None,
            },
            on_pass: trk_core::model::OnPass::Close,
            purpose: GatePurpose::Completion,
            obligations: serde_json::json!({}),
        }
    }

    fn sample() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let opts = StoreOpts {
            now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
            ..Default::default()
        };
        let mut s = Store::install(&dir.path().join("trk.db"), opts).unwrap();
        let mut create = |title: &str| {
            s.write(HUMAN, false, |c| {
                c.create(NewIssue {
                    title: title.into(),
                    description: "# Why\nBecause.\n```\ncode\n```".into(),
                    ..Default::default()
                })
            })
            .unwrap()
        };
        let (base, blocked, running, landing) = (
            create("Lay the foundation"),
            create("Build the roof"),
            create("Paint the walls"),
            create("Fit the windows"),
        );
        s.write(HUMAN, false, |c| c.dep_add(&base, &blocked))
            .unwrap();
        for id in [&running, &landing] {
            s.write(AGENT, false, |c| {
                c.claim(
                    id,
                    ClaimOpts {
                        agent: Some("implementer".into()),
                        terminal: Some("t7".into()),
                        ..Default::default()
                    },
                )
                .map(|_| ())
            })
            .unwrap();
        }
        s.write(AGENT, false, |c| {
            c.wait_gated(&landing, "the merge into main", gate())
        })
        .unwrap();
        (dir, s)
    }

    fn ui_of(s: &Store) -> Ui {
        let snap = s
            .read(None, |c| c.dashboard(super::ACTIVITY, &|_, _, _| None))
            .unwrap();
        let mut ui = Ui::new("house".into(), snap, s.now());
        ui.group_epics = false;
        let id = ui.issue().unwrap().id.clone();
        let detail = s.read(None, |c| c.dashboard_detail(&id)).unwrap();
        ui.detail = Some((id, detail));
        ui
    }

    fn filed(fields: &[&str], answers: Vec<(String, String)>) -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let opts = StoreOpts {
            default_type: "filed".into(),
            type_fields: Some(std::collections::BTreeMap::from([(
                "filed".into(),
                trk_core::content::FieldList {
                    repository: trk_core::config_v2::RepositoryPolicy::Optional,
                    fields: fields.iter().map(|s| (*s).into()).collect(),
                    origin: serde_json::json!({"resource": "test.types.filed"}),
                },
            )])),
            ..Default::default()
        };
        let mut store = Store::install(&dir.path().join("trk.db"), opts).unwrap();
        store
            .write(HUMAN, false, |c| {
                let id = c.create(NewIssue {
                    title: "Filed issue".into(),
                    answers: Some(answers),
                    ..Default::default()
                })?;
                c.note(&id, "Separate note evidence", None)?;
                Ok(())
            })
            .unwrap();
        (dir, store)
    }

    #[test]
    fn filed_detail_keeps_ordered_markdown_answers_after_type_changes() {
        let (_dir, mut store) = filed(
            &["Zulu context", "Alpha acceptance"],
            vec![
                (
                    "Alpha acceptance".into(),
                    "Second answer\nFinal line".into(),
                ),
                (
                    "Zulu context".into(),
                    "# Evidence\n\nFirst answer\n```sh\necho evidence\n```".into(),
                ),
            ],
        );
        for fields in [Some(vec!["Replacement label".into()]), None] {
            if let Some(fields) = fields {
                store
                    .opts
                    .type_fields
                    .as_mut()
                    .unwrap()
                    .get_mut("filed")
                    .unwrap()
                    .fields = fields;
            } else {
                store.opts.type_fields.as_mut().unwrap().clear();
                store.opts.known_types.clear();
            }
            let mut ui = ui_of(&store);
            ui.zoom = true;
            let text = screen(&mut ui, 100, 40);
            assert!(
                text.find("Zulu context").unwrap() < text.find("Alpha acceptance").unwrap(),
                "{text}"
            );
            for answer in [
                "# Evidence",
                "First answer",
                "echo evidence",
                "Second answer",
                "Final line",
            ] {
                assert!(text.contains(answer), "{text}");
            }
            assert!(
                text.find("Final line").unwrap() < text.find("Notes · 1").unwrap(),
                "{text}"
            );
            assert!(text.contains("Separate note evidence"), "{text}");
            assert!(!text.contains("Description"), "{text}");
            assert!(!text.contains("Replacement label"), "{text}");
        }
    }

    #[test]
    fn filed_detail_scrolls_through_wrapped_answers_to_history() {
        let (_dir, store) = filed(
            &["Context", "Acceptance"],
            vec![
                (
                    "Context".into(),
                    format!(
                        "Answer starts\n{}ANSWER-TAIL",
                        "wrapped evidence ".repeat(100)
                    ),
                ),
                ("Acceptance".into(), "SECOND-ANSWER".into()),
            ],
        );
        for width in [32, 80] {
            let mut ui = ui_of(&store);
            ui.zoom = true;
            let mut seen = String::new();
            for _ in 0..300 {
                let before = ui.detail_scroll;
                seen.push_str(&screen(&mut ui, width, 18));
                if ui.detail_scroll < before {
                    break;
                }
                ui.detail_scroll += 1;
            }
            for marker in [
                "Answer starts",
                "ANSWER-TAIL",
                "Acceptance",
                "SECOND-ANSWER",
                "Separate note evidence",
                "History",
            ] {
                assert!(seen.contains(marker), "missing {marker} at width {width}");
            }
            ui.detail_scroll = u16::MAX;
            let bottom = screen(&mut ui, width, 18);
            assert!(bottom.contains("History"), "{bottom}");
            assert!(
                ui.detail_scroll > 20,
                "wrapped content must extend the scroll range"
            );
        }
    }

    #[test]
    fn detail_renders_note_count_and_newest_note_first() {
        let (_dir, mut store) = filed(&[], vec![]);
        let id = ui_of(&store).issue().unwrap().id.clone();
        store
            .write(HUMAN, false, |c| {
                c.note(&id, "Latest note evidence", None)?;
                Ok(())
            })
            .unwrap();
        let mut ui = ui_of(&store);
        ui.zoom = true;
        let text = screen(&mut ui, 100, 40);
        assert!(
            text.lines()
                .any(|line| line.trim_matches([' ', '│']) == "Notes · 2"),
            "{text}"
        );
        assert!(
            text.find("Latest note evidence").unwrap()
                < text.find("Separate note evidence").unwrap(),
            "{text}"
        );
    }

    #[test]
    fn empty_fields_do_not_become_legacy_descriptions() {
        let (_dir, store) = filed(&[], vec![]);
        let mut ui = ui_of(&store);
        ui.zoom = true;
        let text = screen(&mut ui, 100, 40);
        assert!(!text.contains("Description"), "{text}");
        assert!(!text.contains("(none)"), "{text}");
        assert!(text.contains("Notes · 1"), "{text}");
        assert!(text.contains("Separate note evidence"), "{text}");

        let (_dir, mut store) = sample();
        for description in ["# Legacy evidence\nOriginal prose", ""] {
            let ui = ui_of(&store);
            let id = ui.issue().unwrap().id.clone();
            store
                .write(HUMAN, false, |c| {
                    c.edit(
                        &id,
                        trk_core::ops::Edit {
                            description: Some(description.into()),
                            ..Default::default()
                        },
                    )
                })
                .unwrap();
            let mut ui = ui_of(&store);
            ui.zoom = true;
            let text = screen(&mut ui, 100, 40);
            assert!(text.contains("Description"), "{text}");
            assert!(
                text.contains(if description.is_empty() {
                    "(none)"
                } else {
                    "Original prose"
                }),
                "{text}"
            );
        }
    }

    #[test]
    fn blocker_modes_render_completion_and_abandonment_without_false_run_actions() {
        let (_dir, mut store) = sample();
        let snapshot = ui_of(&store);
        let dependent = snapshot
            .snap
            .issues
            .iter()
            .find(|i| i.title == "Build the roof")
            .unwrap()
            .id
            .clone();
        let foundation = snapshot
            .snap
            .issues
            .iter()
            .find(|i| i.title == "Lay the foundation")
            .unwrap()
            .id
            .clone();
        let alternative = store
            .write(HUMAN, false, |c| {
                let id = c.create(NewIssue {
                    title: "Alternative foundation".into(),
                    ..Default::default()
                })?;
                c.dep_add(&id, &dependent)?;
                c.close(&foundation, "done", None, false)?;
                c.close(&id, "abandoned", None, false)?;
                Ok(id)
            })
            .unwrap();
        for mode in [
            trk_core::model::BlockerMode::All,
            trk_core::model::BlockerMode::Any,
        ] {
            store
                .write(HUMAN, false, |c| {
                    c.edit(
                        &dependent,
                        trk_core::ops::Edit {
                            blocker_mode: Some(mode),
                            ..Default::default()
                        },
                    )
                })
                .unwrap();
            let mut ui = ui_of(&store);
            ui.filter = "roof".into();
            ui.refilter(Some(&dependent));
            let ready = mode == trk_core::model::BlockerMode::Any;
            assert_eq!(ui::runnable(ui.issue().unwrap()), ready);
            let text = screen(&mut ui, 120, 35);
            assert_eq!(text.contains("blocked by"), !ready, "{text}");
            if !ready {
                assert!(text.contains(&alternative), "{text}");
                assert!(text.contains("abandoned"), "{text}");
            }
            ui.zoom = true;
            let detail = store
                .read(None, |c| c.dashboard_detail(&dependent))
                .unwrap();
            ui.detail = Some((dependent.clone(), detail));
            let text = screen(&mut ui, 120, 35);
            let mode = if ready { "any" } else { "all" };
            let expected = format!("blockers  {mode}");
            assert!(
                text.lines()
                    .any(|line| line.trim_matches('│').trim() == expected),
                "{text}"
            );
            assert!(text.contains("✓") && text.contains("done"), "{text}");
            assert!(text.contains("×") && text.contains("abandoned"), "{text}");
        }
    }

    /// Snapshot-shaped fixtures: core supplies state, priority, age, then ID order.
    fn epic_ui() -> Ui {
        let (_dir, store) = sample();
        let mut ui = ui_of(&store);
        let mut template = ui
            .snap
            .issues
            .iter()
            .find(|i| i.title == "Lay the foundation")
            .unwrap()
            .clone();
        template.blocks.clear();
        ui.snap.issues.clear();
        ui.snap.activity.clear();
        for (n, group) in trk_core::dashboard::Group::ALL.into_iter().enumerate() {
            for (id, title, priority, epic, day) in [
                ("00", "unassigned-top", "P0", None, "01"),
                ("10", "zeta-top", "P1", Some("Zeta"), "01"),
                ("11", "zeta-peer", "P1", Some("Zeta"), "01"),
                ("20", "beta-top", "P1", Some("Beta"), "02"),
                ("30", "alpha-top", "P1", Some("Alpha"), "02"),
                ("40", "gamma-top", "P1", Some("Gamma"), "03"),
                ("50", "aardvark-top", "P2", Some("Aardvark"), "01"),
                ("60", "alpha-tail", "P3", Some("Alpha"), "01"),
                ("70", "zeta-tail", "P3", Some("Zeta"), "02"),
                ("80", "unassigned-tail", "P3", None, "03"),
            ] {
                let mut issue = template.clone();
                issue.id = format!("t-{n}{id}");
                issue.title = title.into();
                issue.priority = priority.into();
                issue.epic = epic.map(str::to_owned);
                issue.group = group;
                if let Some(epic) = &issue.epic {
                    *ui.snap.epic_totals.entry(epic.clone()).or_default() += 1;
                }
                issue.created_at = format!("2026-11-{day}T00:00:00Z");
                ui.snap.issues.push(issue);
            }
        }
        ui.snap.issues.sort_by(|a, b| {
            (&a.group, &a.priority, &a.created_at, &a.id).cmp(&(
                &b.group,
                &b.priority,
                &b.created_at,
                &b.id,
            ))
        });
        ui.refilter(None);
        ui
    }

    fn focus_on(ui: &mut Ui, focus: Focus) {
        ui.selected = ui
            .visible
            .iter()
            .position(|node| match (node, &focus) {
                (Node::Section { group, .. }, Focus::Section(want)) => group == want,
                (Node::Epic { group, epic, .. }, Focus::Epic(want_group, want_epic)) => {
                    group == want_group && epic == want_epic
                }
                (Node::Issue { index, .. }, Focus::Issue(id)) => ui.snap.issues[*index].id == *id,
                _ => false,
            })
            .unwrap_or_else(|| panic!("missing focus {focus:?}"));
        assert_eq!(ui.focus(), Some(focus));
    }

    fn visible_issues(ui: &Ui) -> Vec<&str> {
        ui.visible
            .iter()
            .filter_map(|node| match node {
                Node::Issue { index, .. } => Some(ui.snap.issues[*index].id.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn every_section_and_epic_is_focusable_without_becoming_an_issue() {
        let mut ui = epic_ui();
        assert!(matches!(ui.focus(), Some(Focus::Issue(_))));
        ui.toggle_epics();
        for group in Group::ALL {
            focus_on(&mut ui, Focus::Section(group));
            assert!(ui.issue().is_none(), "{group:?}");
            assert!(matches!(
                ui.visible[ui.selected],
                Node::Section { count: 10, .. }
            ));
            let text = screen(&mut ui, 100, 12);
            let row = text
                .lines()
                .find(|line| line.contains(&group.label().to_uppercase()))
                .unwrap();
            assert!(row.contains('›') && row.contains('▾'), "{text}");
            for (epic, count) in [
                (Some("Zeta"), 3),
                (Some("Alpha"), 2),
                (Some("Beta"), 1),
                (Some("Gamma"), 1),
                (Some("Aardvark"), 1),
                (None, 2),
            ] {
                focus_on(&mut ui, Focus::Epic(group, epic.map(str::to_owned)));
                assert!(ui.issue().is_none(), "{group:?} {epic:?}");
                assert!(matches!(
                    &ui.visible[ui.selected],
                    Node::Epic { count: actual, .. } if *actual == count
                ));
                let text = screen(&mut ui, 100, 12);
                let heading = match epic {
                    Some(epic) => format!("{epic} · {count}/{}", count * Group::ALL.len()),
                    None => format!("No epic · {count}"),
                };
                let row = text.lines().find(|line| line.contains(&heading)).unwrap();
                assert!(row.contains('›') && row.contains('▾'), "{text}");
            }
        }
        let id = ui.snap.issues[0].id.clone();
        focus_on(&mut ui, Focus::Issue(id.clone()));
        assert!(!ui.toggle_header());
        assert_eq!(ui.focus(), Some(Focus::Issue(id)));
    }

    #[test]
    fn epic_folds_are_scoped_to_their_state_including_no_epic() {
        let mut ui = epic_ui();
        ui.toggle_epics();
        let rows = ui.rows.clone();
        let all = visible_issues(&ui)
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        for group in Group::ALL {
            for epic in [Some("Zeta"), None] {
                let focus = Focus::Epic(group, epic.map(str::to_owned));
                focus_on(&mut ui, focus.clone());
                assert!(ui.toggle_header());
                assert_eq!(ui.focus(), Some(focus.clone()));
                assert_eq!(ui.rows, rows);
                let shown = visible_issues(&ui);
                for issue in &ui.snap.issues {
                    assert_eq!(
                        shown.contains(&issue.id.as_str()),
                        !(issue.group == group && issue.epic.as_deref() == epic),
                        "{group:?} {epic:?}: {}",
                        issue.id
                    );
                }
                let text = screen(&mut ui, 100, 12);
                let heading = format!("{} ·", epic.unwrap_or("No epic"));
                let row = text.lines().find(|line| line.contains(&heading)).unwrap();
                assert!(row.contains('›') && row.contains('▸'), "{text}");
                assert!(ui.toggle_header());
                assert_eq!(ui.focus(), Some(focus));
                assert_eq!(visible_issues(&ui), all);
            }
        }
    }

    #[test]
    fn fully_folded_sections_keep_their_counts_without_a_no_matches_message() {
        let mut ui = epic_ui();
        ui.toggle_epics();
        let rows = ui.rows.clone();
        for group in Group::ALL {
            focus_on(&mut ui, Focus::Section(group));
            assert!(ui.toggle_header());
        }
        assert_eq!(ui.rows, rows);
        assert_eq!(ui.visible.len(), Group::ALL.len());
        assert!(
            ui.visible
                .iter()
                .all(|node| matches!(node, Node::Section { count: 10, .. }))
        );
        let text = screen(&mut ui, 100, 35);
        assert!(!text.contains("Nothing matches"), "{text}");
        assert!(!text.contains("No open issues"), "{text}");
        assert!(text.contains(&format!("Issues · {}", rows.len())), "{text}");
        for group in Group::ALL {
            let row = text
                .lines()
                .find(|line| line.contains(&group.label().to_uppercase()))
                .unwrap();
            assert!(row.contains('▸') && row.contains("10"), "{text}");
        }
    }

    #[test]
    fn parent_folds_keep_nested_memory_through_refresh_and_grouping_toggles() {
        let mut ui = epic_ui();
        ui.toggle_epics();
        let group = Group::Attention;
        for epic in [Some("Zeta"), None] {
            focus_on(&mut ui, Focus::Epic(group, epic.map(str::to_owned)));
            assert!(ui.toggle_header());
        }
        focus_on(&mut ui, Focus::Section(group));
        assert!(ui.toggle_header());
        let mut added = ui
            .snap
            .issues
            .iter()
            .find(|issue| issue.group == group && issue.epic.as_deref() == Some("Zeta"))
            .unwrap()
            .clone();
        added.id = "t-refreshed".into();
        let focus = ui.focus();
        ui.snap.issues.insert(0, added);
        ui.restore_focus(focus);
        assert_eq!(ui.focus(), Some(Focus::Section(group)));
        ui.toggle_epics();
        assert_eq!(ui.focus(), Some(Focus::Section(group)));
        ui.toggle_epics();
        assert_eq!(ui.focus(), Some(Focus::Section(group)));
        assert!(!ui.visible.iter().any(|node| matches!(
            node,
            Node::Epic { group: actual, .. } if *actual == group
        )));
        assert!(matches!(
            ui.visible[ui.selected],
            Node::Section { count: 11, .. }
        ));
        assert!(ui.toggle_header());
        for issue in ui.snap.issues.iter().filter(|issue| issue.group == group) {
            assert_eq!(
                visible_issues(&ui).contains(&issue.id.as_str()),
                !matches!(issue.epic.as_deref(), Some("Zeta") | None),
                "{}",
                issue.id
            );
        }
        ui.toggle_epics();
        assert!(visible_issues(&ui).contains(&"t-refreshed"));
        ui.toggle_epics();
        assert!(!visible_issues(&ui).contains(&"t-refreshed"));
        focus_on(&mut ui, Focus::Epic(group, Some("Zeta".into())));
        assert!(ui.toggle_header());
        assert!(visible_issues(&ui).contains(&"t-refreshed"));
        assert!(matches!(
            ui.visible[ui.selected],
            Node::Epic { count: 4, .. }
        ));
    }

    #[test]
    fn filtering_reveals_folded_descendants_and_clearing_restores_each_fold() {
        let mut ui = epic_ui();
        ui.toggle_epics();
        let group = Group::Attention;
        for epic in [Some("Zeta"), None] {
            focus_on(&mut ui, Focus::Epic(group, epic.map(str::to_owned)));
            assert!(ui.toggle_header());
        }
        focus_on(&mut ui, Focus::Section(group));
        assert!(ui.toggle_header());
        for epic in [Some("Zeta"), None] {
            let id = ui
                .snap
                .issues
                .iter()
                .find(|issue| issue.group == group && issue.epic.as_deref() == epic)
                .unwrap()
                .id
                .clone();
            ui.filter = id.clone();
            ui.refilter(Some(&id));
            assert_eq!(ui.focus(), Some(Focus::Issue(id.clone())));
            assert_eq!(visible_issues(&ui), [id.as_str()]);
            assert_eq!(ui.visible.len(), 3);
            let text = screen(&mut ui, 100, 20);
            assert!(text.contains(&id), "{text}");
            assert!(!text.contains("Nothing matches"), "{text}");
            focus_on(&mut ui, Focus::Epic(group, epic.map(str::to_owned)));
            assert!(ui.toggle_header());
            assert!(visible_issues(&ui).is_empty());
            assert_eq!(ui.rows.len(), 1);
            focus_on(&mut ui, Focus::Section(group));
            assert!(ui.toggle_header());
            assert_eq!(ui.visible.len(), 1);
            assert!(ui.toggle_header());
            assert!(
                visible_issues(&ui).is_empty(),
                "filtered nested fold survives"
            );
            focus_on(&mut ui, Focus::Epic(group, epic.map(str::to_owned)));
            assert!(ui.toggle_header());
            assert_eq!(visible_issues(&ui), [id.as_str()]);
        }
        ui.filter.clear();
        ui.refilter(None);
        assert!(!ui.visible.iter().any(|node| matches!(
            node,
            Node::Epic { group: actual, .. } if *actual == group
        )));
        focus_on(&mut ui, Focus::Section(group));
        assert!(ui.toggle_header());
        for issue in ui.snap.issues.iter().filter(|issue| issue.group == group) {
            assert_eq!(
                visible_issues(&ui).contains(&issue.id.as_str()),
                !matches!(issue.epic.as_deref(), Some("Zeta") | None)
            );
        }
    }

    #[test]
    fn folding_filtered_headers_does_not_fold_the_expanded_unfiltered_tree() {
        let mut ui = epic_ui();
        ui.toggle_epics();
        let all = visible_issues(&ui)
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        ui.filter = "zeta-tail".into();
        ui.refilter(None);
        focus_on(&mut ui, Focus::Epic(Group::Attention, Some("Zeta".into())));
        assert!(ui.toggle_header());
        focus_on(&mut ui, Focus::Section(Group::Attention));
        assert!(ui.toggle_header());
        ui.refilter(None);
        assert_eq!(ui.focus(), Some(Focus::Section(Group::Attention)));
        assert!(!ui.visible.iter().any(|node| matches!(
            node,
            Node::Epic {
                group: Group::Attention,
                ..
            }
        )));
        ui.filter.clear();
        ui.refilter(None);
        assert_eq!(visible_issues(&ui), all);
        assert_eq!(ui.focus(), Some(Focus::Section(Group::Attention)));
    }

    #[test]
    fn header_and_issue_focus_survive_reordering_refreshes_and_filters() {
        let mut ui = epic_ui();
        ui.toggle_epics();
        let group = Group::Attention;
        let epic = Focus::Epic(group, Some("Alpha".into()));
        focus_on(&mut ui, epic.clone());
        let before = ui.selected;
        for issue in &mut ui.snap.issues {
            if issue.group == group && issue.epic.as_deref() == Some("Alpha") {
                issue.priority = "P0".into();
            }
        }
        ui.snap.issues.sort_by(|a, b| {
            (&a.group, &a.priority, &a.created_at, &a.id).cmp(&(
                &b.group,
                &b.priority,
                &b.created_at,
                &b.id,
            ))
        });
        ui.refilter(None);
        assert_eq!(ui.focus(), Some(epic.clone()));
        assert_ne!(ui.selected, before);
        ui.filter = group.label().into();
        ui.refilter(None);
        assert_eq!(ui.focus(), Some(epic));
        focus_on(&mut ui, Focus::Section(group));
        ui.toggle_epics();
        assert_eq!(ui.focus(), Some(Focus::Section(group)));
        ui.toggle_epics();
        assert_eq!(ui.focus(), Some(Focus::Section(group)));
        let id = ui
            .snap
            .issues
            .iter()
            .find(|issue| issue.group == group && issue.title == "alpha-tail")
            .unwrap()
            .id
            .clone();
        ui.refilter(Some(&id));
        ui.filter.clear();
        ui.refilter(None);
        assert_eq!(ui.focus(), Some(Focus::Issue(id.clone())));
        ui.toggle_epics();
        assert_eq!(ui.focus(), Some(Focus::Issue(id)));
    }

    #[test]
    fn epic_totals_include_closed_members_and_survive_search_and_folds() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::install(
            &dir.path().join("trk.db"),
            StoreOpts {
                now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
                ..Default::default()
            },
        )
        .unwrap();
        store
            .write(AGENT, false, |c| c.create_epic("delivery", ""))
            .unwrap();
        let mut ids = Vec::new();
        for title in ["Ready one", "Ready two", "Landing", "Done one", "Done two"] {
            ids.push(
                store
                    .write(AGENT, false, |c| {
                        c.create(NewIssue {
                            title: title.into(),
                            epic: Some("delivery".into()),
                            ..Default::default()
                        })
                    })
                    .unwrap(),
            );
        }
        store
            .write(AGENT, false, |c| c.claim(&ids[2], ClaimOpts::default()))
            .unwrap();
        store
            .write(AGENT, false, |c| {
                c.wait_gated(&ids[2], "land the change", gate())
            })
            .unwrap();
        for id in &ids[3..] {
            store
                .write(AGENT, false, |c| {
                    c.claim(id, ClaimOpts::default())?;
                    c.close(id, "done", None, false)
                })
                .unwrap();
        }
        // Archived epics retain their members and totals.
        store
            .write(AGENT, false, |c| c.archive_epic("delivery"))
            .unwrap();
        let mut ui = ui_of(&store);
        assert_eq!(ui.snap.issues.len(), 3);
        ui.toggle_epics();
        let text = screen(&mut ui, 120, 30);
        assert!(text.contains("delivery · 2/5"), "{text}");
        assert!(text.contains("delivery · 1/5"), "{text}");
        for group in [Group::Ready, Group::Waiting] {
            focus_on(&mut ui, Focus::Epic(group, Some("delivery".into())));
            let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
            terminal.draw(|f| ui::draw(f, &mut ui)).unwrap();
            let buffer = terminal.backend().buffer();
            for row in buffer.content().chunks(120) {
                let text: String = row.iter().map(|c| c.symbol()).collect();
                if let Some(col) = text.find("delivery ·") {
                    let cell = &row[col];
                    assert!(cell.modifier.contains(ratatui::style::Modifier::BOLD));
                    if text.contains('›') {
                        assert!(cell.modifier.contains(ratatui::style::Modifier::REVERSED));
                    }
                }
            }
            assert!(ui.toggle_header());
            let text = screen(&mut ui, 120, 30);
            let count = if group == Group::Ready { 2 } else { 1 };
            assert!(
                text.lines()
                    .any(|line| line.contains('▸')
                        && line.contains(&format!("delivery · {count}/5"))),
                "{text}"
            );
        }
        ui.filter = "Ready one".into();
        ui.refilter(None);
        let text = screen(&mut ui, 120, 30);
        assert!(text.contains("delivery · 1/5"), "{text}");
        assert!(text.contains("READY 1"), "{text}");
        assert_eq!(visible_issues(&ui), [ids[0].as_str()]);
        focus_on(&mut ui, Focus::Epic(Group::Ready, Some("delivery".into())));
        assert!(ui.toggle_header());
        let text = screen(&mut ui, 120, 30);
        assert!(text.contains("delivery · 1/5"), "{text}");
        ui.filter.clear();
        ui.refilter(None);
        let text = screen(&mut ui, 120, 30);
        assert!(text.contains("delivery · 2/5"), "{text}");
        assert!(text.contains("delivery · 1/5"), "{text}");
        assert!(visible_issues(&ui).is_empty());
    }

    #[test]
    fn mixed_epic_rows_and_continuations_indent_three_columns_with_shared_narrow_columns() {
        let (_dir, store) = sample();
        let mut ui = ui_of(&store);
        let running = ui
            .snap
            .issues
            .iter_mut()
            .find(|issue| issue.title == "Paint the walls")
            .unwrap();
        running.title = "NESTED".into();
        running.epic = Some("Zeta".into());
        ui.snap.epic_totals.insert("Zeta".into(), 1);
        running.issue_type = "feature".into();
        let mut other = running.clone();
        other.id = "t-x".into();
        other.title = "OTHER".into();
        other.epic = None;
        other.issue_type = "bug".into();
        ui.snap.issues.push(other);
        let flat = ui
            .snap
            .issues
            .iter_mut()
            .find(|issue| issue.title == "Lay the foundation")
            .unwrap();
        flat.title = "FLAT".into();
        flat.id = "t-long-id".into();
        ui.refilter(None);
        for width in [64, 80, 180] {
            let flat = screen(&mut ui, width, 60);
            ui.toggle_epics();
            let grouped = screen(&mut ui, width, 60);
            for (title, indent) in [("NESTED", 3), ("OTHER", 3), ("FLAT", 0)] {
                let column = |text: &str| {
                    text.lines()
                        .find_map(|line| line.split_once(title).map(|(prefix, _)| prefix.width()))
                        .unwrap_or_else(|| panic!("missing {title} at width {width}:\n{text}"))
                };
                assert_eq!(column(&grouped), column(&flat) + indent, "{grouped}");
                let issue = ui
                    .snap
                    .issues
                    .iter()
                    .find(|issue| issue.title == title)
                    .unwrap();
                assert!(ui.visible.iter().any(|node| matches!(
                    node,
                    Node::Issue { index, indent: actual }
                        if ui.snap.issues[*index].id == issue.id && *actual == indent
                )));
                if title != "FLAT" {
                    let mut lines = grouped.lines().skip_while(|line| !line.contains(title));
                    lines.next().unwrap();
                    let continuation = lines.next().unwrap();
                    let (prefix, _) = continuation.split_once("implementer (omp)").unwrap();
                    assert_eq!(prefix.width(), column(&grouped), "{grouped}");
                }
            }
            let title_column = |title: &str| {
                grouped
                    .lines()
                    .find_map(|line| line.split_once(title).map(|(prefix, _)| prefix.width()))
                    .unwrap()
            };
            assert_eq!(title_column("NESTED"), title_column("OTHER"), "{grouped}");
            assert_eq!(
                title_column("NESTED"),
                title_column("FLAT") + 3,
                "{grouped}"
            );
            ui.toggle_epics();
        }
    }

    #[test]
    fn epic_buckets_rank_by_priority_age_then_name_in_every_state() {
        let mut ui = epic_ui();
        ui.toggle_epics();
        for group in trk_core::dashboard::Group::ALL {
            ui.filter = group.label().into();
            ui.refilter(None);
            let titles: Vec<_> = ui
                .rows
                .iter()
                .map(|idx| ui.snap.issues[*idx].title.as_str())
                .collect();
            assert_eq!(
                titles,
                [
                    "zeta-top",
                    "zeta-peer",
                    "zeta-tail",
                    "alpha-top",
                    "alpha-tail",
                    "beta-top",
                    "gamma-top",
                    "aardvark-top",
                    "unassigned-top",
                    "unassigned-tail",
                ],
                "{group:?}"
            );
            let text = screen(&mut ui, 100, 35);
            let headings = [
                "Zeta · 3/15",
                "Alpha · 2/10",
                "Beta · 1/5",
                "Gamma · 1/5",
                "Aardvark · 1/5",
                "No epic · 2",
            ];
            let mut previous = 0;
            for heading in headings {
                let position = text
                    .find(heading)
                    .unwrap_or_else(|| panic!("missing {heading}:\n{text}"));
                assert!(position > previous, "{text}");
                previous = position;
            }
        }
    }

    #[test]
    fn entirely_unassigned_state_groups_render_flat_when_grouped() {
        let mut ui = epic_ui();
        for issue in &mut ui.snap.issues {
            issue.epic = None;
        }
        for group in trk_core::dashboard::Group::ALL {
            ui.filter = group.label().into();
            ui.refilter(None);
            let flat = screen(&mut ui, 100, 35);
            ui.toggle_epics();
            let grouped = screen(&mut ui, 100, 35);
            assert!(!grouped.contains("No epic"), "{grouped}");
            // Only the footer's toggle indicator changes.
            assert!(
                flat.lines().take(34).eq(grouped.lines().take(34)),
                "{grouped}"
            );
            ui.toggle_epics();
        }
    }

    #[test]
    fn epic_toggles_keep_selection_and_navigation_follows_visible_issues() {
        let mut ui = epic_ui();
        let keep = ui
            .snap
            .issues
            .iter()
            .find(|issue| issue.title == "alpha-tail")
            .unwrap()
            .id
            .clone();
        ui.refilter(Some(&keep));
        ui.detail.as_mut().unwrap().0 = keep.clone();
        ui.zoom = true;
        ui.toggle_epics();
        assert_eq!(ui.issue().unwrap().id, keep);
        assert_eq!(ui.detail.as_ref().unwrap().0, keep);
        assert!(ui.zoom);
        ui.zoom = false;
        let ids = visible_issues(&ui)
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        for keep in ids {
            focus_on(&mut ui, Focus::Issue(keep.clone()));
            let n = ui.selected;
            let title = ui.issue().unwrap().title.clone();
            let text = screen(&mut ui, 100, 9);
            let selected = text.lines().find(|line| line.contains("› P")).unwrap();
            assert!(selected.contains(&title), "{text}");
            ui.toggle_epics();
            assert_eq!(ui.issue().unwrap().id, keep);
            ui.toggle_epics();
            assert_eq!(ui.issue().unwrap().id, keep);
            assert_eq!(ui.selected, n);
        }
        // Filtering and changed membership preserve the grouped selection too.
        ui.filter = "unassigned-tail".into();
        let keep = ui.issue().unwrap().id.clone();
        ui.refilter(Some(&keep));
        let idx = match ui.visible[ui.selected] {
            Node::Issue { index, .. } => index,
            _ => panic!("expected the filtered issue"),
        };
        ui.snap.issues[idx].epic = Some("New epic".into());
        ui.refilter(Some(&keep));
        assert_eq!(ui.issue().unwrap().id, keep);
    }

    #[test]
    fn flat_epic_tags_give_way_before_the_title_or_status() {
        let (_dir, store) = sample();
        let mut ui = ui_of(&store);
        let issue = ui
            .snap
            .issues
            .iter_mut()
            .find(|i| i.title == "Lay the foundation")
            .unwrap();
        issue.epic = Some("Architecture".into());
        let wide = screen(&mut ui, 140, 40);
        let row = wide
            .lines()
            .find(|line| line.contains("Lay the foundation"))
            .unwrap();
        assert!(row.contains("[Architecture]"), "{row}");
        let narrow = screen(&mut ui, 52, 40);
        let tagged = narrow
            .lines()
            .find(|line| line.contains("Lay the foundation"))
            .unwrap()
            .to_owned();
        ui.snap
            .issues
            .iter_mut()
            .find(|i| i.title == "Lay the foundation")
            .unwrap()
            .epic = None;
        let untagged = screen(&mut ui, 52, 40);
        let plain = untagged
            .lines()
            .find(|line| line.contains("Lay the foundation"))
            .unwrap();
        assert_eq!(tagged, plain);
        assert!(tagged.contains("blocks 1"), "{tagged}");
    }

    #[test]
    fn blocked_hints_show_only_cross_epic_membership_in_both_modes() {
        let (_dir, store) = sample();
        let mut ui = ui_of(&store);
        let blocked = ui
            .snap
            .issues
            .iter()
            .position(|i| i.title == "Build the roof")
            .unwrap();
        let blocker = ui.snap.issues[blocked].blocked_by[0].id.clone();
        for grouped in [false, true] {
            if grouped {
                ui.toggle_epics();
            }
            for (own, other, tag) in [
                (Some("Roof"), Some("Foundation"), Some("Foundation")),
                (Some("Roof"), None, Some("No epic")),
                (None, Some("Foundation"), Some("Foundation")),
                (Some("Foundation"), Some("Foundation"), None),
                (None, None, None),
            ] {
                ui.snap.issues[blocked].epic = own.map(str::to_owned);
                if let Some(epic) = own {
                    ui.snap.epic_totals.insert(epic.into(), 1);
                }
                ui.snap.issues[blocked].blocked_by[0].epic = other.map(str::to_owned);
                ui.refilter(None);
                let text = screen(&mut ui, 180, 40);
                let hint = text
                    .lines()
                    .find(|line| line.contains("blocked by"))
                    .unwrap();
                let want = match tag {
                    Some(tag) => format!("blocked by {blocker} [{tag}] Lay the foundation (open)"),
                    None => format!("blocked by {blocker} Lay the foundation (open)"),
                };
                assert!(hint.contains(&want), "{text}");
            }
        }
    }

    #[test]
    fn chat_resume_is_distinct_from_human_authorization_on_issue_and_dashboard() {
        let (_dir, mut store) = sample();
        let id = store
            .write(HUMAN, false, |c| {
                c.create(NewIssue {
                    title: "Choose how to resume".into(),
                    ..Default::default()
                })
            })
            .unwrap();
        store
            .write(AGENT, false, |c| {
                c.claim(&id, ClaimOpts::default())?;
                c.wait(
                    &id,
                    WaitOpts {
                        reason: Some("Choose option A or B".into()),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        store
            .write(AGENT, false, |c| c.resume_chat(&id, "Use option B."))
            .unwrap();
        let shown = store
            .read(None, |c| c.show(&id, trk_core::view::With::parse("notes")))
            .unwrap();
        let pretty = crate::render::Renderer {
            format: crate::render::Format::Pretty,
            color: false,
        }
        .issue(&shown);
        assert!(pretty.contains("Session reported a human reply in chat:"));
        assert!(pretty.contains("Use option B."));
        assert!(!pretty.contains("Human authorized"));
        let mut ui = ui_of(&store);
        let text = screen(&mut ui, 180, 50);
        assert!(
            text.contains("session reported a human chat reply; resumed"),
            "{text}"
        );
        assert!(!text.contains("Human authorized"));
    }

    #[test]
    fn gated_wait_rows_and_details_describe_pass_actions() {
        let (_dir, store) = sample();
        for (policy, action) in [
            (trk_core::model::OnPass::Close, "closes"),
            (trk_core::model::OnPass::Wake, "wakes"),
        ] {
            let mut ui = ui_of(&store);
            let index = ui
                .snap
                .issues
                .iter()
                .position(|issue| issue.waiting.is_some())
                .unwrap();
            let waiting = ui.snap.issues[index].waiting.as_mut().unwrap();
            waiting.on_pass = policy;
            if let trk_core::waits::WaitPayload::Gated { gate } =
                &mut waiting.accepted.as_mut().unwrap().payload
            {
                gate.on_pass = policy;
            }
            let id = ui.snap.issues[index].id.clone();
            ui.refilter(Some(&id));
            let text = screen(&mut ui, 180, 50);
            assert!(text.contains(&format!("pass {action}")), "{text}");
            let id = ui.issue().unwrap().id.clone();
            ui.detail = Some((
                id.clone(),
                store.read(None, |c| c.dashboard_detail(&id)).unwrap(),
            ));
            ui.zoom = true;
            let text = screen(&mut ui, 180, 50);
            assert!(text.contains(&format!("pass      {action}")), "{text}");
        }
    }

    #[test]
    fn waiting_phases_are_visible_in_rows_details_and_queue_order() {
        use trk_core::dashboard::CheckPhase;
        let (_dir, store) = sample();
        for (phase, started_at, eta_at, position, label) in [
            (
                CheckPhase::Running,
                Some("2026-11-20T09:59:48Z"),
                None,
                None,
                "running 12s",
            ),
            (
                CheckPhase::Queued,
                None,
                Some("2026-11-20T10:00:40Z"),
                Some(2),
                "queued #2 · ~40s",
            ),
            (
                CheckPhase::Scheduled,
                None,
                Some("2026-11-20T10:04:00Z"),
                None,
                "gate in 4m",
            ),
            (CheckPhase::Stalled, None, None, None, "due · no runner"),
        ] {
            let mut ui = ui_of(&store);
            let index = ui
                .snap
                .issues
                .iter()
                .position(|issue| issue.waiting.is_some())
                .unwrap();
            let waiting = ui.snap.issues[index].waiting.as_mut().unwrap();
            waiting.phase = Some(phase);
            waiting.started_at = started_at.map(str::to_string);
            waiting.eta_at = eta_at.map(str::to_string);
            waiting.queue_position = position;
            let id = ui.snap.issues[index].id.clone();
            ui.refilter(Some(&id));
            assert!(screen(&mut ui, 180, 50).contains(label));
            ui.zoom = true;
            assert!(screen(&mut ui, 180, 50).contains(label));
        }

        let mut ui = ui_of(&store);
        let mut first = ui
            .snap
            .issues
            .iter()
            .find(|issue| issue.waiting.is_some())
            .unwrap()
            .clone();
        first.id = "first-check".into();
        let waiting = first.waiting.as_mut().unwrap();
        waiting.phase = Some(CheckPhase::Queued);
        waiting.queue_position = Some(1);
        waiting.eta_at = Some("2026-11-20T10:00:20Z".into());
        let mut second = first.clone();
        second.id = "second-check".into();
        second.waiting.as_mut().unwrap().queue_position = Some(2);
        second.waiting.as_mut().unwrap().eta_at = Some("2026-11-20T10:00:40Z".into());
        ui.snap.issues = vec![second, first];
        ui.refilter(None);
        ui.snap.check_runner = Some(trk_core::dashboard::CheckRunner {
            pid: 42,
            host: None,
            started_at: "2026-11-20T09:00:00Z".into(),
            heartbeat_at: "2026-11-20T10:00:00Z".into(),
            busy: false,
            pause_seconds: Some(5),
            last_pass_started_at: None,
            last_pass_finished_at: None,
            next_pass_at: Some("2026-11-20T10:00:05Z".into()),
            current_issue_id: None,
            current_started_at: None,
            timeout_seconds: Some(600),
        });
        ui.snap.queue.runner = ui.snap.check_runner.clone();
        ui.snap.queue.status = trk_core::dashboard::QueueStatus::Running;
        let text = screen(&mut ui, 240, 50);
        let status = text.lines().find(|line| line.contains("queue:")).unwrap();
        assert!(status.contains("next pass in 5s"), "{status}");
        assert!(status.contains("pause 5s"), "{status}");
        assert!(
            status.find("first-check queued #1").unwrap()
                < status.find("second-check queued #2").unwrap(),
            "{status}"
        );
        assert!(
            status.contains("~20s") && status.contains("~40s"),
            "{status}"
        );
    }

    #[test]
    fn draws_groups_with_their_details_in_the_list_and_activity() {
        let (_d, s) = sample();
        let mut ui = ui_of(&s);
        for (i, issue_type) in ui
            .snap
            .issues
            .iter_mut()
            .zip(["change", "bug", "feature", "task"])
        {
            i.issue_type = issue_type.into();
        }
        let text = screen(&mut ui, 140, 40);
        assert!(
            text.lines()
                .next()
                .unwrap()
                .trim_end()
                .ends_with("attention=0, wip=1, waiting=1, blocked=1"),
            "{text}"
        );
        for want in [
            "house",
            "▾ WIP 1",
            "▾ WAITING 1",
            "▾ READY 1",
            "▾ BLOCKED 1",
            "implementer · lease 30m",
            "implementer (omp) in t7",
            "gated project.gates.landed · due · no runner · for the merge into main",
            "blocks 1",
            "queue: stopped · no runner, 1 due",
            "Activity",
            "waiting on gate project.gates.landed: the merge into main",
            "omp:012345",
            "a attach",
        ] {
            assert!(text.contains(want), "missing {want:?} in:\n{text}");
        }
        let foundation = ui
            .snap
            .issues
            .iter()
            .find(|i| i.title == "Lay the foundation")
            .unwrap();
        assert!(
            text.contains(&format!(
                "blocked by {} Lay the foundation (open)",
                foundation.id
            )),
            "{text}"
        );
        assert!(text.contains("› P2"));
        for i in &ui.snap.issues {
            let prefix = format!("{} {} ", i.priority, i.id);
            let row = text.lines().find(|line| line.contains(&prefix)).unwrap();
            let after_id = row.split_once(&i.id).unwrap().1;
            let before_title = after_id.split_once(&i.title).unwrap().0;
            assert!(
                before_title
                    .split_whitespace()
                    .any(|field| field == i.issue_type),
                "id, type and title in order:\n{row}"
            );
        }
        let title_column = text
            .lines()
            .find_map(|line| {
                line.split_once("Paint the walls")
                    .map(|(prefix, _)| prefix.width())
            })
            .unwrap();
        let more_column = text
            .lines()
            .find_map(|line| {
                line.split_once("implementer (omp)")
                    .map(|(prefix, _)| prefix.width())
            })
            .unwrap();
        assert_eq!(
            title_column, more_column,
            "wrapped text aligned under title"
        );
        // The list has the whole width: the issue's text is behind Enter.
        assert!(!text.contains("Description"));
    }

    #[test]
    fn session_liveness_renders_from_the_terminal() {
        let (_d, s) = sample();
        for (alive, status) in [
            (Some(true), "session alive"),
            (Some(false), "session ended"),
            (None, "session unknown"),
        ] {
            let snap = s.read(None, |c| c.dashboard(0, &|_, _, _| alive)).unwrap();
            let mut ui = Ui::new("house".into(), snap, s.now());
            let text = screen(&mut ui, 140, 40);
            assert!(text.contains("waiting=1"), "{text}");
            assert_eq!(
                text.matches(&format!("in t7 · {status}")).count(),
                2,
                "{text}"
            );
            if alive == Some(false) {
                assert!(text.contains("attention=1"), "{text}");
                assert!(text.contains("reap to release"), "{text}");
            } else {
                assert!(text.contains("wip=1"), "{text}");
                assert!(!text.contains("reap to release"), "{text}");
            }
        }
    }

    #[test]
    fn expired_lease_renders_as_an_ended_claim_without_terminal_death() {
        let (_d, mut s) = sample();
        s.opts.now = Some("2026-11-20T10:31:00Z".parse().unwrap());
        s.write(HUMAN, false, |c| {
            c.create(NewIssue {
                title: "Unrelated work".into(),
                ..Default::default()
            })
        })
        .unwrap();
        let mut ui = ui_of(&s);
        let text = screen(&mut ui, 140, 40);
        assert!(
            text.contains("attention=2") && text.contains("▾ ATTENTION 2"),
            "{text}"
        );
        assert!(text.contains("lease expired; claim ended"), "{text}");
        assert!(!text.contains("session lost"), "{text}");
        assert!(!text.contains("session ended"), "{text}");
    }

    #[test]
    fn enter_opens_the_details_with_description_and_history() {
        let (_d, s) = sample();
        let mut ui = ui_of(&s);
        ui.zoom = true;
        let text = screen(&mut ui, 100, 40);
        for want in [
            "▶ WIP",
            "Session",
            "terminal  t7",
            "Description",
            "Because.",
            "History",
            "claimed (implementer)",
            "⏎ list",
        ] {
            assert!(text.contains(want), "missing {want:?} in:\n{text}");
        }
        // No list, no activity pane, and the code fence markers are not shown.
        assert!(!text.contains("▾ WIP 1") && !text.contains("Activity"));
        assert!(!text.contains("```"));
    }

    #[test]
    fn the_selection_stays_in_view_with_both_of_its_lines() {
        let (_d, s) = sample();
        let mut ui = ui_of(&s);
        let id = ui
            .snap
            .issues
            .iter()
            .find(|issue| issue.title == "Build the roof")
            .unwrap()
            .id
            .clone();
        ui.refilter(Some(&id));
        let text = screen(&mut ui, 90, 9);
        assert!(text.contains("› P2") && text.contains("Build the roof"));
        let blocker = &ui.issue().unwrap().blocked_by[0];
        assert!(
            text.contains(&format!("blocked by {} {}", blocker.id, blocker.title)),
            "second line shown:\n{text}"
        );
        let id = ui.snap.issues[0].id.clone();
        ui.refilter(Some(&id));
        let text = screen(&mut ui, 90, 9);
        assert!(text.contains("▾ WIP 1") && text.contains("Paint the walls"));
    }

    #[test]
    fn resume_requires_instructions_and_reopens_with_replacement_enabled() {
        use super::KeyCode::{Backspace, Char, Enter, Esc, Tab};

        let (_dir, store) = sample();
        let mut ui = ui_of(&store);
        let waiting = ui.snap.issues.iter().find(|i| i.waiting.is_some()).unwrap();
        let id = waiting.id.clone();
        ui.refilter(Some(&id));
        assert!(ui.begin_resume());
        let text = screen(&mut ui, 80, 24);
        assert!(text.contains(&format!("Resume {id} — instructions (required):")));
        assert!(text.contains("Start replacement if original is gone: ON"));
        assert!(text.contains("Tab toggle · Enter resume · Esc cancel"));
        assert!(ui.resume_key(Char(' ')).is_none());
        assert!(ui.resume_key(Enter).is_none());
        assert!(ui.resume_key(Backspace).is_none());
        for ch in "Continue with option B".chars() {
            ui.resume_key(Char(ch));
        }
        ui.resume_key(Tab);
        let text = screen(&mut ui, 80, 24);
        assert!(text.contains("> Continue with option B"));
        assert!(text.contains("Start replacement if original is gone: OFF"));
        ui.resume_key(Tab);
        let text = screen(&mut ui, 80, 24);
        assert!(text.contains("> Continue with option B"));
        assert!(text.contains("Start replacement if original is gone: ON"));
        ui.resume_key(Tab);
        assert!(ui.resume_key(Esc).is_none());
        assert_eq!(ui.mode, Mode::Normal);

        assert!(ui.begin_resume());
        assert!(screen(&mut ui, 80, 24).contains("Start replacement if original is gone: ON"));
        assert!(
            ui.resume_key(Enter).is_none(),
            "cancelled draft must not submit"
        );
        for ch in "--start-if-gone belongs to these instructions".chars() {
            ui.resume_key(Char(ch));
        }
        ui.resume_key(Tab);
        let (_, args) = super::resume_command(ui.resume_key(Enter).unwrap());
        assert!(
            args.iter()
                .any(|arg| arg == "--message=--start-if-gone belongs to these instructions")
        );
        assert!(!args.iter().any(|arg| arg == "--start-if-gone"));
    }

    #[test]
    fn resume_keeps_the_original_issue_and_wait_identity_after_a_refresh() {
        use super::KeyCode::{Char, Enter};

        let (_dir, mut store) = sample();
        let mut ui = ui_of(&store);
        let waiting = ui.snap.issues.iter().find(|i| i.waiting.is_some()).unwrap();
        let id = waiting.id.clone();
        let wait_id = waiting
            .waiting
            .as_ref()
            .unwrap()
            .accepted
            .as_ref()
            .unwrap()
            .wait_id
            .clone();
        ui.refilter(Some(&id));
        assert!(ui.begin_resume());
        for ch in "Continue old wait".chars() {
            ui.resume_key(Char(ch));
        }

        store
            .write(HUMAN, false, |c| {
                c.wait(
                    &id,
                    WaitOpts {
                        reason: Some("New wait".into()),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        ui.snap = store
            .read(None, |c| c.dashboard(super::ACTIVITY, &|_, _, _| None))
            .unwrap();
        ui.filter = "Lay the foundation".into();
        ui.refilter(None);
        assert_ne!(ui.issue().unwrap().id, id);

        let (target, args) = super::resume_command(ui.resume_key(Enter).unwrap());
        assert_eq!(target, id);
        assert_eq!(
            args,
            [
                "resume",
                &id,
                "--message=Continue old wait",
                "--expect-wait-id",
                &wait_id,
                "--start-if-gone",
            ]
        );
    }

    #[test]
    fn dashboard_reports_the_returned_resume_outcome() {
        let (_dir, store) = sample();
        let mut ui = ui_of(&store);
        for (outcome, briefing_delivery, expected) in [
            ("resumed", None, "resumed original session for t-123"),
            (
                "replacement_started",
                Some("delivered"),
                "started replacement session for t-123",
            ),
            (
                "replacement_started",
                Some("not_delivered"),
                "started replacement session for t-123 (instructions not delivered)",
            ),
        ] {
            let stdout = serde_json::to_vec(&serde_json::json!({
                "ok": true,
                "data": {"issue": "t-123", "outcome": outcome, "briefing_delivery": briefing_delivery}
            }))
            .unwrap();
            ui.status = Some(ui::Status {
                text: super::command_result(
                    true,
                    &stdout,
                    b"",
                    super::JobReport::Resume("t-123".into()),
                )
                .unwrap(),
                error: false,
            });
            let screen = screen(&mut ui, 80, 24);
            let status = screen.lines().last().unwrap().trim();
            assert_eq!(status, expected);
        }
    }

    #[test]
    fn command_errors_show_recovery_instructions_on_narrow_terminals() {
        let (_d, s) = sample();
        let mut ui = ui_of(&s);
        ui.status = Some(ui::Status {
            text: super::command_result(
                false,
                br#"{"ok":false,"error":{"message":"resume delivery failed:\nsend to exact-original failed: controlled delivery refused","hint":"the restored claim ended; a human may run `trk run t-123`"}}"#,
                b"",
                super::JobReport::Resume("t-123".into()),
            )
            .unwrap_err(),
            error: true,
        });
        for width in [80, 140] {
            let text = screen(&mut ui, width, 30);
            let visible = text.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                visible.contains("trk run t-123"),
                "recovery command clipped:\n{text}"
            );
            assert!(text.contains("WIP"), "issue state hidden:\n{text}");
        }
    }

    #[test]
    fn filter_keeps_the_selection_and_prompts_are_drawn() {
        let (_d, s) = sample();
        let mut ui = ui_of(&s);
        let keep = ui
            .snap
            .issues
            .iter()
            .find(|issue| issue.title == "Lay the foundation")
            .unwrap()
            .id
            .clone();
        ui.refilter(Some(&keep));
        ui.filter = "the".into();
        ui.refilter(Some(&keep));
        assert_eq!(ui.issue().unwrap().id, keep);
        ui.filter = "roof".into();
        ui.refilter(Some(&keep));
        assert_eq!(ui.rows.len(), 1);
        assert_eq!(ui.issue().unwrap().title, "Build the roof");
        ui.mode = Mode::Filter;
        let text = screen(&mut ui, 120, 30);
        assert!(text.contains("Issues · 1 of 4 · /roof"));
        assert!(
            text.contains(&format!("← {keep}")),
            "blocker shown:\n{text}"
        );
        ui.mode = Mode::CloseReason;
        assert!(screen(&mut ui, 120, 30).contains("d done    a abandoned"));
        ui.mode = Mode::Help;
        assert!(screen(&mut ui, 120, 30).contains("start an agent session"));
        ui.filter = "nothing-like-this".into();
        ui.refilter(None);
        ui.mode = Mode::Normal;
        assert!(screen(&mut ui, 120, 30).contains("Nothing matches the filter"));
    }

    #[test]
    fn link_click_targets_follow_visible_labels_not_url_shapes() {
        let (_dir, mut store) = sample();
        let id = ui_of(&store).issue().unwrap().id.clone();
        let first = "https://docs.example.net/view?id=42&mode=full#section";
        let second = "https://preview.example.net/not-a-pull-request/second";
        for label in ["PR #42", "非常に長いラベル with truncated text"] {
            for (url, label) in [(first, Some(label)), (second, None)] {
                store
                    .write(HUMAN, false, |c| c.link_add(&id, url, label).map(|_| ()))
                    .unwrap();
            }
            let mut ui = ui_of(&store);
            ui.refilter(Some(&id));
            for width in [140, 180] {
                let text = screen(&mut ui, width, 40);
                let (y, row) = text
                    .lines()
                    .enumerate()
                    .find(|(_, row)| row.contains('↗'))
                    .unwrap();
                let x = row.split('↗').next().unwrap().width() as u16;
                assert_eq!(ui.link_at(x, y as u16), Some(first));
                assert_eq!(ui.link_at(x - 1, y as u16), None);
                let count = row.split("+1").next().unwrap().width() as u16;
                assert_eq!(ui.link_at(count, y as u16), None);
                for (y, row) in text.lines().enumerate() {
                    for x in 0..row.width() as u16 {
                        if let Some(url) = ui.link_at(x, y as u16) {
                            assert_eq!(url, first);
                        }
                    }
                }
            }
            screen(&mut ui, 60, 40);
            assert!((0..40).all(|y| (0..60).all(|x| ui.link_at(x, y).is_none())));
            ui.zoom = true;
            for width in [32, 140] {
                for scroll in [0, 8, u16::MAX] {
                    ui.detail_scroll = scroll;
                    let text = screen(&mut ui, width, 60);
                    let mut found = std::collections::BTreeSet::new();
                    for (y, row) in text.lines().enumerate() {
                        for x in 0..row.width() as u16 {
                            if let Some(url) = ui.link_at(x, y as u16) {
                                assert!([first, second].contains(&url), "{text}");
                                found.insert(url);
                            }
                        }
                    }
                    assert!(found.contains(first), "{text}");
                    assert!(found.contains(second), "{text}");
                }
            }
            ui.mode = Mode::Help;
            screen(&mut ui, 140, 40);
            assert!((0..40).all(|y| (0..140).all(|x| ui.link_at(x, y).is_none())));
        }
    }

    #[test]
    fn links_show_as_a_chip_on_the_row_and_in_full_in_the_details() {
        let (_d, mut s) = sample();
        let id = ui_of(&s)
            .snap
            .issues
            .iter()
            .find(|i| i.title == "Fit the windows")
            .unwrap()
            .id
            .clone();
        for (url, label) in [
            ("https://example.com/org/house/pull/12", Some("PR #12")),
            ("https://preview.example.com/windows", None),
        ] {
            s.write(HUMAN, false, |c| c.link_add(&id, url, label).map(|_| ()))
                .unwrap();
        }
        let mut ui = ui_of(&s);
        let text = screen(&mut ui, 140, 40);
        let row = text
            .lines()
            .find(|l| l.contains("Fit the windows"))
            .unwrap();
        assert!(row.contains("Fit the windows  ↗ PR #12 +1"), "{row}");
        // No other row grows a chip.
        assert_eq!(text.matches('↗').count(), 1, "{text}");

        // Too narrow for both: the title keeps its room and the chip goes.
        let narrow = screen(&mut ui, 60, 40);
        assert!(!narrow.contains('↗'), "{narrow}");

        ui.refilter(Some(&id));
        assert!(screen(&mut ui, 140, 40).contains("l open link"));
        ui.zoom = true;
        let text = screen(&mut ui, 140, 40);
        for want in [
            "Links",
            "↗ PR #12  https://example.com/org/house/pull/12  (l opens it)",
            "↗ https://preview.example.com/windows",
        ] {
            assert!(text.contains(want), "missing {want:?} in:\n{text}");
        }
    }

    #[test]
    fn queue_setting_changes_show_actor_and_action_in_activity() {
        let (_dir, mut store) = sample();
        for enabled in [true, false] {
            store
                .write(HUMAN, false, |c| c.set_queue_enabled(enabled))
                .unwrap();
        }
        let mut ui = ui_of(&store);
        let text = screen(&mut ui, 140, 40);
        assert!(text.contains("enabled queue merges"), "{text}");
        assert!(text.contains("disabled queue merges"), "{text}");
        for line in text.lines().filter(|line| line.contains("queue merges")) {
            assert!(line.contains("alice"), "{line}");
        }
    }

    #[test]
    fn queue_header_states_and_failure_backoff() {
        use trk_core::dashboard::{CheckRunner, QueueStatus};
        use trk_core::queue::QueueFailure;

        let (_dir, store) = sample();
        let mut ui = ui_of(&store);
        ui.snap.issues.clear();
        ui.refilter(None);
        let runner = CheckRunner {
            pid: 42,
            host: Some("runner.example".into()),
            started_at: "2026-11-20T09:00:00Z".into(),
            heartbeat_at: "2026-11-20T10:00:00Z".into(),
            busy: false,
            pause_seconds: None,
            last_pass_started_at: None,
            last_pass_finished_at: None,
            next_pass_at: None,
            current_issue_id: None,
            current_started_at: None,
            timeout_seconds: None,
        };
        let mut headers = Vec::new();
        for status in [
            QueueStatus::Running,
            QueueStatus::Working,
            QueueStatus::Stopped,
            QueueStatus::Down,
            QueueStatus::Unmanaged,
            QueueStatus::Restarting,
        ] {
            ui.snap.queue.status = status;
            ui.snap.queue.runner = matches!(
                status,
                QueueStatus::Running | QueueStatus::Working | QueueStatus::Unmanaged
            )
            .then(|| runner.clone());
            headers.push(
                screen(&mut ui, 100, 9)
                    .lines()
                    .nth(1)
                    .unwrap()
                    .trim()
                    .to_owned(),
            );
        }
        ui.snap.queue.last_failure = Some(QueueFailure {
            at: "2026-11-20T09:59:55Z".into(),
            message: "runner exited".into(),
            exit: Some(3),
            signal: None,
            consecutive_failures: 2,
            next_retry_at: Some("2026-11-20T10:00:10Z".into()),
        });
        for retry in ["2026-11-20T10:00:10Z", "2026-11-20T09:59:59Z"] {
            ui.snap.queue.last_failure.as_mut().unwrap().next_retry_at = Some(retry.into());
            headers.push(
                screen(&mut ui, 100, 9)
                    .lines()
                    .nth(1)
                    .unwrap()
                    .trim()
                    .to_owned(),
            );
        }
        ui.snap.queue.status = QueueStatus::Stopped;
        let failure = ui.snap.queue.last_failure.as_mut().unwrap();
        failure.next_retry_at = None;
        failure.exit = None;
        failure.signal = Some(9);
        headers.push(
            screen(&mut ui, 100, 9)
                .lines()
                .nth(1)
                .unwrap()
                .trim()
                .to_owned(),
        );
        insta::assert_snapshot!(headers.join("\n"), @"
        queue: running · pid=42
        queue: working · pid=42
        queue: stopped
        queue: down
        queue: unmanaged · pid=42
        queue: restarting
        queue: restarting · retry in 10s · failures 2: runner exited (exit 3)
        queue: restarting · retry now · failures 2: runner exited (exit 3)
        queue: stopped · failures 2: runner exited (signal 9)
        ");

        ui.zoom = true;
        let text = screen(&mut ui, 54, 20);
        assert!(
            text.contains("queue: stopped · failures 2: runner exited"),
            "{text}"
        );
        ui.mode = Mode::Help;
        let help = screen(&mut ui, 100, 40);
        for shortcut in ["S start queue", "X stop queue", "L queue log"] {
            assert!(!help.contains(shortcut), "{help}");
        }
        ui.automation = true;
        ui.mode = Mode::Normal;
        ui.automation_focus = AutomationFocus::Checks;
        let automation = screen(&mut ui, 100, 30);
        for hint in ["S start queue", "X stop queue", "L queue log"] {
            assert!(automation.contains(hint), "{automation}");
        }
        ui.mode = Mode::Confirm(ui::Confirm::StopQueue);
        assert!(screen(&mut ui, 100, 20).contains("Disable the queue and stop its local runner?"));
    }

    #[test]
    fn rex_attention_is_actionable_and_its_items_remain_findable_until_resolved() {
        use super::attention::Attention;
        use trk_core::dashboard::QueueStatus;

        let (_dir, mut store) = sample();
        let mut ui = ui_of(&store);
        // Normal work and an accepted healthy landing are not attention.
        assert!(Attention::project(&ui.snap).summary.is_empty());
        let landing = ui
            .snap
            .issues
            .iter()
            .position(|i| i.waiting.is_some())
            .unwrap();
        if let trk_core::waits::WaitPayload::Gated { gate } = &mut ui.snap.issues[landing]
            .waiting
            .as_mut()
            .unwrap()
            .accepted
            .as_mut()
            .unwrap()
            .payload
        {
            gate.gate = "std.gates.local-merged".into();
        }
        ui.snap.queue.status = QueueStatus::Down;
        let attention = Attention::project(&ui.snap);
        assert_eq!(attention.summary, "Merge queue down · 1 change waiting");
        ui.attention = Some(attention);
        ui.filter = "no match".into();
        ui.tag_filter = Some("unrelated".into());
        ui.show_attention();
        assert_eq!(ui.rows, vec![landing]);
        assert!(screen(&mut ui, 100, 30).contains("Merge queue down"));
        assert!(screen(&mut ui, 100, 30).contains("Fit the windows"));
        assert_eq!(
            ui.attention.as_ref().unwrap().summary,
            "Merge queue down · 1 change waiting"
        );
        ui.snap.queue.status = QueueStatus::Working;
        assert!(Attention::project(&ui.snap).summary.is_empty());

        // An exhausted wake budget does not make healthy CI/landing actionable.
        ui.snap.issues[landing].group = Group::Attention;
        ui.snap.issues[landing].attention =
            vec!["wake cap reached; a gate needing attention will not wake it".into()];
        assert!(Attention::project(&ui.snap).summary.is_empty());
        ui.snap.issues[landing]
            .attention
            .push("condition overdue: due for 120s; runner is idle".into());
        assert_eq!(
            Attention::project(&ui.snap).summary,
            "1 issue needs attention"
        );

        let mut ids = Vec::new();
        for title in ["Choose rollout", "Approve migration"] {
            let id = store
                .write(HUMAN, false, |c| {
                    let id = c.create(NewIssue {
                        title: title.into(),
                        ..Default::default()
                    })?;
                    c.claim(&id, ClaimOpts::default())?;
                    c.wait(
                        &id,
                        WaitOpts {
                            reason: Some(title.into()),
                            ..Default::default()
                        },
                    )?;
                    Ok(id)
                })
                .unwrap();
            ids.push(id);
        }
        let mut ui = ui_of(&store);
        ui.attention = Some(Attention::project(&ui.snap));
        assert_eq!(ui.attention.as_ref().unwrap().summary, "2 decisions needed");
        ui.show_attention();
        assert_eq!(ui.rows.len(), 2);
        // Rendering/viewing does not acknowledge or clear either decision.
        assert!(screen(&mut ui, 100, 30).contains("2 decisions needed"));
        assert_eq!(Attention::project(&ui.snap).issues.len(), 2);
        for id in ids {
            store
                .write(HUMAN, false, |c| c.close(&id, "done", None, false))
                .unwrap();
        }
        let resolved = store
            .read(None, |c| c.dashboard(0, &|_, _, _| None))
            .unwrap();
        assert!(Attention::project(&resolved).summary.is_empty());
    }
}
