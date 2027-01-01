//! `trk`: a local issue tracker and agent launcher.

mod adopt;
mod check;
mod commands;
mod completion;
mod dashboard;
mod editor;
mod env;
mod fixture_lifetime;
mod gate_view;
mod gates;
mod gc;
mod graph;
mod herdr;
mod install_source;
mod launcher;
mod query;
mod render;
mod rex;
mod run;
mod run_status;
mod schema2;
mod server;
mod session;
mod skill;
mod worker;

use std::io::IsTerminal;
use std::path::PathBuf;

use clap::{Args, CommandFactory, Parser, Subcommand, ValueHint};
use clap_complete::{CompleteEnv, engine::ArgValueCompleter};

use crate::render::{Format, Renderer};

#[derive(Parser)]
#[command(
    name = "trk",
    version = env!("TRK_VERSION"),
    about = "A local issue tracker and agent launcher for all your checkouts and independent work",
    after_help = "Installation: TRK_HOME (default ~/.trk); run `trk install` once, from anywhere.\n\
    Creation defaults to no repository, even inside Git. No registration is needed.\n\
    --repo PATH selects and trusts the primary checkout's .trk/config.toml, including executable instructions.\n\
    Lists span one graph; a repository filter never changes readiness. Runs use the issue's stored association.\n\
    With automation enabled, list, ready, show, whoami and dashboard can start the local server and resume checks (including merges) and workers.\n\
    Issue IDs are exact strings such as 04kq7; use #04kq7 only in prose.\n\
    Shell completions: `eval \"$(COMPLETE=bash trk)\"` (or use zsh).\n\
    Manual: https://rodrigosetti.github.io/trk/",
    max_term_width = 100
)]
struct Cli {
    #[command(flatten)]
    global: Global,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args, Clone, Default)]
pub struct Global {
    /// Output format (default: pretty on a TTY, json otherwise)
    #[arg(long, global = true, env = "TRK_FORMAT", value_parser = ["pretty", "json", "jsonl"])]
    format: Option<String>,
    /// Shorthand for --format json
    #[arg(long, global = true)]
    json: bool,
    #[arg(
        long = "as",
        global = true,
        env = "TRK_ACTOR",
        value_name = "ACTOR",
        help = "Acting actor: human:<email> or agent:<harness>:<id>"
    )]
    pub actor: Option<String>,
    /// Obsolete project selector, retained only for migration diagnostics.
    #[arg(long, global = true, hide = true, value_name = "DIR")]
    pub dir: Option<PathBuf>,
    /// Disable color
    #[arg(long, global = true)]
    no_color: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Initialize or upgrade the user tracker (~/.trk or `TRK_HOME`)
    #[command(
        after_help = "Install the executable separately. Run once from any directory; no Git or launcher required.\n\
        Creates config.toml and trk.db under TRK_HOME (default ~/.trk) and shared guidance under HOME.\n\
        Repeats preserve settings. Review `trk upgrade` before upgrading. No project data is imported.\n\
        Review old TRK_USER_DIR/XDG settings before converting them. Remove obsolete TRK_DIR and --dir."
    )]
    Install {
        /// Write only schema and user identity, with no active composition
        #[arg(long, conflicts_with_all = ["preset", "from", "list_presets"])]
        minimal: bool,
        /// Select a standard bundle composition (default: local)
        #[arg(long = "bundle", value_name = "NAME", conflicts_with = "from")]
        preset: Option<String>,
        /// Reference a TOML bundle's local composition
        #[arg(long, value_name = "MANIFEST")]
        from: Option<PathBuf>,
        /// List standard bundle compositions without installing anything
        #[arg(long = "list-bundles", conflicts_with_all = ["preset", "from"])]
        list_presets: bool,
        /// Interactively preview user setup (TTY and pretty output only)
        #[arg(long, conflicts_with_all = ["preset", "from", "minimal", "list_presets"])]
        guided: bool,
    },
    /// Preview upgrades of `TRK_HOME` (default ~/.trk); never import project databases
    Upgrade {
        /// Compare with this standard composition instead of recorded provenance
        #[arg(long = "bundle", value_name = "NAME", conflicts_with_all = ["from", "minimal"])]
        bundle: Option<String>,
        /// Compare with an explicit bundle manifest
        #[arg(long, value_name = "MANIFEST", conflicts_with = "minimal")]
        from: Option<PathBuf>,
        /// Preview a minimal installation without an active composition
        #[arg(long)]
        minimal: bool,
        /// Complete proposed configuration, anchored at the user config
        #[arg(long, conflicts_with = "apply")]
        candidate: Option<PathBuf>,
        /// Apply a saved, explicitly reviewed JSON preview
        #[arg(long, conflicts_with_all = ["bundle", "from", "minimal"])]
        apply: Option<PathBuf>,
        /// Accept every semantic and authority change identified by this artifact hash
        #[arg(long, requires = "apply")]
        accept: Option<String>,
    },
    /// List or relocate recorded checkouts
    Repo {
        #[command(subcommand)]
        cmd: RepoCmd,
    },
    /// Migrate offline project trackers or translate historical issue IDs
    Import {
        #[command(subcommand)]
        cmd: ImportCmd,
    },
    /// Query installation-wide issues; use `repo=none` for unassociated work
    List {
        /// Restrict to this checkout
        #[arg(long, value_name = "PATH", value_hint = ValueHint::DirPath)]
        repo: Option<PathBuf>,
        /// Query expression (e.g. text~"phrase") or @saved-view; omit to list all
        query: Vec<String>,
        /// Columns (pretty) or keys (JSON)
        #[arg(long, value_delimiter = ',')]
        fields: Option<Vec<String>>,
        /// Sort by a field; prefix with - for descending
        #[arg(long, allow_hyphen_values = true)]
        sort: Option<String>,
        /// Maximum number of issues to return
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Open issues whose blocker mode is satisfied by completed work: `trk list 'ready …'`
    Ready {
        /// Restrict to this checkout
        #[arg(long, value_name = "PATH", value_hint = ValueHint::DirPath)]
        repo: Option<PathBuf>,
        /// Additional query or @saved-view; use repo=none for unassociated work
        query: Vec<String>,
        /// Columns (pretty) or keys (JSON)
        #[arg(long, value_delimiter = ',')]
        fields: Option<Vec<String>>,
        /// Sort by a field; prefix with - for descending
        #[arg(long, allow_hyphen_values = true)]
        sort: Option<String>,
        /// Maximum number of issues to return
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Render a read-only issue dependency subgraph as SVG (requires Graphviz dot)
    Graph(graph::GraphArgs),
    /// Full issue with derived state
    Show {
        /// Exact installation-wide IDs; for old imported IDs use `trk import lookup`
        #[arg(required = true, value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        ids: Vec<String>,
        /// Extra sections: notes,events,deps,claims,runs (or all); claims/runs include both histories
        #[arg(long, default_value = "deps,notes")]
        with: String,
        /// Include retained launch plans and detailed routing/content provenance
        #[arg(long)]
        verbose: bool,
        /// Include read-only #ID and historical path:ID mention positions and resolution in JSON
        #[arg(long)]
        mentions: bool,
    },
    /// Block until an exact local issue ID is closed as done (read-only, not a durable wait)
    Observe {
        /// Exact installation-wide target ID
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        target: String,
        /// Positive bounded duration with ms/s/m/h/d/w unit
        #[arg(long)]
        timeout: String,
        /// Exact observer ID for self/dependency checks (inferred for managed runs)
        #[arg(long, value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        observer: Option<String>,
    },
    /// Discover the selected type's required named text fields without filing an issue
    Fields {
        /// Use this primary checkout's trusted catalog instead of the user catalog alone
        #[arg(long, value_name = "PATH", value_hint = ValueHint::DirPath)]
        repo: Option<PathBuf>,
        /// Active issue type (default: the selected context's filing type)
        #[arg(long = "type")]
        issue_type: Option<String>,
        /// Include full catalog provenance and inheritance lineage
        #[arg(long)]
        verbose: bool,
    },
    /// Bind an existing branch or delivery target to future runs. Only humans may apply.
    Adopt {
        /// Exact issue ID
        #[arg(add = ArgValueCompleter::new(completion::issue_ids))]
        issue: String,
        /// Reference understood by the selected landing's read-only resolver
        #[arg(long, alias = "pr", conflicts_with_all = ["branch", "base"], required_unless_present = "branch")]
        target: Option<String>,
        /// Existing local branch in the issue's repository
        #[arg(long, required_unless_present = "target", requires = "base")]
        branch: Option<String>,
        /// Destination branch; must match the selected workflow's base
        #[arg(long, requires = "branch")]
        base: Option<String>,
        /// Inspect without preparing a workspace or publishing a binding
        #[arg(long)]
        dry_run: bool,
    },
    /// Discover waiting gates for an issue without probing or running handlers
    Gates {
        /// Exact issue ID
        #[arg(long, value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        issue: String,
    },
    /// Create an issue; pass the same --repo PATH and --type TYPE to `trk fields` for required answers
    Create {
        /// Trust and associate a checkout (. or PATH); omission means no repository, even inside Git
        #[arg(long, value_name = "PATH", value_hint = ValueHint::DirPath)]
        repo: Option<PathBuf>,
        /// The title (same as -t)
        #[arg(value_name = "TITLE", conflicts_with = "title")]
        title_arg: Option<String>,
        /// Issue title
        #[arg(short = 't', long)]
        title: Option<String>,
        /// Legacy description: text, @file, or @- for stdin; not a substitute for named answers
        #[arg(short = 'd', long)]
        description: Option<String>,
        /// Required named text answer (repeat for every field listed by `trk fields`)
        #[arg(long = "field", value_name = "NAME=TEXT")]
        fields: Vec<String>,
        /// P0 urgent, P1 high, P2 normal (default), P3 low
        #[arg(short = 'p', long)]
        priority: Option<String>,
        /// Optional authored difficulty: small, standard or hard (not priority)
        #[arg(long)]
        difficulty: Option<String>,
        /// Issue type (default: the selected context's filing type)
        #[arg(long = "type")]
        issue_type: Option<String>,
        /// Existing active epic; omit when none fits
        #[arg(long)]
        epic: Option<String>,
        /// Assign a configured tag (repeatable)
        #[arg(long = "tag", value_name = "NAME")]
        tags: Vec<String>,
        /// An incoming blocker; only closing as done can satisfy it (repeatable)
        #[arg(long = "blocked-by", value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        blocked_by: Vec<String>,
        /// An issue for which this one is a blocker; only done counts (repeatable)
        #[arg(long, value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        blocks: Vec<String>,
        /// Require every blocker (all) or one blocker (any) to finish as done
        #[arg(long, value_parser = ["all", "any"], default_value = "all")]
        blocker_mode: String,
        /// Use this exact canonical ID instead of allocating one
        #[arg(long, hide = true)]
        id: Option<String>,
        /// Immediately start an agent on the new issue, as with `trk run <ID>`
        #[arg(long, conflicts_with = "dry_run")]
        run: bool,
        /// Preview the issue without saving it
        #[arg(long)]
        dry_run: bool,
        /// Show detailed human output instead of a one-line receipt
        #[arg(long)]
        full: bool,
    },
    /// Change authored fields; $EDITOR with no options
    Edit {
        /// Exact issue ID
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        id: String,
        /// Trust and assign a checkout to eligible open work; omission preserves the association
        #[arg(long, value_name = "PATH", value_hint = ValueHint::DirPath, conflicts_with = "clear_repo")]
        repo: Option<PathBuf>,
        /// Detach an eligible issue from its repository
        #[arg(long)]
        clear_repo: bool,
        /// Replacement title
        #[arg(short = 't', long)]
        title: Option<String>,
        /// Description: text, @file, or @- for stdin
        #[arg(short = 'd', long)]
        description: Option<String>,
        /// Replace all named answers (repeat once per required field)
        #[arg(long = "field", value_name = "NAME=TEXT")]
        fields: Vec<String>,
        /// P0 urgent, P1 high, P2 normal, P3 low
        #[arg(short = 'p', long)]
        priority: Option<String>,
        /// Replacement difficulty: small, standard or hard (not priority)
        #[arg(long, conflicts_with = "clear_difficulty")]
        difficulty: Option<String>,
        /// Remove the issue's difficulty estimate
        #[arg(long)]
        clear_difficulty: bool,
        /// Issue type
        #[arg(long = "type")]
        issue_type: Option<String>,
        /// Existing active epic
        #[arg(long, conflicts_with = "clear_epic")]
        epic: Option<String>,
        /// Remove the issue's epic
        #[arg(long)]
        clear_epic: bool,
        /// Add a configured tag (repeatable)
        #[arg(long = "add-tag", value_name = "NAME")]
        add_tags: Vec<String>,
        /// Remove a tag, including one no longer configured (repeatable)
        #[arg(long = "remove-tag", value_name = "NAME")]
        remove_tags: Vec<String>,
        /// Remove all tags
        #[arg(long, conflicts_with_all = ["add_tags", "remove_tags"])]
        clear_tags: bool,
        /// Require every blocker (all) or one blocker (any) to finish as done
        #[arg(long, value_parser = ["all", "any"])]
        blocker_mode: Option<String>,
        /// Preview changes without saving them
        #[arg(long)]
        dry_run: bool,
        /// Show detailed human output instead of a one-line receipt
        #[arg(long)]
        full: bool,
    },
    /// Claim a ready issue: open → claimed
    Claim {
        /// Exact issue ID
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        id: String,
        /// Lease, e.g. 30m (agent claims default to the configured lease)
        #[arg(long)]
        lease: Option<String>,
        /// Working directory to record (defaults to the current worktree only in the issue's repository)
        #[arg(long)]
        worktree: Option<PathBuf>,
        /// Replace an existing claim, including your own, with a fresh claim
        #[arg(long)]
        force: bool,
        /// Show detailed human output instead of a one-line receipt
        #[arg(long)]
        full: bool,
    },
    /// Release the claim: claimed → open
    Release {
        /// Exact issue ID
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        id: String,
        /// Override another claimant (human actors only)
        #[arg(long)]
        force: bool,
        /// Note recorded with the release
        #[arg(short = 'm', long)]
        message: Option<String>,
        /// Show detailed human output instead of a one-line receipt
        #[arg(long)]
        full: bool,
    },
    /// Extend the lease
    Renew {
        /// Exact issue ID
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        id: String,
        /// New lease duration, e.g. 30m (default: configured agent lease for leased claims)
        #[arg(long)]
        lease: Option<String>,
        /// Show detailed human output instead of a one-line receipt
        #[arg(long)]
        full: bool,
    },
    /// Close an open, claimed or waiting issue
    Close {
        /// Exact issue ID
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        id: String,
        /// Close as abandoned instead of done
        #[arg(long)]
        abandoned: bool,
        /// Note recorded with the close: the outcome
        #[arg(short = 'm', long)]
        message: Option<String>,
        /// Override another claimant (human actors only)
        #[arg(long)]
        force: bool,
        /// Preview the close without saving it
        #[arg(long)]
        dry_run: bool,
        /// Show detailed human output instead of a one-line receipt
        #[arg(long)]
        full: bool,
    },
    /// End work without closing: claimed → waiting, for a named gate or human decision
    #[command(
        after_help = "Without --gate the issue waits for a human decision; manual waits never execute.\n\
        Named gates accept typed --param NAME=JSON inputs and run later through `trk queue run`.\n\
        Inspect eligible contracts with `trk gates --issue ID`. Gate policy controls scheduling,\n\
        completion evidence and whether success closes the issue or requests a wake.\n\
        [queue] max_wakes caps failure wakes (default 5; 0 disables failure waking).\n\
        Successful follow-up is one-shot and does not consume that budget. With [queue]\n\
        start_if_gone (default true), a wake can start a replacement for a confirmed-gone local session.\n\
        Unavailable routes or failed delivery cannot trigger a replacement.\n\
        On an issue that is already waiting, this replaces its accepted wait."
    )]
    Wait {
        /// Exact issue ID
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        id: String,
        /// Eligible named gate (inspect with trk gates --issue ID)
        #[arg(long)]
        gate: Option<String>,
        /// Typed gate input; repeat for each NAME=JSON value (strings need JSON quotes)
        #[arg(long = "param", value_name = "NAME=JSON", requires = "gate")]
        params: Vec<String>,
        /// Immutable UTF-8 script submission for the gate's unique script input (at most 16 KiB)
        #[arg(long, value_name = "FILE", requires = "gate")]
        script_file: Option<std::path::PathBuf>,
        /// On success, close or wake the same live session (prerequisite gates require wake)
        #[arg(long, value_parser = ["close", "wake"])]
        on_pass: Option<String>,
        /// Policy-permitted gate interval override, e.g. 2m, 1h
        #[arg(long, value_name = "DURATION")]
        every: Option<String>,
        /// What the issue is waiting for
        #[arg(short = 'r', long)]
        reason: Option<String>,
        /// Override another claimant (human actors only)
        #[arg(long)]
        force: bool,
        /// Preview the wait without saving it
        #[arg(long)]
        dry_run: bool,
        /// Show detailed human output instead of a one-line receipt
        #[arg(long)]
        full: bool,
    },
    /// Return a waiting or closed issue to open
    Reopen {
        /// Exact issue ID
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        id: String,
        /// Note recorded with the reopen
        #[arg(short = 'm', long)]
        message: Option<String>,
        /// Show detailed human output instead of a one-line receipt
        #[arg(long)]
        full: bool,
    },
    /// Continue a waiting issue with human instructions
    #[command(
        after_help = "For any wait, the original waiting agent can report a direct, unmarked human reply\n\
        from that chat with --chat-reply. This supersedes the wait without satisfying a gate,\n\
        authorizing a merge or closing the issue. `trk send` and other tracker deliveries do not qualify.\n\
        \n\
        [wait] chat_resume is deprecated: remove an explicit true; keep an explicit false\n\
        if you still require human CLI resume. Human resume targets the original session unless\n\
        --start-if-gone is set and the original is confirmed gone."
    )]
    Resume {
        /// Exact waiting issue ID to resume
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        id: String,
        /// Resume instructions or the verbatim human chat reply
        #[arg(
            required_unless_present = "message_option",
            conflicts_with = "message_option"
        )]
        message: Option<String>,
        /// Resume instructions or the verbatim human chat reply
        #[arg(
            long = "message",
            required_unless_present = "message",
            conflicts_with = "message"
        )]
        message_option: Option<String>,
        /// Report a genuine human chat reply as the original waiting agent
        #[arg(long)]
        chat_reply: bool,
        /// Human-only: authorize one further successful pass wake for this session
        #[arg(long, conflicts_with = "chat_reply")]
        allow_pass_wake: bool,
        /// Human-only: start a tracked replacement if the original session is confirmed gone
        #[arg(long, conflicts_with = "chat_reply")]
        start_if_gone: bool,
        #[arg(long, hide = true, conflicts_with = "chat_reply")]
        expect_wait_id: Option<String>,
        /// Show detailed human output instead of a one-line receipt
        #[arg(long)]
        full: bool,
    },
    /// Inspect and run the waiting queue
    Queue {
        #[command(subcommand)]
        cmd: Option<QueueCmd>,
    },
    /// Append a note (text, or - / nothing for stdin)
    Note {
        /// Exact issue ID
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        id: String,
        /// Note body; omit or pass - to read stdin
        text: Option<String>,
        /// Sequence number of the note this note amends
        #[arg(long)]
        amends: Option<i64>,
        /// Show detailed human output instead of a one-line receipt
        #[arg(long)]
        full: bool,
    },
    /// Add or remove a blocker relationship between issues
    Dep {
        #[command(subcommand)]
        cmd: DepCmd,
    },
    /// Manage explicitly curated issue groupings
    Epic {
        #[command(subcommand)]
        cmd: EpicCmd,
    },
    /// Attach a web address to an issue (a pull request, a preview); the dashboard opens it
    Link {
        /// Exact issue ID
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        id: String,
        /// Web address to attach
        url: String,
        /// Short display text, e.g. "PR #12"; again with the same URL to change it
        #[arg(short, long)]
        label: Option<String>,
        /// Show detailed human output instead of a one-line receipt
        #[arg(long)]
        full: bool,
    },
    /// Remove a link from an issue
    Unlink {
        /// Exact issue ID
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        id: String,
        /// Web address to remove
        url: String,
        /// Show detailed human output instead of a one-line receipt
        #[arg(long)]
        full: bool,
    },
    /// Timeline of one issue, or all events including epic changes
    Log {
        /// Exact issue ID (omit for all events)
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        id: Option<String>,
    },
    /// Start an agent session; defaults to the first ready issue
    Run {
        /// Exact issue ID (default: first ready issue)
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        id: Option<String>,
        /// One-time note appended to this issue's initial prompt
        #[arg(requires = "id")]
        note: Option<String>,
        /// Query expression or @saved-view to narrow ready issues
        #[arg(long, conflicts_with = "id")]
        query: Option<String>,
        /// Maximum ready sessions to start once (default: 1; not a concurrency cap)
        #[arg(long, conflicts_with = "id")]
        limit: Option<usize>,
        /// Agent resource reference to use instead of the issue type's routed agent
        #[arg(long)]
        agent: Option<String>,
        /// Harness adapter reference to use instead of the compute profile's harness
        #[arg(long)]
        harness: Option<String>,
        /// Override the compute profile's model for this run
        #[arg(long)]
        model: Option<String>,
        /// Run the harness in this terminal
        #[arg(long)]
        foreground: bool,
        /// Claim and write files without starting; return a preparation receipt
        #[arg(long)]
        print: bool,
        /// Preview a launch receipt without claiming or writing anything
        #[arg(long)]
        dry_run: bool,
        /// Include the full redacted launch plan instead of a compact receipt
        #[arg(long)]
        full: bool,
    },
    /// Inspect installation or repository workers; manage ongoing admissions or one-off ticks
    Worker {
        /// Select workers defined by this checkout, not the installation
        #[arg(long, global = true, value_name = "PATH", value_hint = ValueHint::DirPath)]
        repo: Option<PathBuf>,
        #[command(subcommand)]
        cmd: WorkerCmd,
    },
    /// Active and waiting agent sessions with state, terminal and lease
    Sessions,
    /// Durable managed run history, including ended and offline attempts
    Runs {
        /// Exact issue ID
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        id: String,
    },
    /// Serve the authenticated local API and live updates for this installation
    Server {
        #[command(subcommand)]
        cmd: ServerCmd,
    },
    /// Open the live web dashboard for this installation
    #[command(
        visible_alias = "dash",
        after_help = "Paste the one-use code in the browser. Local starts on demand; stop with trk server stop.\n\
        Local startup resumes enabled workers and queue gates, including automatic merges.\n\
        Use --no-open to print the URL without launching a browser.\n\
        --tailscale pairs trusted devices with the same access as local. Repeat it to pair another device.\n\
        WARNING: With [user] email configured, pairing can authorize code execution on this host.\n\
        Without it, pairing is read-only. Restrict tailnet access to trusted devices on TCP 8444.\n\
        With --json or redirected stdout (unless --no-open or --tailscale), print a snapshot instead.\n\
        With --json --wait-change ETAG, waits for changed content (empty ETAG returns immediately)."
    )]
    Dashboard {
        /// Filter issues to this checkout; omission shows all repositories and unassociated work
        #[arg(long, value_name = "PATH", value_hint = ValueHint::DirPath)]
        repo: Option<PathBuf>,
        /// Share the full dashboard over private HTTPS via Tailscale Serve (port 8444)
        #[arg(long, conflicts_with_all = ["json", "revive_queue"])]
        tailscale: bool,
        /// Print the URL without opening a browser; show the code on a terminal only
        #[arg(long, conflicts_with = "json")]
        no_open: bool,
        /// Retry an enabled, down queue (human only; local startup already resumes it)
        #[arg(long)]
        revive_queue: bool,
        /// Wait until the snapshot differs from this token (requires --json)
        #[arg(long, value_name = "ETAG")]
        wait_change: Option<String>,
        /// Maximum wait (default: 240s, capped at 300s; requires --wait-change)
        #[arg(long, value_name = "DURATION")]
        timeout: Option<String>,
    },
    /// Attach to the session's terminal
    Attach {
        /// Exact issue ID
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        id: String,
        /// Inspect a specific immutable managed run, including historical attempts
        #[arg(long, value_name = "RUN_ID")]
        run: Option<String>,
    },
    /// Deliver instructions without restoring a claim through the recorded terminal
    Send {
        /// Exact issue ID
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        id: String,
        /// Text to deliver to the session
        text: String,
    },
    /// Release claims whose session has ended, with a note
    Reap,
    /// Remove safe leftovers of closed issues (done by default)
    Gc {
        /// Issues to inspect (default: all closed issues)
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        ids: Vec<String>,
        /// Report what would be removed without changing anything
        #[arg(long)]
        dry_run: bool,
        /// Also clean up issues closed as abandoned
        #[arg(long)]
        abandoned: bool,
        /// Keep issues closed more recently than this duration, e.g. 1d
        #[arg(long, value_name = "DURATION")]
        older_than: Option<String>,
        /// Recover unnamed historical hc sessions (requires explicit issue IDs and verified provenance)
        #[arg(long, requires = "ids")]
        legacy_hc: bool,
    },
    /// Internal session process supervisor
    #[command(hide = true)]
    Session {
        #[command(subcommand)]
        cmd: SessionCmd,
    },
    /// Inspect agent definitions
    Agent {
        /// Inspect this checkout's catalog instead of the user catalog
        #[arg(long, global = true, value_name = "PATH", value_hint = ValueHint::DirPath)]
        repo: Option<PathBuf>,
        #[command(subcommand)]
        cmd: AgentCmd,
    },
    /// Inspect tags in the user catalog without applying their instructions
    Tag {
        #[command(subcommand)]
        cmd: TagCmd,
    },
    /// Resolved actor, installation and effective catalog
    Whoami {
        /// Select a checkout explicitly; omission reports the user context even inside Git
        #[arg(long, value_name = "PATH", value_hint = ValueHint::DirPath)]
        repo: Option<PathBuf>,
        /// Report identity only, without catalog or queue diagnostics
        #[arg(long)]
        compact: bool,
    },
    /// Consistent copy via VACUUM INTO
    Backup {
        /// Destination database file (must not exist)
        path: PathBuf,
    },
}

#[derive(Subcommand)]
enum ServerCmd {
    /// Private request-scoped owner for a stopped home.
    #[command(hide = true)]
    Request,
    /// Run in the foreground and resume enabled workers and queue gates, including merges
    Run,
    /// Start or reuse the local server; resume enabled workers and queue gates, including merges
    Start,
    /// Drain the local server without disabling automation or ending sessions
    #[command(
        after_help = "While draining, new requests and automatic work are refused. There is no automatic escalation. Use trk server stop --force from another terminal to interrupt server-owned gate checks. A later read or dashboard can restart enabled automation."
    )]
    Stop {
        /// Interrupt server-owned gate checks instead of waiting for their outcomes
        #[arg(long)]
        force: bool,
    },
    /// Inspect availability and automation without starting anything
    Status,
    /// Show recent private lifecycle events, even while stopped
    Logs,
}

#[derive(Subcommand)]
enum RepoCmd {
    /// List recorded checkouts, including missing ones
    List,
    /// Update the recorded path after physically moving a checkout
    Move {
        /// Previously recorded primary checkout path
        old_path: PathBuf,
        /// New location of the same checkout
        new_path: PathBuf,
    },
}

#[derive(Subcommand)]
enum ImportCmd {
    /// Inspect explicit project trackers without changing either installation
    Plan {
        /// Project roots, .trk directories or trk.db files (no recursive discovery)
        #[arg(required = true, value_name = "SOURCE")]
        sources: Vec<PathBuf>,
        /// New private review directory outside the trackers
        #[arg(long, value_name = "DIR")]
        output: PathBuf,
        /// Also archive this compatible old executable (repeat for distinct versions)
        #[arg(long, value_name = "FILE")]
        legacy_binary: Vec<PathBuf>,
        /// Review exact terminal legacy publication failures (not a skip flag)
        #[arg(long, value_name = "FILE")]
        publication_review: Option<PathBuf>,
    },
    /// Archive reviewed inputs and build an isolated candidate
    Apply { plan: PathBuf },
    /// Compare the candidate and all inputs with the reviewed plan
    Verify { plan: PathBuf },
    /// Retire source databases and switch to a verified candidate (human only)
    Activate { plan: PathBuf },
    /// Restore an interrupted or unwritten cutover; freeze on new writes (human only)
    Rollback { plan: PathBuf },
    /// Keep the frozen installation instead of discarding new writes (human only)
    Keep { plan: PathBuf },
    /// Translate an exact old issue ID without opening the source tracker
    Lookup {
        #[arg(value_name = "OLD_ID", allow_hyphen_values = true)]
        old_id: String,
        /// Exact source token from the import report (required when ambiguous)
        #[arg(long, value_name = "TOKEN")]
        source: Option<String>,
    },
}

#[derive(Subcommand)]
enum QueueCmd {
    /// List manual and named-gate waits and runner status (the default)
    List,
    /// Show the whole check schedule without acquiring the queue or running anything
    Schedule,
    /// Inspect held keys, capacity, blocked gates and recovery without changing the queue
    Locks,
    /// Enable checks on every local server start, including automatic merges (human only)
    Start {
        /// Maximum idle interval and cleanup cadence
        #[arg(long, default_value = "30s")]
        pause: String,
        /// Skip automatic closed-issue cleanup
        #[arg(long)]
        no_gc: bool,
    },
    /// Disable automatic checks and wait for active gates to finish (human only)
    Stop {
        /// Interrupt local checks instead of waiting for them to finish
        #[arg(long)]
        force: bool,
    },
    /// Inspect enablement, runner, capacity, operations, log and last failure
    Status,
    /// Print the runner log, optionally following new output
    Log {
        #[arg(short = 'f', long)]
        follow: bool,
        #[arg(short = 'n', long, default_value_t = 20)]
        lines: usize,
    },
    /// Observe due named gates within the installation's concurrency limits
    Run {
        /// Observe this issue's named gate, respecting its replay policy
        #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        id: Option<String>,
        /// Observe every named gate, respecting each gate's replay policy
        #[arg(long)]
        all: bool,
        /// Keep running (human only); PAUSE bounds idle sleep and cleanup cadence (default 30s)
        #[arg(long, value_name = "PAUSE", num_args = 0..=1, default_missing_value = "")]
        watch: Option<String>,
        /// Show what would run and be cleaned up, without changing anything
        #[arg(long)]
        dry_run: bool,
        /// Skip automatic closed-issue cleanup for this run or watch loop
        #[arg(long)]
        no_gc: bool,
    },
    /// Human-only recovery after verifying that old gate processes have stopped
    Unlock,
}

#[derive(Subcommand)]
enum TagCmd {
    /// List user tag names and literal descriptions in name order
    List,
}

#[derive(Subcommand)]
enum EpicCmd {
    /// Explicitly create an epic (any actor)
    Create {
        /// Unique name for the new epic
        name: String,
        /// Description: text, @file, or @- for stdin
        #[arg(short = 'd', long)]
        description: Option<String>,
    },
    /// Replace an existing epic's description without changing its name or members
    Edit {
        /// Existing epic name
        name: String,
        /// Description: text, @file, or @- for stdin
        #[arg(short = 'd', long)]
        description: String,
    },
    /// List active epics with descriptions and matching issue counts
    List {
        /// Include archived epics
        #[arg(long)]
        all: bool,
        /// Count only members associated with this checkout
        #[arg(long, value_name = "PATH", value_hint = ValueHint::DirPath)]
        repo: Option<PathBuf>,
        /// Restrict members by query or @saved-view, e.g. repo=none
        query: Vec<String>,
    },
    /// Rename an epic and cascade existing issue references
    Rename {
        /// Current epic name
        old: String,
        /// Replacement epic name
        new: String,
    },
    /// Retain existing members but reject new assignments
    Archive {
        /// Epic name to archive
        name: String,
    },
}

#[derive(Subcommand)]
enum DepCmd {
    /// Add a blocker; only closing as done counts toward the blocked issue's blocker mode
    Add(DepArgs),
    /// Remove a blocker relationship between two issues
    Remove(DepArgs),
}

#[derive(Args)]
#[group(skip)]
#[command(group(clap::ArgGroup::new("direction").required(true).args(["blocks", "blocked_by"])))]
struct DepArgs {
    /// Exact issue ID at this end of the relationship
    #[arg(value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
    id: String,
    /// Issue blocked by this issue
    #[arg(long, value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
    blocks: Option<String>,
    /// Issue blocking this issue
    #[arg(long, value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
    blocked_by: Option<String>,
    /// Show detailed human output instead of a one-line receipt
    #[arg(long)]
    full: bool,
}

impl DepArgs {
    fn endpoints(self) -> trk_core::Result<(String, String)> {
        match (self.blocks, self.blocked_by) {
            (Some(dependent), None) => Ok((self.id, dependent)),
            (None, Some(prerequisite)) => Ok((prerequisite, self.id)),
            _ => Err(trk_core::error::bad_args(
                "specify exactly one of --blocks or --blocked-by",
            )),
        }
    }
}

#[derive(Subcommand)]
enum WorkerCmd {
    /// Inspect all configured workers and retained ownership alongside waiting checks
    List,
    /// Enable named workers and start or reuse the local server (human only)
    Start {
        #[arg(required = true, num_args = 1..)]
        names: Vec<String>,
        /// Define one worker; requires --slots
        #[arg(long, requires = "slots")]
        query: Option<String>,
        /// Positive concurrent execution capacity; requires --query
        #[arg(long, requires = "query")]
        slots: Option<std::num::NonZeroUsize>,
    },
    /// Disable new admissions without stopping sessions or waiting checks (human only)
    Stop {
        /// Worker names; cannot be combined with --all
        #[arg(required_unless_present = "all", num_args = 1.., conflicts_with = "all")]
        names: Vec<String>,
        /// Include removed definitions; disable all workers or just the selected --repo
        #[arg(long)]
        all: bool,
    },
    /// Inspect worker intent, capacity, server coordinator and retry diagnostics
    Status { name: String },
    /// Inspect Rex routing and the active fixed binding without contacting Rex
    Destination {
        name: String,
        /// Bind a fixed worker to the invoking Rex pane's session (human only)
        #[arg(long)]
        rebind: bool,
    },
    /// Forget disabled, unconfigured worker diagnostics; retain all run history and resources
    Forget { name: String },
    /// Internal single supervised admission
    #[command(hide = true)]
    Admit {
        name: String,
        #[arg(long)]
        resumption: Option<i64>,
    },
    /// Fill this worker's free slots once; never enables ongoing admissions or waiting checks
    Tick {
        /// Name from [workers.NAME] in the selected config.toml
        name: String,
        /// Preview selection and durable occupancy without changing anything
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum SessionCmd {
    Supervise {
        #[arg(long)]
        issue: String,
        #[arg(long)]
        actor: String,
        #[arg(required = true, last = true)]
        argv: Vec<String>,
    },
}

#[derive(Subcommand)]
enum AgentCmd {
    /// List prospective launch plans per active issue type, not all exported agents
    List,
    /// Preview a launch plan, including rendered instructions and briefing
    Preview {
        /// Agent resource reference to preview (e.g. std.agents.implementer)
        agent: String,
        /// Render for this issue instead of a sample
        #[arg(long, value_name = "ID", add = ArgValueCompleter::new(completion::issue_ids))]
        issue: Option<String>,
    },
    /// Check declared exports and active type plans, templates and harness adapters
    Check,
}

fn main() {
    // Restore the exec handoff before any threads or environment readers start.
    let completed = check::resume().unwrap_or_else(|e| {
        eprintln!("trk: cannot resume queue runner after restart: {e}");
        std::process::exit(1);
    });
    CompleteEnv::with_factory(Cli::command).complete();
    let cli = Cli::parse();
    let g = cli.global.clone();
    let format = if g.json {
        Format::Json
    } else {
        match g.format.as_deref() {
            Some("json") => Format::Json,
            Some("jsonl") => Format::Jsonl,
            Some(_) => Format::Pretty,
            None => {
                if std::io::stdout().is_terminal()
                    || matches!(
                        cli.cmd,
                        Cmd::Dashboard { no_open: true, .. }
                            | Cmd::Dashboard {
                                tailscale: true,
                                ..
                            }
                    )
                {
                    Format::Pretty
                } else {
                    Format::Json
                }
            }
        }
    };
    let color = format == Format::Pretty
        && !g.no_color
        && std::env::var_os("NO_COLOR").is_none()
        && std::io::stdout().is_terminal();
    let r = Renderer { format, color };
    if g.dir.is_some() || std::env::var_os("TRK_DIR").is_some() {
        let error = trk_core::error::bad_args("TRK_DIR and --dir selected project trackers and are no longer supported")
            .with_hint("Remove --dir and unset TRK_DIR outside legacy sessions. Select a user installation with TRK_HOME (default ~/.trk); migrate project databases offline, never point TRK_HOME at them.");
        r.error(&error);
        std::process::exit(error.exit_code());
    }
    if let Err(error) = fixture_lifetime::join() {
        r.error(&error.into());
        std::process::exit(1);
    }
    let _maintenance = commands::import::guard(&cli.cmd).unwrap_or_else(|error| {
        r.error(&error);
        std::process::exit(error.exit_code());
    });
    if matches!(
        cli.cmd,
        Cmd::Server {
            cmd: ServerCmd::Request
        }
    ) {
        server::serve_request();
        return;
    }
    // Graph output is always raw SVG, independent of global JSON/TTY defaults.
    // Its diagnostics must never contaminate stdout or a redirected image.
    if let Cmd::Graph(args) = cli.cmd {
        if let Err(error) = graph::run(&g, args) {
            eprintln!("{}", error.to_json());
            std::process::exit(error.exit_code());
        }
        return;
    }
    if let Cmd::Session {
        cmd: SessionCmd::Supervise { issue, actor, argv },
    } = &cli.cmd
    {
        let code = match session::supervise(&g, issue, actor, argv) {
            Ok(code) => code,
            Err(error) => {
                r.error(&error);
                error.exit_code()
            }
        };
        std::process::exit(code);
    }
    let streaming = matches!(
        &cli.cmd,
        Cmd::Queue {
            cmd: Some(QueueCmd::Log { .. })
        } | Cmd::Server {
            cmd: ServerCmd::Run
        }
    );
    let result = server::terminal::take(&r)
        .unwrap_or_else(|| commands::dispatch(&g, cli.cmd, &completed, &r));
    match result {
        Ok(out) if !streaming => r.emit(out),
        Ok(_) => {}
        Err(e) => {
            r.error(&e);
            std::process::exit(e.exit_code());
        }
    }
}
