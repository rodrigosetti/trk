//! Read-only dependency neighborhoods, rendered by Graphviz without a shell.

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;
use std::io::{Seek, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use clap::Args;
use clap_complete::engine::ArgValueCompleter;
use trk_core::error::{Code, Error, Result};
use trk_core::model::{BlockerMode, State};
use trk_core::view::{IssueView, With};

use crate::{Global, env::Env};

#[derive(Args)]
#[group(skip)]
#[command(group(clap::ArgGroup::new("graph_selection").required(true).args(["id", "query"])))]
pub(crate) struct GraphArgs {
    /// Exact issue ID; defaults to one hop of prerequisites
    #[arg(value_name = "ID", add = ArgValueCompleter::new(crate::completion::issue_ids))]
    pub id: Option<String>,
    /// Select seeds using trk list syntax or @saved-view; defaults to depth 0
    #[arg(long, value_name = "QUERY")]
    pub query: Option<String>,
    /// Follow up to N dependency hops (0 selects only seeds)
    #[arg(long, value_name = "N")]
    pub depth: Option<usize>,
    /// Traverse dependents instead; arrows remain prerequisite → dependent
    #[arg(long)]
    pub dependents: bool,
    /// Write SVG atomically to PATH instead of stdout
    #[arg(short = 'o', long, value_name = "PATH")]
    pub output: Option<PathBuf>,
}

pub(crate) fn run(g: &Global, args: GraphArgs) -> Result<()> {
    let env = Env::new_readonly(g)?;
    let query = args
        .query
        .as_deref()
        .map(|q| crate::query::resolve(&env, q, None, None, None, false))
        .transpose()?;
    let store = trk_core::Store::open_read_only(&env.loc.home.db, env.store_opts()?)?;
    let nodes = store.read(env.actor.as_deref(), |c| {
        let seeds = if let Some(id) = &args.id {
            vec![c.issue_view(
                &c.issue(&c.resolve_id(id)?)?,
                With {
                    deps: true,
                    ..Default::default()
                },
            )?]
        } else {
            let q = query.as_ref().expect("clap requires a selection");
            c.list(&q.query, q.sort.as_deref(), q.limit)?
        };
        let depth = args.depth.unwrap_or(usize::from(args.id.is_some()));
        let mut nodes = BTreeMap::new();
        let mut pending = VecDeque::new();
        for issue in seeds {
            pending.push_back((issue.id.clone(), 0));
            nodes.insert(issue.id.clone(), issue);
        }
        while let Some((id, hop)) = pending.pop_front() {
            if hop >= depth {
                continue;
            }
            let deps = nodes[&id].deps.as_ref().expect("dependencies requested");
            let edges = if args.dependents {
                &deps.blocks
            } else {
                &deps.blocked_by
            };
            let next: Vec<_> = edges
                .iter()
                .filter(|e| !nodes.contains_key(&e.id))
                .map(|e| e.id.clone())
                .collect();
            for id in next {
                let issue = c.issue_view(
                    &c.issue(&id)?,
                    With {
                        deps: true,
                        ..Default::default()
                    },
                )?;
                pending.push_back((id.clone(), hop + 1));
                nodes.insert(id, issue);
            }
        }
        Ok(nodes)
    })?;
    let dot = dot_source(&nodes);
    // A seekable stdin avoids pipe deadlocks when dot emits output while reading.
    let mut input = tempfile::tempfile()?;
    input.write_all(dot.as_bytes())?;
    input.rewind()?;
    let rendered = Command::new("dot").arg("-Tsvg")
        .stdin(Stdio::from(input)).stdout(Stdio::piped()).stderr(Stdio::piped())
        .output().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Error::new(Code::NotFound, "Graphviz 'dot' was not found on PATH")
                    .with_hint("install Graphviz: brew install graphviz (macOS), or apt install graphviz (Debian/Ubuntu); then retry trk graph")
            } else { e.into() }
        })?;
    if !rendered.status.success() {
        return Err(Error::new(
            Code::BadArgs,
            format!(
                "Graphviz dot failed ({}): {}",
                rendered.status,
                String::from_utf8_lossy(&rendered.stderr).trim()
            ),
        ));
    }
    if !rendered.stderr.is_empty() {
        std::io::stderr().lock().write_all(&rendered.stderr)?;
    }
    if let Some(path) = args.output {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(&rendered.stdout)?;
        file.persist(&path).map_err(|e| Error::from(e.error))?;
    } else {
        std::io::stdout().lock().write_all(&rendered.stdout)?;
    }
    Ok(())
}

/// Escape Graphviz HTML-label text, not DOT strings or record labels.
fn html(text: &str) -> String {
    let mut out = String::new();
    let mut column = 0;
    for ch in text.chars() {
        if ch == '\n' || (ch.is_whitespace() && column >= 48) {
            out.push_str("<BR ALIGN=\"LEFT\"/>");
            column = 0;
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            // Graphviz substitutes \N, \G, etc. even inside HTML labels.
            '\\' => out.push_str("\\\\"),
            // XML 1.0 forbids these even as numeric references.
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
        column += 1;
    }
    out
}

fn dot_source(nodes: &BTreeMap<String, IssueView>) -> String {
    let mut dot = String::from(
        "digraph issues {\n graph [rankdir=LR bgcolor=\"#fafaf7\" pad=\"0.3\" nodesep=\"0.3\" ranksep=\"0.6\" fontname=\"Helvetica\" fontcolor=\"#142d36\" labelloc=t labeljust=l label=\"TRK / DEPENDENCIES\\nPrerequisite → dependent\\nSolid: currently blocking · Dashed: not holding up work\"];\n node [shape=box style=\"rounded,filled\" fontname=\"Helvetica\" fontcolor=\"#142d36\" margin=\"0.12,0.09\"];\n edge [arrowsize=0.7];\n",
    );
    let indexes: BTreeMap<_, _> = nodes.keys().enumerate().map(|(i, id)| (id, i)).collect();
    for (id, issue) in nodes {
        let (fill, color) = match issue.state {
            State::Closed => ("#eef1f2", "#596970"),
            State::Waiting => ("#f6eddc", "#825218"),
            State::Claimed => ("#e6eefb", "#325d92"),
            State::Open if issue.derived.ready => ("#e3f3f0", "#116859"),
            State::Open => ("#fbe8e4", "#923d31"),
        };
        let readiness = if issue.derived.ready {
            "ready"
        } else if issue.state == State::Open {
            "blocked"
        } else {
            "not eligible (not open)"
        };
        let mut state = format!("State: {}", issue.state);
        if let Some(reason) = &issue.close_reason {
            let _ = write!(state, " · {reason}");
        }
        let mut details = format!(
            "<TR><TD ALIGN=\"LEFT\">{}</TD></TR><TR><TD ALIGN=\"LEFT\">Readiness: {readiness}</TD></TR>",
            html(&state)
        );
        if let Some(progress) = &issue.derived.progress {
            let mode = match issue.blocker_mode {
                BlockerMode::All => "ALL",
                BlockerMode::Any => "ANY",
            };
            let satisfied = issue.derived.blocked_by.is_empty();
            let _ = write!(
                details,
                "<TR><TD ALIGN=\"LEFT\">{mode} {}/{} done · {}</TD></TR>",
                progress.closed,
                progress.total,
                if satisfied { "satisfied" } else { "blocked" }
            );
        }
        let outside = issue
            .deps
            .as_ref()
            .expect("dependencies requested")
            .blocked_by
            .iter()
            .filter(|e| !nodes.contains_key(&e.id))
            .count();
        if outside > 0 {
            let _ = write!(
                details,
                "<TR><TD ALIGN=\"LEFT\">{outside} prerequisite(s) outside view</TD></TR>"
            );
        }
        let _ = writeln!(
            dot,
            "n{} [fillcolor=\"{fill}\" color=\"{color}\" label=<<TABLE BORDER=\"0\" CELLBORDER=\"0\" CELLPADDING=\"2\"><TR><TD ALIGN=\"LEFT\"><FONT POINT-SIZE=\"10\">{} / {}</FONT></TD></TR><TR><TD ALIGN=\"LEFT\"><FONT POINT-SIZE=\"15\"><B>{}</B></FONT></TD></TR>{details}</TABLE>>];",
            indexes[id],
            html(id),
            html(&issue.issue_type),
            html(&issue.title)
        );
    }
    for (id, issue) in nodes {
        for edge in &issue
            .deps
            .as_ref()
            .expect("dependencies requested")
            .blocked_by
        {
            if let Some(source) = indexes.get(&edge.id) {
                let blocking =
                    issue.state != State::Closed && issue.derived.blocked_by.contains(&edge.id);
                let (style, color, width) = if blocking {
                    ("solid", "#923d31", "1.8")
                } else {
                    ("dashed", "#8a999b", "1.2")
                };
                let _ = writeln!(
                    dot,
                    "n{source} -> n{} [style={style} color=\"{color}\" penwidth={width}];",
                    indexes[id]
                );
            }
        }
    }
    dot.push_str("}\n");
    dot
}
