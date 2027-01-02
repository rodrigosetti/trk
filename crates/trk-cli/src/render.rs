//! Rendering. Every command builds one typed result; pretty output is a view
//! of the same JSON, never a separate query.

use std::fmt::Write as _;
use std::io::Write;

use comfy_table::{Attribute, Cell, Color, Table, presets};
use owo_colors::OwoColorize;
use serde_json::{Value, json};
use trk_core::error::Error;

pub(crate) fn repo_name(root: &str) -> &str {
    root.rsplit('/').next().unwrap_or(root)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    Pretty,
    Json,
    Jsonl,
}

pub(crate) enum Out {
    Issue(Value),
    /// Several full issues (`show A B`): a JSON array.
    IssueList(Vec<Value>),
    Issues {
        items: Vec<Value>,
        fields: Option<Vec<String>>,
    },
    Log {
        issue: String,
        events: Vec<Value>,
    },
    /// Pretty text and the JSON data it shows.
    Text(String, Value),
    /// Pretty-printed as indented key/values.
    Data(Value),
    /// Nothing on stdout in pretty mode (e.g. after `attach`).
    Silent(Value),
}

pub(crate) struct Renderer {
    pub format: Format,
    pub color: bool,
}

impl Renderer {
    pub(crate) fn emit(&self, out: Out) {
        let stdout = std::io::stdout();
        let mut w = stdout.lock();
        match self.format {
            Format::Json => {
                let data = json_data(out);
                let env =
                    json!({"ok": true, "schema_version": trk_core::SCHEMA_VERSION, "data": data});
                let _ = writeln!(
                    w,
                    "{}",
                    serde_json::to_string_pretty(&env).unwrap_or_default()
                );
            }
            Format::Jsonl => match out {
                Out::Issues { items, fields } => {
                    for i in items {
                        let v = match &fields {
                            Some(f) => project_fields(&i, f),
                            None => i,
                        };
                        let _ = writeln!(w, "{}", serde_json::to_string(&v).unwrap_or_default());
                    }
                }
                Out::Log { events, .. } => {
                    for e in events {
                        let _ = writeln!(w, "{}", serde_json::to_string(&e).unwrap_or_default());
                    }
                }
                other => {
                    let _ = writeln!(
                        w,
                        "{}",
                        serde_json::to_string(&json_data(other)).unwrap_or_default()
                    );
                }
            },
            Format::Pretty => {
                let text = self.pretty(out);
                if !text.is_empty() {
                    let mut s = anstream::AutoStream::new(
                        w,
                        if self.color {
                            anstream::ColorChoice::Always
                        } else {
                            anstream::ColorChoice::Never
                        },
                    );
                    let _ = write!(s, "{text}");
                    if !text.ends_with('\n') {
                        let _ = writeln!(s);
                    }
                }
            }
        }
    }

    pub(crate) fn error(&self, e: &Error) {
        match self.format {
            Format::Json | Format::Jsonl => {
                let env = json!({"ok": false, "schema_version": trk_core::SCHEMA_VERSION, "error": e.to_json()});
                println!("{}", serde_json::to_string_pretty(&env).unwrap_or_default());
            }
            Format::Pretty => {
                let mut s = String::new();
                let label = if self.color {
                    "error:".red().bold().to_string()
                } else {
                    "error:".into()
                };
                let _ = writeln!(s, "{label} {}", e.message());
                let j = e.to_json();
                for key in ["blocked_by", "candidates", "allowed", "problems"] {
                    if let Some(Value::Array(a)) = j.get(key)
                        && !a.is_empty()
                    {
                        let items: Vec<String> = a
                            .iter()
                            .map(|v| match v {
                                Value::String(s) => s.clone(),
                                other => other.to_string(),
                            })
                            .collect();
                        if key == "problems" {
                            for i in items {
                                let _ = writeln!(s, "  - {i}");
                            }
                        } else {
                            let _ =
                                writeln!(s, "  {}: {}", key.replace('_', " "), items.join(", "));
                        }
                    }
                }
                if let Some(results) = j.get("results").and_then(Value::as_array) {
                    for result in results {
                        let id = result["issue"].as_str().unwrap_or_default();
                        let status = result["status"].as_str().unwrap_or_default();
                        let _ = write!(s, "  {id}: {status}");
                        if let Some(message) = result["error"]["message"].as_str() {
                            let _ = write!(s, ": {message}");
                        }
                        s.push('\n');
                        if let Some(hint) = result["error"]["hint"].as_str() {
                            let _ = writeln!(s, "    hint: {hint}");
                        }
                    }
                }
                if let Some(h) = e.hint() {
                    let label = if self.color {
                        "hint:".cyan().to_string()
                    } else {
                        "hint:".into()
                    };
                    let _ = writeln!(s, "  {label} {h}");
                }
                let mut err = anstream::AutoStream::new(
                    std::io::stderr(),
                    if self.color {
                        anstream::ColorChoice::Always
                    } else {
                        anstream::ColorChoice::Never
                    },
                );
                let _ = write!(err, "{s}");
            }
        }
    }

    fn pretty(&self, out: Out) -> String {
        match out {
            Out::Issue(v) => self.issue(&v),
            Out::IssueList(v) => v
                .iter()
                .map(|i| self.issue(i))
                .collect::<Vec<_>>()
                .join(&format!("\n{}\n\n", self.dim(&"─".repeat(40)))),
            Out::Issues { items, fields } => self.table(&items, fields.as_deref()),
            Out::Log { issue, events } => self.log(&issue, &events),
            Out::Text(t, _) => t,
            Out::Data(v) => kv(&v, 0),
            Out::Silent(_) => String::new(),
        }
    }

    pub(crate) fn state_label(&self, state: &str) -> String {
        let s = format!("{} {state}", state_glyph(state));
        if !self.color {
            return s;
        }
        match state {
            "open" => s.green().to_string(),
            "claimed" => s.yellow().to_string(),
            "waiting" => s.cyan().to_string(),
            "closed" => s.green().dimmed().to_string(),
            _ => s,
        }
    }

    fn priority_label(&self, priority: &str) -> String {
        if !self.color {
            return priority.to_string();
        }
        match priority {
            "P0" => priority.red().bold().to_string(),
            "P1" => priority.yellow().to_string(),
            "P2" => priority.cyan().to_string(),
            "P3" => priority.dimmed().to_string(),
            _ => priority.to_string(),
        }
    }

    fn priority_cell(&self, priority: &str) -> Cell {
        let cell = Cell::new(priority);
        if !self.color {
            return cell;
        }
        match priority {
            "P0" => cell.fg(Color::Red).add_attribute(Attribute::Bold),
            "P1" => cell.fg(Color::Yellow),
            "P2" => cell.fg(Color::Cyan),
            "P3" => cell.fg(Color::DarkGrey),
            _ => cell,
        }
    }

    fn dim(&self, s: &str) -> String {
        if self.color {
            s.dimmed().to_string()
        } else {
            s.to_string()
        }
    }

    fn bold(&self, s: &str) -> String {
        if self.color {
            s.bold().to_string()
        } else {
            s.to_string()
        }
    }
    fn heading(&self, s: &str) -> String {
        if self.color {
            s.cyan().bold().to_string()
        } else {
            s.to_string()
        }
    }

    pub(crate) fn issue_id(&self, s: &str) -> String {
        self.heading(s)
    }

    pub(crate) fn ready(&self, s: &str) -> String {
        if self.color {
            s.green().to_string()
        } else {
            s.to_string()
        }
    }

    pub(crate) fn warning(&self, s: &str) -> String {
        if self.color {
            s.yellow().to_string()
        } else {
            s.to_string()
        }
    }

    pub(crate) fn activity(&self, s: &str) -> String {
        if self.color {
            s.cyan().to_string()
        } else {
            s.to_string()
        }
    }

    pub(crate) fn failure(&self, s: &str) -> String {
        if self.color {
            s.red().bold().to_string()
        } else {
            s.to_string()
        }
    }

    /// Keep the lifecycle detail even when a new dependency blocks active work.
    fn detail_cell(i: &Value) -> String {
        let mut detail = Self::lifecycle_detail(i);
        let derived = &i["derived"];
        if i["state"] != "closed"
            && derived["blocked_by"]
                .as_array()
                .is_some_and(|ids| !ids.is_empty())
        {
            if !detail.is_empty() {
                detail.push_str(" · ");
            }
            let progress = &derived["progress"];
            let _ = write!(
                detail,
                "⛔ blocked ({}/{} done) by {}",
                progress["closed"],
                progress["total"],
                cell_text(&derived["blocked_by"])
            );
        }
        detail
    }

    fn lifecycle_detail(i: &Value) -> String {
        if let Some(c) = i.get("claim").filter(|c| !c.is_null()) {
            let actor = c["actor"].as_str().unwrap_or("");
            let since = c["claimed_at"].as_str().map(age).unwrap_or_default();
            return format!("{} {}", short_actor(actor), since);
        }
        if let Some(w) = i.get("waiting").filter(|w| !w.is_null()) {
            return waiting_summary(w);
        }
        if let Some(result) = i.get("gate_result") {
            return crate::gate_view::summary(result);
        }
        i["close_reason"].as_str().unwrap_or("").to_string()
    }

    pub(crate) fn tags(&self, tags: &std::collections::BTreeMap<String, String>) -> String {
        if tags.is_empty() {
            return self.dim("no tags");
        }
        let mut t = Table::new();
        t.load_style(presets::NOTHING);
        if self.color {
            t.enforce_styling();
        } else {
            t.force_no_tty();
        }
        t.set_header(["NAME", "DESCRIPTION"]);
        for (name, description) in tags {
            t.add_row([Cell::new(name), Cell::new(description)]);
        }
        t.to_string()
    }

    pub(crate) fn epics(&self, epics: &[trk_core::model::Epic]) -> String {
        if epics.is_empty() {
            return self.dim("no epics");
        }
        let mut t = Table::new();
        t.load_style(presets::NOTHING);
        if self.color {
            t.enforce_styling();
        } else {
            t.force_no_tty();
        }
        t.set_header(["NAME", "DESCRIPTION", "ISSUES", "ARCHIVED"]);
        for epic in epics {
            t.add_row(vec![
                Cell::new(&epic.name),
                Cell::new(&epic.description),
                Cell::new(epic.issue_count),
                Cell::new(epic.archived_at.as_deref().unwrap_or("")),
            ]);
        }
        t.to_string()
    }

    pub(crate) fn table(&self, items: &[Value], fields: Option<&[String]>) -> String {
        if items.is_empty() {
            return self.dim("no issues");
        }
        let default = [
            "id",
            "priority",
            "type",
            "repository",
            "state",
            "detail",
            "title",
        ];
        let cols: Vec<String> = match fields {
            Some(f) => f.to_vec(),
            None => default.iter().map(ToString::to_string).collect(),
        };
        let mut t = Table::new();
        t.load_style(presets::NOTHING);
        if self.color {
            t.enforce_styling();
        } else {
            t.force_no_tty();
        }
        t.set_header(
            cols.iter()
                .map(|c| Cell::new(c.to_uppercase()).add_attribute(Attribute::Bold)),
        );
        let mut roots = std::collections::HashMap::new();
        if cols.iter().any(|c| c == "repository") {
            for repository in items.iter().map(|i| &i["repository"]) {
                let Some(root) = repository["primary_root"].as_str() else {
                    continue;
                };
                let name = repository["label"]
                    .as_str()
                    .unwrap_or_else(|| repo_name(root));
                let entry = roots.entry(name).or_insert(Some(root));
                if *entry != Some(root) {
                    *entry = None;
                }
            }
        }
        for i in items {
            let row: Vec<Cell> = cols
                .iter()
                .map(|c| match c.as_str() {
                    "repository" => {
                        let root = i["repository"]["primary_root"].as_str();
                        Cell::new(match root {
                            Some(root) => {
                                let name = i["repository"]["label"]
                                    .as_str()
                                    .unwrap_or_else(|| repo_name(root));
                                if roots.get(name) == Some(&Some(root)) {
                                    name
                                } else {
                                    root
                                }
                            }
                            None => "—",
                        })
                    }
                    "priority" => self.priority_cell(i["priority"].as_str().unwrap_or("")),
                    "state" | "status" => {
                        let st = i["state"].as_str().unwrap_or("open");
                        let cell = Cell::new(format!("{} {st}", state_glyph(st)));
                        match st {
                            "open" => cell.fg(Color::Green),
                            "claimed" => cell.fg(Color::Yellow),
                            "waiting" => cell.fg(Color::Cyan),
                            "closed" => cell.fg(Color::DarkGreen),
                            _ => cell,
                        }
                    }
                    "detail" | "claim" => Cell::new(Self::detail_cell(i)),
                    "waiting" => Cell::new(
                        i.get("waiting")
                            .filter(|w| !w.is_null())
                            .map(waiting_summary)
                            .unwrap_or_default(),
                    ),
                    "id" => {
                        Cell::new(i["id"].as_str().unwrap_or("")).add_attribute(Attribute::Bold)
                    }
                    other => Cell::new(cell_text(&field_value(i, other))),
                })
                .collect();
            t.add_row(row);
        }
        t.to_string()
    }

    pub(crate) fn issue(&self, i: &Value) -> String {
        let mut s = String::new();
        let id = i["id"].as_str().unwrap_or("");
        let _ = writeln!(
            s,
            "{}  {}  {}{}",
            self.issue_id(id),
            self.priority_label(i["priority"].as_str().unwrap_or("")),
            self.state_label(i["state"].as_str().unwrap_or("")),
            i["close_reason"]
                .as_str()
                .map(|r| format!(" ({r})"))
                .unwrap_or_default()
        );
        let _ = writeln!(s, "{}", self.bold(i["title"].as_str().unwrap_or("")));
        let meta = format!(
            "created {} by {}{}",
            i["created_at"].as_str().map(age).unwrap_or_default(),
            i["created_by"].as_str().unwrap_or(""),
            i["type"]
                .as_str()
                .map(|t| format!(" · type {t}"))
                .unwrap_or_default()
        );
        let _ = writeln!(s, "{}", self.dim(&meta));
        let repository = i["repository"]["primary_root"]
            .as_str()
            .unwrap_or("No repository");
        let _ = writeln!(s, "{} {repository}", self.dim("repository"));
        if let Some(binding) = i.get("work_binding") {
            let _ = writeln!(s, "{}", self.heading("Adopted work"));
            s.push_str(&kv(binding, 2));
        }
        let blocker_mode = i["blocker_mode"].as_str().unwrap_or("all");
        let requirement = if blocker_mode == "any" {
            "one blocker must finish as done"
        } else {
            "every blocker must finish as done"
        };
        let _ = writeln!(
            s,
            "{} {blocker_mode}: {requirement}; no blockers means unblocked",
            self.dim("blocker mode")
        );
        if let Some(epic) = i["epic"].as_str() {
            let _ = writeln!(s, "{} {epic}", self.dim("epic"));
        }
        let _ = writeln!(
            s,
            "{} {}",
            self.dim("difficulty"),
            i["difficulty"].as_str().unwrap_or("unset")
        );
        if let Some(count) = i["wake_count"].as_u64() {
            let _ = writeln!(s, "{} {count}", self.dim("wakes"));
        }
        for l in i["links"].as_array().into_iter().flatten() {
            let label = l["label"]
                .as_str()
                .map(|l| format!("{l}  "))
                .unwrap_or_default();
            let _ = writeln!(
                s,
                "{} {label}{}",
                self.dim("link"),
                l["url"].as_str().unwrap_or("")
            );
        }
        if let Some(routing) = i.get("routing").filter(|r| !r.is_null()) {
            let _ = writeln!(s, "\n{}", self.heading("Routing"));
            s.push_str(&kv(routing, 2));
        }
        if i["content"]["kind"] == "fields" {
            for name in i["content"]["fields"].as_array().into_iter().flatten() {
                if let Some(name) = name.as_str() {
                    let _ = writeln!(s, "\n{}", self.heading(name));
                    let text = i["content"]["answers"][name].as_str().unwrap_or("");
                    s.push_str(&markdown(text, self.color));
                    if !s.ends_with('\n') {
                        s.push('\n');
                    }
                }
            }
        } else {
            let description = i["description"].as_str().unwrap_or("");
            if !description.trim().is_empty() {
                s.push('\n');
                s.push_str(&markdown(description, self.color));
                if !s.ends_with('\n') {
                    s.push('\n');
                }
            }
        }
        if let Some(origin) = i["content"].get("origin") {
            let _ = writeln!(s, "\n{}", self.heading("Issue field provenance"));
            s.push_str(&kv(origin, 2));
        }
        self.issue_waiting(&mut s, i, id);
        self.issue_state(&mut s, i);
        self.issue_history(&mut s, i);
        s
    }

    fn issue_waiting(&self, s: &mut String, i: &Value, id: &str) {
        if let Some(w) = i.get("waiting").filter(|w| !w.is_null()) {
            let _ = writeln!(s, "\n{}", self.heading("Waiting"));
            let _ = writeln!(
                s,
                "  {}  {}",
                self.dim("kind"),
                w["kind"].as_str().unwrap_or("manual")
            );
            if let Some(r) = w["pending_work"].as_str().or_else(|| w["reason"].as_str()) {
                let _ = writeln!(s, "  {}    {r}", self.dim("for"));
            }
            match w["kind"].as_str() {
                Some("gated") => {
                    let _ = writeln!(
                        s,
                        "  {}   {}",
                        self.dim("gate"),
                        w["gate"].as_str().unwrap_or_default()
                    );
                    let _ = writeln!(s, "  {}  {}", self.dim("state"), waiting_status(w));
                    if w.get("result").is_none() {
                        let _ = writeln!(s, "  {}  not checked", self.dim("last check"));
                    }
                    let _ = writeln!(
                        s,
                        "  {}   {}",
                        self.dim("pass"),
                        if w["on_pass"] == "wake" {
                            "wakes the same session"
                        } else {
                            "closes the issue"
                        }
                    );
                    if let Some(result) = w.get("result") {
                        for (label, value) in crate::gate_view::fields(result) {
                            let _ = writeln!(s, "  {}  {value}", self.dim(&label));
                        }
                    }
                }
                _ if w["resumption"].is_string() => {
                    let _ = writeln!(s, "  {}  {}", self.dim("state"), waiting_status(w));
                }
                _ => {
                    let _ = writeln!(s,
                    "  {}",
                    self.dim(&format!(
                        "manual wait; human: trk resume {id} --message \"<decision>\" --json; or trk close {id} --json / trk reopen {id} --json"
                    ))
                );
                }
            }
        }
        if let Some(result) = i.get("gate_result") {
            let _ = writeln!(s, "\n{}", self.heading("Last accepted gate result"));
            for (label, value) in crate::gate_view::fields(result) {
                let _ = writeln!(s, "  {}  {value}", self.dim(&label));
            }
            let recovery = if i["state"] == "open" {
                format!("trk run {id} --json")
            } else {
                format!("trk show {id} --with runs,claims --json")
            };
            let _ = writeln!(
                s,
                "  {}  Inspect evidence before retrying; {recovery}",
                self.dim("recovery")
            );
        }
    }

    fn issue_state(&self, s: &mut String, i: &Value) {
        if let Some(deps) = i.get("deps") {
            let by = deps["blocked_by"].as_array().map_or(&[][..], Vec::as_slice);
            let blocks = deps["blocks"].as_array().map_or(&[][..], Vec::as_slice);
            if !by.is_empty() || !blocks.is_empty() {
                let _ = writeln!(s, "\n{}", self.heading("Blockers"));
                for e in by {
                    let _ = writeln!(s, "  {} {}", self.dim("blocked by"), self.edge(e));
                }
                for e in blocks {
                    let _ = writeln!(s, "  {} {}", self.dim("blocker for"), self.edge(e));
                }
            }
        }
        if let Some(c) = i.get("claim").filter(|c| !c.is_null()) {
            let _ = writeln!(s, "\n{}", self.heading("Claim"));
            let _ = write!(s, "  {}", c["actor"].as_str().unwrap_or(""));
            if let Some(o) = c["on_behalf_of"].as_str() {
                let _ = write!(s, " {} {o}", self.dim("on behalf of"));
            }
            s.push_str(&self.dim(&format!(
                " · since {}",
                c["claimed_at"].as_str().map(age).unwrap_or_default()
            )));
            if let Some(l) = c["lease_until"].as_str() {
                s.push_str(&self.dim(&format!(" · lease until {l}")));
            }
            s.push('\n');
            for k in ["agent", "terminal", "worktree", "host"] {
                if let Some(v) = c[k].as_str() {
                    let _ = writeln!(s, "  {} {v}", self.dim(&format!("{k}:")));
                }
            }
        }
        let d = &i["derived"];
        let mut flags = vec![];
        if d["ready"].as_bool() == Some(true) {
            flags.push(self.ready("ready"));
        }
        if let Some(b) = d["blocked_by"].as_array().filter(|a| !a.is_empty()) {
            flags.push(format!(
                "{} {}",
                self.warning("⛔ blocked by"),
                b.iter()
                    .filter_map(|x| x.as_str())
                    .map(|id| self.issue_id(id))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if let Some(unblocks) = d["unblocks_higher_priority"]
            .as_array()
            .filter(|items| !items.is_empty())
        {
            flags.push(format!(
                "unblocks higher-priority work: {}",
                unblocks
                    .iter()
                    .map(|item| format!(
                        "{} ({})",
                        self.issue_id(item["id"].as_str().unwrap_or("")),
                        self.priority_label(item["priority"].as_str().unwrap_or(""))
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }

        if let Some(p) = d.get("progress") {
            flags.push(format!(
                "{} {}/{}",
                self.dim("progress"),
                p["closed"],
                p["total"]
            ));
        }
        if !flags.is_empty() {
            let _ = writeln!(s, "\n{}", self.heading("State"));
            for f in flags {
                let _ = writeln!(s, "  {f}");
            }
        }
    }

    fn issue_history(&self, s: &mut String, i: &Value) {
        if let Some(notes) = i["notes"].as_array().filter(|a| !a.is_empty()) {
            let _ = writeln!(s, "\n{}", self.heading("Notes"));
            for n in notes {
                let _ = writeln!(
                    s,
                    "  {} {} {}{}",
                    self.dim(&format!("#{}", n["seq"])),
                    self.dim(n["at"].as_str().unwrap_or("")),
                    short_actor(n["actor"].as_str().unwrap_or("")),
                    n["amends"]
                        .as_i64()
                        .map(|a| self.dim(&format!(" (amends #{a})")))
                        .unwrap_or_default()
                );
                for line in n["body"].as_str().unwrap_or("").lines() {
                    let _ = writeln!(s, "    {line}");
                }
            }
        }
        if let Some(ev) = i["events"].as_array().filter(|a| !a.is_empty()) {
            let _ = writeln!(s, "\n{}", self.heading("Timeline"));
            for e in ev {
                let _ = writeln!(s, "  {}", self.event_line(e));
            }
        }
        if let Some(cl) = i["claims"].as_array().filter(|a| !a.is_empty()) {
            let _ = writeln!(s, "\n{}", self.heading("Claim history"));
            for c in cl {
                let _ = writeln!(
                    s,
                    "  {} {} → {} ({}){}",
                    c["actor"].as_str().unwrap_or(""),
                    self.dim(c["claimed_at"].as_str().unwrap_or("")),
                    self.dim(c["released_at"].as_str().unwrap_or("active")),
                    c["release_reason"].as_str().unwrap_or("-"),
                    c["worktree"]
                        .as_str()
                        .map(|w| format!(" · {w}"))
                        .unwrap_or_default()
                );
            }
        }
        if let Some(launches) = i["launches"].as_array().filter(|items| !items.is_empty()) {
            let _ = writeln!(
                s,
                "\n{}",
                self.heading("Launch history (recorded at launch)")
            );
            for launch in launches {
                if launch.get("plan").is_some() {
                    s.push_str(&kv(launch, 2));
                } else {
                    let _ = writeln!(
                        s,
                        "  {} · {} · agent {} · model {}{}",
                        launch["at"].as_str().unwrap_or(""),
                        launch["status"].as_str().unwrap_or("prepared"),
                        launch["agent"].as_str().unwrap_or("unrecorded"),
                        launch["model"].as_str().unwrap_or("unrecorded"),
                        launch["run_id"]
                            .as_str()
                            .map(|id| format!(" · run {id}"))
                            .unwrap_or_default()
                    );
                }
            }
        }
    }

    fn edge(&self, e: &Value) -> String {
        let state = e["state"].as_str().unwrap_or("");
        let label = match (state, e["close_reason"].as_str()) {
            ("closed", Some("abandoned")) => self.warning("× closed (abandoned; not satisfied)"),
            ("closed", Some(reason)) => format!("{} ({reason})", self.state_label(state)),
            _ => self.state_label(state),
        };
        format!(
            "{}  {label}  {}  · {}",
            self.issue_id(e["id"].as_str().unwrap_or("")),
            e["title"].as_str().unwrap_or(""),
            e["repository"]["primary_root"]
                .as_str()
                .unwrap_or("No repository")
        )
    }

    pub(crate) fn event_line(&self, e: &Value) -> String {
        let p = &e["payload"];
        let op = e["op"].as_str().unwrap_or("");
        let what = match op {
            "create" => format!(
                "created \"{}\"{}",
                p["title"].as_str().unwrap_or(""),
                p["followup_of"]
                    .as_str()
                    .map(|f| format!(" as a follow-up of {}", self.issue_id(f)))
                    .unwrap_or_default()
            ),
            "epic_create" => format!("created epic {}", p["name"].as_str().unwrap_or("")),
            "epic_rename" => format!(
                "renamed epic {} → {}",
                p["from"].as_str().unwrap_or(""),
                p["to"].as_str().unwrap_or("")
            ),
            "epic_archive" => format!("archived epic {}", p["name"].as_str().unwrap_or("")),
            "set" if p["epic"].is_string() => format!(
                "edited epic {} description",
                p["epic"].as_str().unwrap_or("")
            ),
            "set" if p["queue"]["to"].is_boolean() => {
                if p["queue"]["to"] == true {
                    "enabled queue merges".to_owned()
                } else {
                    "disabled queue merges".to_owned()
                }
            }
            "set" if p.get("launch_plan").is_some() => {
                format!(
                    "recorded launch plan for claim {}\n{}",
                    p["claim"],
                    kv(&p["launch_plan"], 2)
                )
            }
            "set" => {
                let ch: Vec<String> = p["changes"]
                    .as_object()
                    .map(|m| {
                        m.iter()
                            .map(|(k, v)| format!("{k}={}", short(&cell_text(&v["to"]), 40)))
                            .collect()
                    })
                    .unwrap_or_default();
                format!("set {}", ch.join(", "))
            }
            "claim" => format!(
                "claimed{}",
                p["stolen_from"]
                    .as_str()
                    .map(|s| format!(", stolen from {s}"))
                    .unwrap_or_default()
            ),
            "wait" if p["kind"] == "gated" => format!(
                "waiting on gate {}: {}",
                p["gate"].as_str().unwrap_or("unknown"),
                p["reason"].as_str().unwrap_or("")
            ),
            "wait" => format!(
                "waiting{}; a human decides",
                p["reason"]
                    .as_str()
                    .map(|r| format!(" for {}", short(r, 60)))
                    .unwrap_or_default()
            ),
            "reopen" => format!(
                "reopened from {}{}",
                p["from"].as_str().unwrap_or(""),
                if p["cause"]["kind"] == "gate_result" {
                    " by its gate"
                } else {
                    ""
                }
            ),
            "release" => format!(
                "ended claim of {} ({})",
                short_actor(p["claimant"].as_str().unwrap_or("")),
                p["reason"].as_str().unwrap_or("")
            ),
            "close" => format!(
                "closed as {}{}",
                p["reason"].as_str().unwrap_or(""),
                if p["by_gate"] == true {
                    " by its gate"
                } else {
                    ""
                }
            ),
            "dep_add" => format!(
                "+ {} is a blocker for {}",
                self.issue_id(p["blocker"].as_str().unwrap_or("")),
                self.issue_id(p["blocked"].as_str().unwrap_or(""))
            ),
            "dep_rm" => format!(
                "- {} is a blocker for {}",
                self.issue_id(p["blocker"].as_str().unwrap_or("")),
                self.issue_id(p["blocked"].as_str().unwrap_or(""))
            ),
            "note" => format!(
                "note: {}",
                short(
                    p["body"]
                        .as_str()
                        .unwrap_or("")
                        .lines()
                        .next()
                        .unwrap_or(""),
                    80
                )
            ),
            other => other.to_string(),
        };
        let forced = if p["forced"].as_bool() == Some(true) {
            " [forced]"
        } else {
            ""
        };
        format!(
            "{} {} {}  {}{}",
            self.dim(&format!("#{:<4}", e["seq"])),
            self.dim(e["at"].as_str().unwrap_or("")),
            short_actor(e["actor"].as_str().unwrap_or("")),
            what,
            forced
        )
    }

    fn log(&self, issue: &str, events: &[Value]) -> String {
        let mut s = format!("{}\n", self.bold(issue));
        for e in events {
            let _ = writeln!(s, "{}", self.event_line(e));
            if e["op"] == "note" {
                for line in e["payload"]["body"].as_str().unwrap_or("").lines().skip(1) {
                    let _ = writeln!(s, "        {line}");
                }
            }
        }
        s
    }
}

fn state_glyph(state: &str) -> &'static str {
    match state {
        "claimed" => "●",
        "waiting" => "◷",
        "closed" => "✓",
        _ => "○",
    }
}

/// One line for a waiting issue: its pending work and next gate check.
fn waiting_summary(w: &Value) -> String {
    let reason = w["pending_work"]
        .as_str()
        .or_else(|| w["reason"].as_str())
        .map(|r| short(r, 40));
    let mut when = waiting_status(w);
    let kind = w["kind"].as_str().unwrap_or("manual");
    when = format!("{kind} · {when}");
    if let Some(result) = w.get("result") {
        let _ = write!(when, " · {}", crate::gate_view::summary(result));
    }
    if w["kind"] == "gated" {
        when.push_str(if w["on_pass"] == "wake" {
            " · pass wakes"
        } else {
            " · pass closes"
        });
    }
    match reason {
        Some(r) => format!("{r} · {when}"),
        None => when,
    }
}

fn waiting_status(w: &Value) -> String {
    if let Some(kind) = w["resumption"].as_str() {
        return format!("{kind} continuation queued for worker capacity");
    }
    if w["kind"] != "gated" {
        return "needs a human".into();
    }
    if w["handler"]["kind"] == "blockers_satisfied" && w["next_run_at"].is_null() {
        return "waiting for blocker changes".into();
    }
    let mut status = match w["phase"].as_str() {
        Some("running") => w["started_at"]
            .as_str()
            .and_then(|t| t.parse::<jiff::Timestamp>().ok())
            .map_or_else(
                || "running".into(),
                |t| {
                    let elapsed = (jiff::Timestamp::now() - t).as_secs().max(0);
                    format!("running {}", span(elapsed))
                },
            ),
        Some("queued") => "queued".into(),
        Some("stalled") => "stalled".into(),
        _ => match w["next_run_at"]
            .as_str()
            .or_else(|| w["schedule"]["next_check_at"].as_str())
        {
            Some(t) if !w["due"].as_bool().unwrap_or(false) => {
                format!("gate {}", until(t))
            }
            _ => "due · no runner".into(),
        },
    };
    if let Some(admission) = w.get("admission").filter(|a| !a.is_null()) {
        match serde::Deserialize::deserialize(admission) {
            Ok(projection) => crate::check::admission_state(&mut status, &projection),
            Err(error) => {
                let _ = write!(status, " · invalid admission: {error}");
            }
        }
    }
    status
}

fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

/// Agent ids are shortened in tables: `claude-code:1293…`; humans show the
/// local part of their email.
pub(crate) fn short_actor(a: &str) -> String {
    if let Some(rest) = a.strip_prefix("agent:") {
        let (h, sess) = rest.split_once(':').unwrap_or((rest, ""));
        return format!("{h}:{}", short(sess, 4));
    }
    if let Some(e) = a.strip_prefix("human:") {
        return e.split('@').next().unwrap_or(e).to_string();
    }
    a.to_string()
}

fn now() -> jiff::Timestamp {
    std::env::var("TRK_NOW")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(jiff::Timestamp::now)
}

fn span(secs: i64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86400)
    }
}

/// "12m", "3h", "2d" since an RFC 3339 timestamp.
pub(crate) fn age(ts: &str) -> String {
    let Ok(t) = ts.parse::<jiff::Timestamp>() else {
        return ts.to_string();
    };
    span((now() - t).as_secs().max(0))
}

/// "in 4m", or "now" when the time has passed.
pub(crate) fn until(ts: &str) -> String {
    let Ok(t) = ts.parse::<jiff::Timestamp>() else {
        return ts.to_string();
    };
    let secs = (t - now()).as_secs();
    if secs <= 0 {
        return "now".into();
    }
    format!("in {}", span(secs))
}

pub(crate) fn cell_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(cell_text).collect::<Vec<_>>().join(", "),
        other => other.to_string(),
    }
}

/// A value for `--fields` NAME from an issue object.
pub(crate) fn field_value(i: &Value, name: &str) -> Value {
    match name {
        "status" => i["state"].clone(),
        "reason" => i["close_reason"].clone(),
        "created" => i["created_at"].clone(),
        "updated" => i["updated_at"].clone(),
        "closed" => i["closed_at"].clone(),
        "claimed-by" => i["claim"]["actor"].clone(),
        "lease" => i["claim"]["lease_until"].clone(),
        "ready" => i["derived"]["ready"].clone(),
        "due" => i["derived"]["due"].clone(),
        "blocked-by" => i["derived"]["blocked_by"].clone(),
        "next-run" => i["waiting"]["next_run_at"].clone(),
        n => i.get(n).cloned().unwrap_or(Value::Null),
    }
}

pub(crate) fn project_fields(i: &Value, fields: &[String]) -> Value {
    let mut m = serde_json::Map::new();
    for f in fields {
        m.insert(f.clone(), field_value(i, f));
    }
    Value::Object(m)
}

fn json_data(out: Out) -> Value {
    match out {
        Out::Issue(v) | Out::Data(v) | Out::Text(_, v) | Out::Silent(v) => v,
        Out::IssueList(v) => Value::Array(v),
        Out::Issues { items, fields } => Value::Array(match fields {
            Some(f) => items.iter().map(|i| project_fields(i, &f)).collect(),
            None => items,
        }),
        Out::Log { events, .. } => Value::Array(events),
    }
}

fn markdown(md: &str, color: bool) -> String {
    if !color {
        return md.to_string();
    }
    let skin = termimad::MadSkin::default();
    let width = termimad::terminal_size().0.clamp(40, 120) as usize;
    skin.text(md, Some(width)).to_string()
}

// Keys and leaves can contain arbitrary provider data. Strip controls only
// when displaying them, not in the recorded or machine-readable identity.
fn display_text(text: &str) -> std::borrow::Cow<'_, str> {
    if text.bytes().all(|b| b.is_ascii_graphic() || b == b' ') {
        text.into()
    } else {
        trk_core::gate::sanitize_text(text).into()
    }
}

fn display_cell(v: &Value) -> std::borrow::Cow<'_, str> {
    match v {
        Value::String(s) => display_text(s),
        Value::Array(_) | Value::Object(_) => trk_core::gate::sanitize_text(&cell_text(v)).into(),
        _ => cell_text(v).into(),
    }
}

/// Indented key/value text for arbitrary JSON.
pub(crate) fn kv(v: &Value, indent: usize) -> String {
    let pad = " ".repeat(indent);
    match v {
        Value::Object(m) => {
            let mut s = String::new();
            for (key, value) in m {
                let label = display_text(key);
                match value {
                    Value::Null if key == "repository" => {
                        let _ = writeln!(s, "{pad}{label}: No repository");
                    }
                    Value::Object(fields) if !fields.is_empty() => {
                        let _ = write!(s, "{pad}{label}:\n{}", kv(value, indent + 2));
                    }
                    Value::Array(items) if items.iter().any(Value::is_object) => {
                        let _ = writeln!(s, "{pad}{label}:");
                        for item in items {
                            let inner = kv(item, indent + 4);
                            let _ = writeln!(
                                s,
                                "{pad}  - {}",
                                inner
                                    .trim_start()
                                    .trim_end()
                                    .replace('\n', &format!("\n{pad}    "))
                            );
                        }
                    }
                    _ => {
                        let _ = writeln!(s, "{pad}{label}: {}", display_cell(value));
                    }
                }
            }
            s
        }
        Value::Array(a) => {
            let mut s = String::new();
            for y in a {
                let _ = writeln!(s, "{pad}- {}", kv(y, indent + 2).trim());
            }
            s
        }
        other => format!("{pad}{}\n", display_cell(other)),
    }
}
