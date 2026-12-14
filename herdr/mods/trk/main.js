// trk dashboard for Herdr: the user's issues across all repositories, what needs
// you, live sessions and waiting gates. The data is `trk dashboard --json`
// (the snapshot the terminal dashboard draws); every action runs `trk` itself.
//
// Props: { folder?: string, home?: string, select?: string, focus?: "agent", fixedTab?: boolean, sort?: string, group?: "epic", view?: "issues" | "queue" }
//   folder  local directory offered for explicit checkout filing.
//   home  local tracker installation selected by `trk herdr open`.
//   select  the issue to start on, with its detail open.
//   focus   "agent": selecting an issue shows its session in an agent block.
//   sort  priority (default), updated, created or type; "-" reverses the natural direction.
//   group  "epic": bucket issues by epic inside each state group; flat by default.
//   view  "queue": start on Automation (workers and waiting checks); issues by default.
//   fixedTab  layout-owned dashboard; machine and checkout choice come from trk-tabs.

import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, h_resizable, resizable_panel, InputState, Input, TextView, Tabs, Tab } from "gpui-base";
import {
  exec, spaces, panes, agents, terminals, theme, settings, props, run, notify, checking,
  shared, setShared, setBadge, setAgentOrder, nextCommand, window,
} from "herdr";

/** The envelope version of `trk --json` this mod was written against. */
const SCHEMA = 12;
const GROUPS = [
  { id: "attention", label: "Needs you", color: "blocked" },
  { id: "running", label: "In flight", color: "working" },
  { id: "waiting", label: "Waiting", color: "done" },
  { id: "ready", label: "Ready", color: "foreground" },
  { id: "blocked", label: "Blocked", color: "muted" },
];
const PRIORITIES = ["P0", "P1", "P2", "P3"];
const SORT_KEYS = {
  priority: { label: "Priority", value: (i) => i.priority, desc: false },
  updated: { label: "Updated", value: (i) => Date.parse(i.updated_at), desc: true },
  created: { label: "Created", value: (i) => Date.parse(i.created_at), desc: false },
  type: { label: "Type", value: (i) => i.type, desc: false },
};
const SORT_ORDER = Object.keys(SORT_KEYS);

function initialSort(value) {
  if (typeof value === "string") {
    const reverse = value.startsWith("-");
    const key = reverse ? value.slice(1) : value;
    if (Object.hasOwn(SORT_KEYS, key)) return { key, desc: reverse !== SORT_KEYS[key].desc };
  }
  return { key: "priority", desc: false };
}

const compare = (a, b) => a < b ? -1 : a > b ? 1 : 0;

function checkNeedsAttention(check) {
  return check.result === "failed"
    || (check.result === "woken" && (check.timed_out || check.exit !== 0))
    || Boolean(check.wake && !["not_requested", "delivered", "stale"].includes(check.wake.status));
}

function issueComparator({ key, desc }) {
  const { value } = SORT_KEYS[key];
  return (a, b) => (desc ? -1 : 1) * compare(value(a), value(b))
    || compare(a.priority, b.priority)
    || compare(Date.parse(a.created_at), Date.parse(b.created_at))
    || compare(a.id, b.id);
}

/** Members already use the full row sort; bucket ranks use only the selected key. */
function epicBuckets(members, { key, desc }) {
  if (!members.some((i) => i.epic)) return [{ members }];
  const byEpic = new Map();
  for (const issue of members) {
    const epic = issue.epic ?? null;
    if (!byEpic.has(epic)) byEpic.set(epic, { epic, members: [] });
    byEpic.get(epic).members.push(issue);
  }
  const { value } = SORT_KEYS[key];
  return [...byEpic.values()].sort((a, b) => {
    if (a.epic === null) return 1;
    if (b.epic === null) return -1;
    return (desc ? -1 : 1) * compare(value(a.members[0]), value(b.members[0]))
      || compare(a.epic, b.epic);
  });
}

const TYPE_TONES = new Map([
  ["change", "working"], ["code-change", "working"], ["bug", "blocked"],
  ["research", "done"], ["ops", "accent"],
]);
const CUSTOM_TYPE_TONES = ["working", "blocked", "done", "accent", "ansi5", "ansi6"];
const PROMPTS = {
  create: { label: "New issue", placeholder: "Title", submit: "Create" },
  edit: { label: "Edit issue tags", submit: "Save tags" },
  filter: { label: "Filter issues", placeholder: "Issue ID or title", submit: "Filter" },
  note: { label: "Note", placeholder: "What happened", submit: "Add note" },
  send: { label: "Type into the session", placeholder: "Text for the session's terminal", submit: "Send" },
  resume: { label: "Resume the waiting session", placeholder: "Authorization and instructions (required)", submit: "Resume" },
  close: { label: "Close", placeholder: "Outcome (optional)", submit: "Done" },
};
const REFRESH_MS = 10000;
const FOLLOW_MS = 300;
const RETRY_MS = 2000;
const MAX_RETRY_MS = 60000;
const WIDE = 720;
const EPIC_ROW_INDENT = 12;

const emptyFilters = () => ({ repository: null, epic: null, tag: null, text: "" });
const samePanel = (a, b) => a && b && a.on === b.on && a.space === b.space && a.epoch === b.epoch;
const repositoryName = (repo) => repo.label || repo.primary_root.split("/").filter(Boolean).pop() || repo.primary_root;
const repositoryPath = (repo) => repo ? `${repositoryName(repo)} · ${repo.primary_root}` : "No repository";

// Attention already announced per installation, shared by every copy of the mod.
const announced = new Map();

function ago(iso, now) {
  const ms = now - Date.parse(iso);
  if (!Number.isFinite(ms)) return "";
  const m = Math.floor(Math.abs(ms) / 60000);
  const text = m < 1 ? "<1m" : m < 60 ? `${m}m` : m < 1440 ? `${Math.floor(m / 60)}h` : `${Math.floor(m / 1440)}d`;
  return ms < 0 ? `in ${text}` : text;
}

function countdown(iso, now) {
  const ms = Date.parse(iso) - now;
  return Number.isFinite(ms) ? `in ${Math.max(0, Math.ceil(ms / 1000))}s` : null;
}

// Only named gates execute; manual waits never have a schedule.
const hasCheck = (waiting) => waiting?.kind === "gated";
const waitLabel = (waiting) => hasCheck(waiting) ? `gated wait · ${waiting.gate}` : "manual wait";

// Only the recorded launcher's probe establishes presence, never local UI visibility.
function terminalPresence(session) {
  const alive = session?.diagnostics && Object.hasOwn(session.diagnostics, "terminal_presence")
    ? session.diagnostics.terminal_presence : session?.alive;
  return alive === true ? "present" : alive === false ? "absent" : "unknown";
}

function gateSchedule(waiting, runner, now) {
  if (!hasCheck(waiting)) return "decision";
  const phase = waiting.phase ?? (runner ? "scheduled" : "stalled");
  const eta = countdown(waiting.eta_at, now);
  let text;
  if (phase === "running") {
    const elapsed = Math.max(0, Math.floor((now - Date.parse(waiting.started_at)) / 1000));
    text = `running${Number.isFinite(elapsed) ? ` ${elapsed}s` : ""}${runner?.timeout_seconds != null ? ` / ${runner.timeout_seconds}s` : ""}`;
  } else if (phase === "queued") {
    text = `queued${waiting.queue_position != null ? ` #${waiting.queue_position}` : ""} · ${eta ? `ETA ${eta}` : "ETA unavailable"}`;
  } else if (phase === "scheduled") {
    const due = eta ?? countdown(waiting.next_run_at ?? waiting.schedule?.next_check_at, now);
    text = `scheduled${due ? ` ${due}` : ""}`;
  } else {
    text = "stalled";
  }
  return runner ? text : `${text} · no runner`;
}

// What a link shows: its label, else its address without the scheme.
export const linkText = (link) => link.label || link.url.replace(/^https?:\/\//, "");

// "human:ada@example.com" is ada; "agent:omp:<uuid>" is omp.
const short = (actor) => (actor ?? "").replace(/^human:([^@]+).*$/, "$1").replace(/^agent:([^:]+):.*$/, "$1");

function eventText(e) {
  const p = e.payload ?? {};
  switch (e.op) {
    case "create": return "created";
    case "claim": return "claimed";
    case "release":
      switch (p.reason) {
        case "waiting": return "claim ended, waiting";
        case "closed": return "claim ended (closed)";
        case "expired": return "lease expired, open again";
        case "stolen": return "claim taken over";
        default:
          if (p.reaped === true) return typeof p.worker_attempt === "string"
            ? "reservation cancelled before launch, open again"
            : "session ended, open again";
          return "released, open again";
      }
    case "wait": return "started waiting";
    case "close": return `closed ${p.reason ?? ""}`.trim();
    case "reopen": return "reopened";
    case "note": return (p.body ?? "note").split("\n")[0];
    case "edit": return "edited";
    case "set": {
      const link = p.changes?.link;
      if (link) return link.to ? `linked ${link.to}` : `unlinked ${link.from ?? ""}`.trim();
      return `changed ${Object.keys(p.changes ?? {}).join(", ")}`.trim();
    }
    case "dep_add": return p.blocker === e.issue_id ? `now blocks ${p.blocked}` : `now blocked by ${p.blocker}`;
    case "dep_rm": return p.blocker === e.issue_id ? `no longer blocks ${p.blocked}` : `no longer blocked by ${p.blocker}`;
    default: return e.op.replace(/_/g, " ");
  }
}

export default class Trk extends View {
  init(_props, cx) {
    this.data = null;
    this.error = null;
    this.detail = null;
    this.selected = null;
    this.trail = null;
    this.detailRequest = 0;
    this.open = false;
    this.folded = new Set(["blocked"]);
    this.foldedEpics = new Set();
    this.sort = initialSort(props()?.sort);
    this.group = props()?.group === "epic" ? "epic" : null;
    this.view = props()?.view === "queue" ? "queue" : "issues";
    this.failedOnly = false;
    this.workerSelected = null;
    this.workerSlot = 0;
    this.workerPreview = null;
    this.expandedChecks = new Set();
    this.busy = null;
    this.status = null;
    this.confirm = null;
    this.prompt = null;
    this.filters = emptyFilters();
    this.filterMenu = null;
    this.size = null;
    this.listWidth = null;
    this.context = null;
    this.want = null;
    this.loading = false;
    this.polling = false;
    this.countSource = `${Date.now()}-${Math.random()}`;
    this.countMachines = new Set();
    this.handle = cx.focus_handle();
    this.legacyTerminals = new Set();
    this.input = InputState.new({ placeholder: "" });
    this.input.on("submit", (_e, cx) => this.submit(cx));
    if (checking()) return;
    this.want = this.location();
    this.follow(cx);
    cx.timer.every(1000, (cx) => {
      if (this.data?.queue_runner || this.data?.queue?.last_failure?.next_retry_at ||
          this.data?.issues.some((i) => hasCheck(i.waiting))) cx.notify();
    });
    // render() only notes where the shown space is: work started from render's cx stalls.
    cx.timer.every(FOLLOW_MS, (cx) => this.follow(cx));
    cx.spawn(async (cx) => {
      for (;;) {
        const command = await nextCommand();
        if (command === "focus") this.takeFocus();
        else if (command === "new") this.ask({ kind: "create" });
        else if (command === "refresh") this.load(cx);
        cx.notify();
      }
    });
  }

  async close() {
    this.closed = true;
    this.clearCounts(this.countMachines);
    this.context = null;
  }

  // ---------------------------------------------------------------- data

  /** The given folder, else the shown space's first live terminal (as in Herdr's panels). */
  location() {
    if (props()?.fixedTab) {
      const pin = shared("trk-tabs.project");
      const space = spaces().find((s) => s.active);
      return pin && pin.space === space?.id
        ? { ...pin, fixed: true }
        : { cwd: null, on: null, space: space?.id ?? null, fixed: true };
    }
    const space = spaces().find((s) => s.active);
    const folder = props()?.folder;
    if (folder) return { cwd: folder, on: space?.machine ?? null, space: space?.id ?? null };
    // Mod tabs have no cwd; space.folder is only where the space was created.
    // Tab order keeps the checkout offered by New independent of keyboard focus.
    const all = panes();
    const on = space?.machine ?? null;
    for (const tab of space?.tabs ?? []) {
      const pane = all.find((p) => p.tab === tab.id && p.terminal && p.cwd);
      if (pane) return { cwd: pane.cwd, on, space: space?.id ?? null };
    }
    return { cwd: space?.folder || null, on, space: space?.id ?? null };
  }

  async trk(args, timeout = 30000) {
    const { on, space } = this.context ?? this.location();
    const pin = props()?.fixedTab ? this.location() : null;
    if (pin && (!pin.epoch || !samePanel(pin, this.context))) throw new Error("This dashboard is no longer selected.");
    let r;
    try {
      const argv = ["--json", ...args];
      // The space is an origin hint only. trk selects the workspace from the
      // issue; even a deleted terminal cwd must not prevent opening or running it.
      const launch = args[0] === "run" || (args[0] === "create" && args.includes("--run"));
      const env = [];
      if (!on && props()?.home) env.push(`TRK_HOME=${props().home}`);
      if (launch && space) env.push(`TRK_HERDR_SPACE=${space}`);
      r = env.length ? await exec("env", [...env, "trk", ...argv], { on, timeout })
        : await exec("trk", argv, { on, timeout });
    } catch (e) {
      throw new Error(`cannot run trk: ${e?.message ?? e}`);
    }
    let out = null;
    try { out = JSON.parse(r.stdout); } catch { /* not JSON: reported below */ }
    if (out?.ok && r.code === 0) return out;
    const err = out?.error;
    const message = (typeof err === "string" ? err : err?.message) || r.stderr.trim() || r.stdout.trim() || `trk exited ${r.code}`;
    throw new Error(err?.hint ? `${message}\n${err.hint}` : message);
  }

  takeFocus() {
    const loc = this.location();
    if (loc.fixed && !loc.epoch) return;
    this.handle.focus();
    if (loc.fixed) this.focusEpoch = loc.epoch;
  }

  /** Only an active fixed tab may read its machine's tracker. */
  follow(cx) {
    const loc = props()?.fixedTab ? this.location() : this.want;
    // Keyboard focus can belong to a prompt, overlay or another layout block.
    // Only a new dashboard selection takes it; blur never changes tab selection.
    if (loc?.fixed && loc.epoch && this.focusEpoch !== loc.epoch) this.takeFocus();
    if (this.closed) return;
    if (loc?.fixed && !loc.epoch) {
      this.context = null;
      return;
    }
    if (samePanel(loc, this.context)) {
      // Changing directory only changes the next checkout choice. Keep the
      // outstanding poll, active issue and any explicitly chosen path.
      if (this.context.cwd !== loc.cwd) {
        this.context.cwd = loc.cwd;
        cx.notify();
      }
    } else if (loc) {
      if (this.context?.on !== loc.on) {
        this.data = null;
        this.detail = null;
      }
      this.context = {
        ...loc, dir: null,
        etag: "", revision: 0, nextPoll: 0, backoff: RETRY_MS, fallback: false,
      };
      this.load(cx, true);
    }
    this.poll(cx);
  }

  /** A folder change never selects another tracker or clears the user's filters. */
  enter(dir) {
    const tracker = JSON.stringify([this.context?.on ?? null, dir]);
    if (this.tracker === tracker) return;
    this.tracker = tracker;
    this.detail = null;
    this.selected = dir ? props()?.select ?? null : null;
    this.trail = this.selected ? [] : null;
    this.open = Boolean(this.selected);
    this.prompt = null; this.confirm = null; this.status = null;
    this.filters = emptyFilters();
    this.filterMenu = null;
    this.expandedChecks.clear();
    this.workerSelected = null;
    this.workerSlot = 0;
    this.workerPreview = null;
  }

  load(cx, restart = false) {
    const context = this.context;
    if (!context || (this.loading && !restart)) return;
    this.loading = true;
    // An explicit load supersedes any pending poll, including its error.
    context.revision = (context.revision ?? 0) + 1;
    const revision = context.revision;
    cx.spawn(async (cx) => {
      try {
        await this.readDashboard(cx, context, revision, ["dashboard"]);
      } catch (e) {
        if (this.context === context && context.revision === revision) this.loadError(e);
      } finally {
        if (this.context === context && context.revision === revision) { this.loading = false; cx.notify(); }
        this.poll(cx);
      }
    });
  }

  /** Plain loads and polls maintain exactly the same dashboard/detail state. */
  async readDashboard(cx, context, revision, args, timeout) {
    const [out, who] = await Promise.all([this.trk(args, timeout), context.dir ? null : this.trk(["whoami"])]);
    if (this.context !== context || context.revision !== revision) return;
    const incompatible = out.schema_version !== SCHEMA ? out : who && who.schema_version !== SCHEMA ? who : null;
    if (incompatible) {
      throw new Error(`This mod reads trk's JSON version ${SCHEMA}; the installed trk writes ${incompatible.schema_version}. Run \`trk herdr install\` to refresh the mod.`);
    }
    if (who) context.dir = who.data.home;
    this.enter(context.dir);
    context.etag = out.data.etag ?? "";
    this.data = out.data;
    const runs = new Set((this.data.condition_runs ?? []).map((r) => r.seq));
    this.expandedChecks = new Set([...this.expandedChecks].filter((seq) => runs.has(seq)));
    this.error = null;
    this.readSessions();
    this.publishCounts();
    this.announce();
    this.migrateQueue(context);
    if (this.view === "issues" && !this.trail && this.selected && !this.data.issues.some((i) => i.id === this.selected)) {
      this.selected = null;
      this.detail = null;
      this.open = false;
    }
    if (this.selected && this.open) {
      cx.notify();
      await this.loadDetail(context);
    }
  }

  loadError(e) {
    this.clearCounts([JSON.stringify(this.context?.on ?? null)]);
    this.enter(null);
    this.error = e.message;
    this.data = null;
  }

  /** One outstanding poll per copy, even while an abandoned context finishes. */
  poll(cx) {
    const context = this.context;
    if (checking() || this.closed || !context || this.polling || this.loading || !window()?.visible) return;
    if (Date.now() < context.nextPoll) return;
    if (context.fallback) {
      context.nextPoll = Date.now() + REFRESH_MS;
      this.load(cx);
      return;
    }
    this.polling = true;
    const revision = context.revision;
    cx.spawn(async (cx) => {
      try {
        await this.readDashboard(cx, context, revision,
          ["dashboard", "--wait-change", context.etag ?? "", "--timeout", "240s"], 300000);
        if (this.context === context && context.revision === revision) {
          context.backoff = RETRY_MS;
          context.nextPoll = 0;
        }
      } catch (e) {
        if (this.context === context && context.revision === revision) {
          if (/(?:unexpected|unknown|unrecognized) (?:argument|option|flag)[^\n]*['"`]?--wait-change/i.test(e.message)) {
            context.fallback = true;
            context.nextPoll = Date.now() + REFRESH_MS;
          } else {
            context.nextPoll = Date.now() + context.backoff;
            context.backoff = Math.min(context.backoff * 2, MAX_RETRY_MS);
          }
          this.loadError(e);
        }
      } finally {
        this.polling = false;
        cx.notify();
        this.poll(cx);
      }
    });
  }

  /** Retire old panel-owned terminals without enabling the user's queue. */
  migrateQueue(context) {
    if (checking() || !context.dir) return;
    if (!context.on) {
      for (const terminal of terminals()) {
        if (terminal.state !== "live" || typeof terminal.address !== "string" ||
            terminal.address.includes("/") || terminal.labels?.["trk.queue.dir"] !== context.dir ||
            this.legacyTerminals.has(terminal.address)) continue;
        this.legacyTerminals.add(terminal.address);
        run("terminal.kill", { terminal: terminal.address });
      }
    }
    if (props()?.watchQueue !== true || !this.data?.queue || this.data.queue.set_at != null) return;
    const key = JSON.stringify([context.on ?? null, context.dir]);
    const seen = shared("trk.queue.migrationHints") ?? {};
    if (seen[key]) return;
    setShared("trk.queue.migrationHints", { ...seen, [key]: true });
    notify({ title: "Queue supervision moved to trk", body: "queue supervision moved to trk; Start to enable", level: "info" });
  }

  async loadDetail(context) {
    const id = this.selected;
    const request = ++this.detailRequest;
    const current = () => this.context === context && this.selected === id && request === this.detailRequest;
    try {
      const out = await this.trk(["show", id, "--with", "notes,events,deps", "--mentions"]);
      if (current()) this.detail = out.data;
    } catch (e) {
      if (current()) this.detail = { id, failed: e.message };
    }
  }

  /** Recorded launcher presence and independent, local Herdr observations. */
  session(issue) {
    const address = issue.session?.terminal;
    if (!address) return null;
    const agent = this.agentsBy.get(address);
    const pane = this.panesBy.get(address);
    const live = this.liveTerminals.has(address);
    return { address, agent, pane, live, presence: terminalPresence(issue.session), status: agent?.status ?? pane?.status ?? null };
  }

  /** Why this issue needs the person: trk's reasons, then an agent Herdr says is blocked. */
  reasons(issue) {
    const s = this.session(issue);
    const blocked = s?.status === "blocked" && issue.state === "claimed";
    return [...issue.attention, ...(blocked ? ["the agent is waiting for you"] : [])];
  }

  groupOf(issue) {
    return this.reasons(issue).length ? "attention" : issue.group;
  }

  readSessions() {
    // These collections govern Herdr navigation and agent reports, not launcher presence.
    this.agentsBy = new Map(agents().map((a) => [a.address, a]));
    this.panesBy = new Map(panes().filter((p) => p.terminal).map((p) => [p.terminal, p]));
    this.liveTerminals = new Set(terminals().filter((x) => x.state === "live").map((x) => x.address));
  }

  /** Every space on a machine sees the same unfiltered user totals. */
  publishCounts() {
    if (checking() || this.closed || !this.data || !this.context?.dir) return;
    const key = JSON.stringify(this.context.on ?? null);
    const counts = { attention: 0, running: 0, ready: 0 };
    for (const issue of this.data.issues) {
      const group = this.groupOf(issue);
      if (Object.hasOwn(counts, group)) counts[group]++;
    }
    const all = shared("trk.issueCounts") ?? {};
    const before = all[key]?.[this.countSource];
    if (before && Object.keys(counts).every((group) => counts[group] === before[group])) return;
    const sources = { ...all[key] };
    // Last changed producer wins when several dashboards show the same machine.
    delete sources[this.countSource];
    sources[this.countSource] = counts;
    this.countMachines.add(key);
    this.updateCounts({ ...all, [key]: sources });
  }

  clearCounts(keys) {
    if (checking()) return;
    const all = { ...(shared("trk.issueCounts") ?? {}) };
    let changed = false;
    for (const key of keys) {
      this.countMachines.delete(key);
      if (!all[key]?.[this.countSource]) continue;
      const sources = { ...all[key] };
      delete sources[this.countSource];
      if (Object.keys(sources).length) all[key] = sources;
      else delete all[key];
      changed = true;
    }
    if (changed) this.updateCounts(all);
  }

  updateCounts(all) {
    setShared("trk.issueCounts", all);
    const total = Object.values(all).reduce((sum, sources) => sum + Object.values(sources).at(-1).attention, 0);
    setBadge(total ? String(total) : null);
  }

  /** A toast for each issue that starts needing the person; none on the first read. */
  announce() {
    const now = new Map();
    for (const i of this.data.issues) {
      const why = this.reasons(i);
      if (why.length) now.set(i.id, { why: why[0], issue: i });
    }
    const before = announced.get(this.tracker);
    announced.set(this.tracker, new Set(now.keys()));
    if (!before) return;
    for (const [id, { why, issue }] of now) {
      if (before.has(id)) continue;
      const terminal = issue.session?.terminal;
      notify({
        title: `${id} needs you`,
        body: `${issue.title}: ${why}`,
        level: "warning",
        action: terminal && this.panesBy?.has(terminal) ? { name: "pane.focus", args: { terminal } } : undefined,
      });
    }
  }

  // ------------------------------------------------------------- actions

  say(text, level = "info") {
    this.status = { text, level };
  }

  /** Runs one trk command, reports it in the status line, and re-reads. */
  act(cx, label, args, timeout) {
    if (this.busy) return;
    this.busy = label;
    this.confirm = null;
    this.status = null;
    const context = this.context;
    cx.notify();
    cx.spawn(async (cx) => {
      let done = null;
      try {
        done = await this.trk(args, timeout);
        if (this.context === context) {
          if (args[0] === "worker" && args[1] === "tick" && args.includes("--dry-run")) {
            this.workerPreview = { worker: args[2], data: done.data };
            this.say(`Preview ${args[2]}: ${done.data.decision}; nothing launched`);
          } else this.say(`${label}: done`);
        }
      } catch (e) {
        if (this.context === context) this.say(`${label}: ${e.message}`, "error");
        else notify({ title: `${label}: failed`, body: e.message, level: "error" });
      }
      // The layout reuses this view across machines and fixed-tab selection epochs.
      // Completion must clear the busy command even when its result is stale.
      this.busy = null;
      if (this.context !== context) { cx.notify(); return; }
      if (args[0] === "create" && done?.data?.id) {
        this.selected = done.data.id;
        this.open = true;
        this.trail = [];
        this.detail = null;
      }
      cx.notify();
      this.load(cx, true);
    });
  }

  /** A second click on the same button within the same selection confirms. */
  confirmed(key, cx) {
    if (this.busy) return false;
    if (this.confirm === key) return true;
    this.confirm = key;
    cx.notify();
    return false;
  }

  ask(prompt) {
    if (this.busy) return;
    this.prompt = { ...prompt, tags: new Set(prompt.tags ?? []), original: new Set(prompt.tags ?? []) };
    this.confirm = null;
    this.input.set_value(prompt.kind === "filter" ? this.filters.text : "");
    this.input.focus();
  }

  createArgs(prompt) {
    const args = ["create"];
    if (prompt.checkout) args.push("--repo", prompt.checkout);
    for (const tag of prompt.tags) args.push(`--tag=${tag}`);
    return args;
  }

  submit(cx, variant) {
    const p = this.prompt;
    if (!p) return;
    // Typed text may start with a dash: it is passed so it never reads as an option.
    const text = this.input.value().trim();
    if (!text && !["close", "edit", "filter"].includes(p.kind)) return;
    this.prompt = null;
    this.handle.focus();
    const id = p.id;
    if (p.kind === "filter") { this.setFilter("text", text, cx); return; }
    if (p.kind === "edit") {
      const args = ["edit", id];
      for (const tag of p.tags) if (!p.original.has(tag)) args.push(`--add-tag=${tag}`);
      for (const tag of p.original) if (!p.tags.has(tag)) args.push(`--remove-tag=${tag}`);
      if (args.length > 2) this.act(cx, `edit tags ${id}`, args);
      else cx.notify();
    }
    else if (p.kind === "create") this.act(cx, "create", [...this.createArgs(p), `--title=${text}`]);
    else if (p.kind === "note") this.act(cx, `note ${id}`, ["note", id, "--", text]);
    else if (p.kind === "send") this.act(cx, `send ${id}`, ["send", id, "--", text]);
    else if (p.kind === "resume") this.act(cx, `resume ${id}`, ["resume", id, "--", text]);
    else if (p.kind === "close") {
      const reason = variant ?? "done";
      this.act(cx, `close ${id} (${reason})`, ["close", id, ...(reason === "abandoned" ? ["--abandoned"] : []), ...(text ? [`--message=${text}`] : [])]);
    }
  }

  openEditor(prompt) {
    this.prompt = null;
    this.reveal();
    const args = prompt.kind === "edit" ? ["edit", prompt.id] : this.createArgs(prompt);
    const dir = this.context.dir;
    run("terminal.open", { argv: [...(dir ? ["env", `TRK_HOME=${dir}`] : []), "trk", ...args], folder: dir, place: "down" });
  }

  setFilter(key, value, cx) {
    this.filters[key] = value;
    this.filterMenu = null;
    this.confirm = null;
    this.handle.focus();
    cx.notify();
  }

  matches(issue) {
    const { repository, epic, tag, text } = this.filters;
    return (repository === null || (issue.repository?.id ?? "") === repository)
      && (epic === null || (issue.epic ?? "") === epic)
      && (tag === null || (issue.tags ?? []).includes(tag))
      && (!text || `${issue.id} ${issue.title}`.toLowerCase().includes(text.toLowerCase()));
  }

  /** Explicit native navigation relinquishes the fixed selection, never blur. */
  reveal(space) {
    const loc = this.location();
    if (loc.fixed && loc.epoch) setShared("trk-tabs.reveal", { space: loc.space, epoch: loc.epoch, target: space ?? loc.space });
  }

  /** Shows the session: its pane where it has one, a peek over the tab otherwise. */
  go(issue) {
    const s = this.session(issue);
    if (!s) return this.say(`${issue.id} has no session terminal`, "error");
    if (!s.live && !s.pane) return this.say(`${issue.id}: terminal ${s.address} is not visible in Herdr; recorded-launcher presence ${s.presence}`, "error");
    const space = s.pane && spaces().find((sp) => sp.tabs.some((tab) => tab.id === s.pane.tab));
    if (s.pane || (props()?.focus === "agent" && s.agent)) this.reveal(space?.id);
    if (props()?.focus === "agent" && s.agent) return run("agent.focus", { terminal: s.address });
    if (!s.pane) return run("terminal.peek", { terminal: s.address });
    if (space && !space.active) run("space.select", { id: space.id });
    run("tab.select", { id: s.pane.tab });
    run("pane.focus", { terminal: s.address });
  }

  visit(id, cx) {
    if (id === this.selected) return;
    this.status = null;
    this.select(id, cx, true, [...(this.trail ?? []), this.selected]);
  }

  back(cx) {
    if (!this.trail?.length) return;
    this.status = null;
    this.select(this.trail.pop(), cx, true, this.trail);
  }

  select(id, cx, open = true, trail = null) {
    this.trail = trail;
    const same = this.selected === id;
    this.selected = id;
    this.confirm = null;
    this.prompt = null;
    this.open = same && this.open && open ? !this.wide : open;
    if (!same) this.detail = null;
    this.handle.focus();
    const issue = this.data?.issues.find((i) => i.id === id);
    if (!trail && issue && props()?.focus === "agent" && this.session(issue)?.agent) run("agent.focus", { terminal: issue.session.terminal });
    cx.notify();
    if (this.open && !this.detail) {
      const context = this.context;
      cx.spawn(async (cx) => { await this.loadDetail(context); cx.notify(); });
    }
  }

  hideDetail(cx) {
    this.open = false;
    if (this.trail && !this.order?.includes(this.selected)) {
      this.selected = null;
      this.detail = null;
    }
    this.trail = null;
    this.prompt = null;
    this.confirm = null;
    this.handle.focus();
    cx.notify();
  }

  worker() {
    const workers = this.data?.workers ?? [];
    return workers.find((w) => w.worker === this.workerSelected) ?? workers[0];
  }

  selectWorker(name, cx) {
    if (this.workerSelected !== name) {
      this.workerSlot = 0;
      this.confirm = null;
    }
    this.workerSelected = name;
    this.handle.focus();
    cx.notify();
  }

  moveWorker(to, cx) {
    const workers = this.data?.workers ?? [];
    const worker = workers[Math.max(0, Math.min(workers.length - 1, to))];
    if (worker) this.selectWorker(worker.worker, cx);
  }

  workerAction(action, cx) {
    const worker = this.worker();
    if (!worker || this.busy) return;
    const name = worker.worker;
    if (action === "preview") {
      this.workerPreview = null;
      this.act(cx, `preview ${name}`, ["worker", "tick", name, "--dry-run"], 120000);
    } else if (this.confirmed(`worker-${action}-${name}`, cx)) {
      this.act(cx, action === "stop" ? `pause new starts: ${name}` : `start worker ${name}`, ["worker", action, name], 120000);
    }
  }

  openOwnedIssue(id, cx) {
    this.view = "issues";
    const issue = this.data?.issues.find((i) => i.id === id);
    if (!issue) { this.say(`${id} is no longer in the active issue snapshot; refresh to inspect ownership.`, "error"); cx.notify(); return; }
    this.folded.delete(this.groupOf(issue));
    this.foldedEpics.delete(JSON.stringify([this.groupOf(issue), issue.epic ?? null]));
    this.select(id, cx, true, []);
  }

  workerState(worker) {
    const selection = {
      no_match: "no ready match", full: "full", view_limit: "saved view limit zero",
      invalid_query: "invalid selector", ready: "ready matches",
    }[worker.selection.decision] ?? worker.selection.decision;
    const health = { disabled: "paused", down: "service down", backoff: "failed; retry backoff" }[worker.status] ?? worker.status;
    const uncertain = worker.attempts.some((a) => a.phase !== "started");
    return [health, selection, uncertain ? "uncertain launch; slot retained" : null,
      worker.last_dispatch?.decision === "failed" ? "last launch failed" : null].filter(Boolean).join(" · ");
  }

  slotState(attempt) {
    const issue = this.data?.issues.find((i) => i.id === attempt.issue);
    if (attempt.state === "waiting") return hasCheck(issue?.waiting) && issue.waiting.on_pass !== "wake"
      ? "waiting-to-land · slot retained" : "waiting · slot retained";
    return `${attempt.state} · ${attempt.phase}`;
  }

  sortBy(key, cx) {
    this.sort = { key, desc: key === this.sort.key ? !this.sort.desc : SORT_KEYS[key].desc };
    cx.notify();
  }

  toggleGrouping(cx) {
    this.group = this.group === "epic" ? null : "epic";
    cx.notify();
  }

  toggleEpic(key, cx) {
    this.foldedEpics.has(key) ? this.foldedEpics.delete(key) : this.foldedEpics.add(key);
    this.handle.focus();
    cx.notify();
  }

  blockersSatisfied(issue) {
    const done = (b) => b.state === "closed" && b.close_reason === "done";
    return issue.blocked_by.length === 0 || (issue.blocker_mode === "any"
      ? issue.blocked_by.some(done) : issue.blocked_by.every(done));
  }

  runnable(issue) {
    return issue.state === "open" && this.blockersSatisfied(issue);
  }

  key(e, cx) {
    if (this.prompt) {
      if (e.key === "escape") { this.prompt = null; this.handle.focus(); cx.stop_propagation(); cx.notify(); }
      return;
    }
    if (e.modifiers?.control || e.modifiers?.platform || e.modifiers?.alt) return;
    const k = e.key_char ?? e.key;
    if (this.trail?.length && (e.key === "backspace" || e.key === "escape")) {
      this.back(cx); cx.stop_propagation(); return;
    }
    if (k === "w" || k === "i") {
      this.view = k === "w" ? "queue" : "issues";
      this.confirm = null;
      cx.notify(); cx.stop_propagation(); return;
    }
    if (this.view === "queue") {
      const workers = this.data?.workers ?? [];
      const worker = this.worker();
      const at = workers.indexOf(worker);
      if (k === "j" || e.key === "down") this.moveWorker(at + 1, cx);
      else if (k === "k" || e.key === "up") this.moveWorker(at - 1, cx);
      else if (k === "g") this.moveWorker(0, cx);
      else if (k === "G") this.moveWorker(workers.length - 1, cx);
      else if (k === "[" || k === "]") {
        this.workerSlot = Math.max(0, Math.min((worker?.attempts.length ?? 0) - 1, this.workerSlot + (k === "]" ? 1 : -1)));
        cx.notify();
      }
      else if (e.key === "enter" && worker?.attempts[this.workerSlot]) this.openOwnedIssue(worker.attempts[this.workerSlot].issue, cx);
      else if (k === "s") this.workerAction("start", cx);
      else if (k === "x") this.workerAction("stop", cx);
      else if (k === "p") this.workerAction("preview", cx);
      else if (e.key === "escape") { this.confirm = null; this.status = null; this.hideDetail(cx); }
      else return;
      cx.stop_propagation();
      return;
    }
    const order = this.order ?? [];
    const at = order.indexOf(this.selected);
    const issue = this.data?.issues.find((i) => i.id === this.selected);
    const move = (to) => { if (order.length) this.select(order[Math.max(0, Math.min(order.length - 1, to))], cx, this.open); };
    // Issue actions are unavailable while browsing Automation.
    if (k === "j" || e.key === "down") move(at + 1);
    else if (k === "k" || e.key === "up") move(at < 0 ? 0 : at - 1);
    else if (k === "g") move(0);
    else if (k === "G") move(order.length - 1);
    else if (e.key === "enter" && issue) this.select(issue.id, cx);
    else if (e.key === "escape") { this.status = null; this.hideDetail(cx); }
    else if (k === "c") { this.ask({ kind: "create" }); cx.notify(); }
    else if (k === "o") {
      const key = SORT_ORDER[(SORT_ORDER.indexOf(this.sort.key) + 1) % SORT_ORDER.length];
      this.sort = { key, desc: SORT_KEYS[key].desc };
      cx.notify();
    }
    else if (k === "O") this.sortBy(this.sort.key, cx);
    else if (k === "e") this.toggleGrouping(cx);
    else if (!issue) return;
    else if (k === "a") { this.go(issue); cx.notify(); }
    else if (k === "p") {
      const s = this.session(issue);
      if (s && (s.live || s.pane)) run("terminal.peek", { terminal: s.address });
    }
    else if (k === "m") { this.open = true; this.ask({ kind: "note", id: issue.id }); cx.notify(); }
    else if (k === "s" && issue.session?.terminal) { this.open = true; this.ask({ kind: "send", id: issue.id }); cx.notify(); }
    else if (k === "v" && issue.state === "waiting") { this.open = true; this.ask({ kind: "resume", id: issue.id }); cx.notify(); }
    else if (k === "x") { this.open = true; this.ask({ kind: "close", id: issue.id }); cx.notify(); }
    else if (k === "l" && issue.links?.length) cx.open_url(issue.links[0].url);
    else return;
    cx.stop_propagation();
  }

  // ---------------------------------------------------------------- view

  button(t, id, text, action, { primary = false, danger = false, tip = null } = {}) {
    const armed = this.confirm === id;
    const color = danger || armed ? t.blocked : t.foreground;
    return h_flex().id(id).h(24).px(9).flex_none().items_center().rounded(6)
      .border_1().border_color(armed ? t.blocked : primary ? t.solid : t.input)
      .bg(primary && !armed ? t.solid : t.raised)
      .text_size(11.5).font_medium().text_color(primary && !armed ? t.solid_foreground : color)
      .cursor_pointer().hover((s) => s.opacity(0.85))
      .when(Boolean(tip), (el) => el.tooltip(tip))
      .on_click((_e, cx) => { cx.stop_propagation(); action(cx); })
      .child(armed ? `${text}?` : text);
  }

  issueId(t, id, place, color = t.muted) {
    return div().id(`copy-${place}-${id}`).flex_none().text_size(11).text_color(color)
      .cursor_pointer().hover((s) => s.text_color(t.foreground)).tooltip("Copy issue ID")
      .on_click((_e, cx) => {
        cx.stop_propagation();
        cx.write_to_clipboard(id);
        this.say(`Copied ${id}`);
        cx.notify();
      })
      .child(id);
  }

  typeBadge(t, type) {
    let tone = TYPE_TONES.get(type);
    if (!tone) {
      // Stable across sessions and repositories, independent of the types currently shown.
      let hash = 0;
      for (let i = 0; i < type.length; i++) hash = (Math.imul(hash, 31) + type.charCodeAt(i)) >>> 0;
      tone = CUSTOM_TYPE_TONES[hash % CUSTOM_TYPE_TONES.length];
    }
    const color = t[tone];
    // Keep the text in theme foreground; the tint and edge carry the type color.
    return h_flex().flex_none().max_w(140).min_h(18).px(5).py(2).items_start().rounded(4)
      .border_l(2).border_color(color).bg(color + "1a")
      .text_size(10.5).line_height("14px").font_medium().text_color(t.foreground).tooltip(type)
      .child(div().min_w(0).whitespace_normal().child(type));
  }

  /** A link the issue carries (a pull request, a preview): click opens it in the browser. */
  link(t, issue, n, place) {
    const l = issue.links[n];
    return h_flex().id(`link-${place}-${issue.id}-${n}`).flex_none().max_w(place === "row" ? 130 : 420).h(18).px(6).gap(4).items_center().rounded(5)
      .bg(t.accent + "26").text_size(10.5).font_medium().text_color(t.accent)
      .cursor_pointer().hover((s) => s.opacity(0.8)).tooltip(n === 0 ? `Open ${l.url} (l)` : `Open ${l.url}`)
      .on_click((_e, cx) => { cx.stop_propagation(); cx.open_url(l.url); })
      .child(div().flex_none().child("↗"))
      .child(div().min_w(0).truncate().child(linkText(l)));
  }

  /** Sanitized shared display links, including labels whose unsafe URL was removed. */
  gateLink(t, link, id) {
    return div().id(id).min_w(0).whitespace_normal().text_size(11.5).text_color(link.url ? t.accent : t.dim)
      .when(Boolean(link.url), (el) => el.cursor_pointer().tooltip(`Open ${link.url}`)
        .hover((s) => s.opacity(0.8)).on_click((_e, cx) => { cx.stop_propagation(); cx.open_url(link.url); }))
      .child(`${link.url ? "↗ " : ""}${link.label || link.url || "link"}${link.warning ? ` · ${link.warning}` : ""}`);
  }

  /** Durable evidence uses its accepted schema, never current configuration or provider data. */
  gateResult(t, result, issueId, place, compact = false) {
    const observation = result.evidence.kind === "observation" ? result.evidence.observation : null;
    const error = result.evidence.kind === "runner_error" ? result.evidence.error : null;
    const accepted = result.accepted;
    const disposition = result.disposition;
    const wake = result.wake;
    const deliveryFailed = wake && !["not_requested", "delivered", "queued", "stale"].includes(wake.status);
    const line = (text, color = t.muted) => div().min_w(0).whitespace_normal().text_size(11.5).text_color(color).child(text);
    const next = wake?.next_action ?? disposition?.next_action;
    const replacement = deliveryFailed || ["failed", "pass_reopened"].includes(disposition?.disposition);
    return v_flex().id(`gate-result-${place}-${result.result_id}`).min_w(0).gap(3)
      .child(line(`${accepted.gate} · ${observation ? observation.outcome : "runner error"}`,
        error || observation?.outcome === "needs_attention" ? t.blocked : observation?.outcome === "satisfied" ? t.done : t.muted))
      .when(Boolean(observation), (el) => el.child(line(observation.summary)))
      .when(Boolean(error), (el) => el.child(line(`${error.kind} · ${error.code}`, t.blocked))
        .child(line(error.diagnostic.text, t.blocked))
        .when(error.diagnostic.truncated, (el) => el.child(line(`Diagnostic truncated · ${error.diagnostic.original_bytes} original bytes`, t.dim))))
      .child(line(`Pending work: ${accepted.pending_work}`))
      .child(line(`Last check: ${result.last_checked_at}`, t.dim))
      .when(Boolean(observation?.primary_link), (el) => el.child(this.gateLink(t, observation.primary_link, `gate-link-${place}-${result.result_id}`)))
      .when(!compact, (el) => el
        .child(line(`Evidence: ${result.result_id} · wait ${result.wait_id} · attempt ${result.attempt_id}`, t.dim))
        .children(accepted.display.fields.map((field) => {
          const fact = observation?.facts[field.key];
          const value = fact?.value;
          return h_flex().id(`gate-fact-${place}-${result.result_id}-${field.key}`).min_w(0).gap(8).items_start()
            .child(line(field.label, t.dim))
            .child(value == null ? line(`unknown${fact?.unknown_reason ? ` · ${fact.unknown_reason}` : ""}`)
              : field.type === "link" ? this.gateLink(t, value, `gate-fact-link-${place}-${result.result_id}-${field.key}`)
                : line(String(value)));
        })))
      .when(Boolean(disposition), (el) => el.child(line(`Disposition: ${disposition.disposition}`))
        .when(Boolean(disposition.detail), (el) => el.child(line(disposition.detail))))
      .when(Boolean(wake) && wake.status !== "not_requested", (el) => el
        .child(line(`Delivery: ${wake.status}`, deliveryFailed ? t.blocked : t.dim))
        .when(Boolean(wake.detail), (el) => el.child(line(wake.detail, deliveryFailed ? t.blocked : t.muted))))
      .when(Boolean(next), (el) => el.child(line(next)))
      .when(!next && replacement, (el) => el.child(line(`Replacement: inspect \`trk show ${issueId} --json\` and \`trk log ${issueId} --json\`, then use \`trk run ${issueId} --json\` to start a tracked replacement. Inspect and repair the evidence before explicitly choosing a new wait; the old gate is not automatically run.`)));
  }

  waitingInfo(t, issue, place, compact = false) {
    const w = issue.waiting;
    const next = w.next_run_at ?? w.schedule?.next_check_at;
    const line = (text) => div().min_w(0).whitespace_normal().text_size(11.5).text_color(t.muted).child(text);
    return v_flex().id(`waiting-${place}-${issue.id}`).min_w(0).gap(3)
      .child(line(waitLabel(w)))
      .when(!w.result, (el) => el.child(line(`Pending work: ${w.pending_work ?? w.reason ?? ""}`)))
      .when(hasCheck(w), (el) => el
        .child(line(`${w.due ? "due now" : "not due"}${next ? ` · next check ${next}` : ""} · pass ${w.on_pass === "wake" ? "wakes the session" : "closes the issue"}`)))
      .when(Boolean(w.result), (el) => el.child(this.gateResult(t, w.result, issue.id, place, compact)));
  }

  /** Row metadata; a working session uses the title spinner instead. */
  badge(t, issue, now) {
    const why = this.reasons(issue);
    if (why.length) return div().flex_none().max_w(170).truncate().px(6).h(18).rounded(5).bg(t.blocked + "26").text_size(10.5).font_semibold().text_color(t.blocked).flex().items_center().child(why[0]);
    const s = this.session(issue);
    if (issue.state === "claimed") {
      if (s?.status === "working") return null;
      if (s?.status === "done") return div().flex_none().text_size(10.5).text_color(t.done).child("agent done");
      const who = issue.session?.agent ?? short(issue.session?.actor);
      return div().flex_none().max_w(120).truncate().text_size(10.5).text_color(t.dim).child(s?.status === "idle" ? `${who} idle` : who);
    }
    if (issue.state === "waiting") {
      const w = issue.waiting;
      const text = gateSchedule(w, this.data?.queue_runner, now);
      return div().flex_none().text_size(10.5).text_color(w?.phase === "stalled" ? t.blocked : w?.phase === "running" ? t.working : t.dim).child(text);
    }
    if (issue.group === "blocked") {
      const text = `by ${issue.blocked_by.filter((b) => b.state !== "closed" || b.close_reason !== "done").map((b) =>
        `${b.id}${(b.epic ?? null) !== (issue.epic ?? null) ? ` (${b.epic ?? "No epic"})` : ""}`).join(", ")}`;
      return div().flex_none().max_w(240).truncate().text_size(10.5).text_color(t.dim).tooltip(text).child(text);
    }
    return div().flex_none().text_size(10.5).text_color(t.dim).child(ago(issue.updated_at, now));
  }

  row(t, issue, now, columns, indent = 0) {
    const on = issue.id === this.selected;
    const urgent = issue.priority === "P0" ? t.blocked : issue.priority === "P1" ? t.done : t.dim;
    const status = this.badge(t, issue, now);
    const epic = this.group !== "epic" && issue.epic;
    return h_flex().id(`row-${issue.id}`).w_full().min_w(0).min_h(28).px(8).py(5).gap(7).flex_none().items_start().rounded(7)
      .pl(8 + indent)
      .when(on, (el) => el.bg(t.selected)).cursor_pointer().hover((s) => s.bg(t.hover))
      .on_click((_e, cx) => this.select(issue.id, cx))
      .child(div().w(18).flex_none().text_size(10.5).line_height("18px").font_semibold().text_color(urgent).child(issue.priority))
      .child(this.issueId(t, issue.id, "row").w(columns.id).line_height("18px").whitespace_normal())
      .child(this.typeBadge(t, issue.type).w(columns.type).max_w(columns.type))
      .child(div().id(`repository-row-${issue.id}`).w(columns.repository).flex_none().whitespace_normal()
        .text_size(10.5).line_height("16px").text_color(t.muted).tooltip(repositoryPath(issue.repository))
        .child(this.repositoryLabel(issue.repository)))
      .child(v_flex().flex_1().min_w(0).gap(3)
        .child(h_flex().min_w(0).gap(4).items_start()
          .when(!status, (el) => el.child(svg("mods/trk/spinner.svg").size(12).mt(3).flex_none().text_color(t.working).spin(900)))
          .child(div().flex_1().min_w(0).whitespace_normal().line_height("18px").text_color(on ? t.foreground : issue.group === "blocked" ? t.muted : t.foreground).child(issue.title)))
        .when(Boolean(issue.tags?.length), (el) => el.child(h_flex().id(`tags-row-${issue.id}`).min_w(0).flex_wrap().gap(4)
          .children(issue.tags.map((tag) => div().id(`tag-row-${issue.id}-${tag}`).min_w(0).max_w_full().px(5).rounded(4)
            .bg(t.raised).text_size(10.5).text_color(t.muted).tooltip(tag).cursor_pointer()
            .on_click((_e, cx) => { cx.stop_propagation(); this.setFilter("tag", tag, cx); })
            .child(div().min_w(0).max_w(130).truncate().child(tag))))))
        .when(Boolean(status || epic || issue.links?.length), (el) => el.child(h_flex().min_w(0).flex_wrap().gap(4).items_center()
          .when(Boolean(issue.links?.length), (el) => el.child(this.link(t, issue, 0, "row").max_w_full()))
          .when((issue.links?.length ?? 0) > 1, (el) => el.child(div().flex_none().text_size(10.5).text_color(t.dim).child(`+${issue.links.length - 1}`)))
          .when(Boolean(epic), (el) => el.child(div().id(`epic-row-${issue.id}`).min_w(0).max_w_full().px(5).rounded(4).bg(t.raised).text_size(10.5).text_color(t.dim).whitespace_normal().child(epic)))
          .when(Boolean(status), (el) => el.child(status.max_w_full()))))
      .when(Boolean(issue.waiting), (el) => el.child(this.waitingInfo(t, issue, "row", true)))
      .when(!issue.waiting && Boolean(issue.session?.result?.evidence), (el) => el.child(v_flex().min_w(0).gap(3)
        .child(div().text_size(10.5).text_color(t.dim).child("Restored session evidence"))
        .child(this.gateResult(t, issue.session.result, issue.id, "row-session", true))))
      .when(!issue.waiting && Boolean(issue.gate_result) && issue.gate_result?.result_id !== issue.session?.result?.result_id, (el) => el.child(v_flex().min_w(0).gap(3)
        .child(div().text_size(10.5).text_color(t.dim).child("Latest accepted gate evidence"))
        .child(this.gateResult(t, issue.gate_result, issue.id, "row-latest", true)))));
  }

  promptBox(t) {
    const p = this.prompt;
    const spec = PROMPTS[p.kind];
    return v_flex().id("prompt").gap(6).p(8).rounded(8).bg(t.surface).border_1().border_color(t.border)
      .child(div().text_size(11).text_color(t.dim).child(p.id ? `${spec.label} · ${p.id}` : spec.label))
      .when(p.kind !== "edit", (el) => el.child(Input.new(this.input).h(30).px(8).rounded(7).border_1().border_color(t.accent).bg(t.background).text_size(12.5).text_color(t.foreground)))
      .when(p.kind === "create", (el) => el.child(this.checkoutChoices(t, p)))
      .when(["create", "edit"].includes(p.kind), (el) => el.child(this.tagChoices(t, p)))
      .child(h_flex().gap(6).flex_wrap().justify_end()
        .when(["create", "edit"].includes(p.kind), (el) => el.child(this.button(t, "prompt-editor", "Open full editor…", (cx) => { this.openEditor(p); cx.notify(); })))
        .child(this.button(t, "prompt-cancel", "Cancel", (cx) => { this.prompt = null; this.handle.focus(); cx.notify(); }))
        .when(p.kind === "close", (el) => el.child(this.button(t, "prompt-abandon", "Abandoned", (cx) => this.submit(cx, "abandoned"), { danger: true })))
        .child(this.button(t, "prompt-ok", spec.submit, (cx) => this.submit(cx), { primary: true })));
  }

  checkoutChoices(t, prompt) {
    const cwd = prompt.checkout || this.context?.cwd;
    const choose = (path, cx) => { prompt.checkout = path; this.input.focus(); cx.notify(); };
    return v_flex().min_w(0).gap(4)
      .child(h_flex().flex_wrap().gap(6)
        .child(this.button(t, "create-none", "No repository", (cx) => choose(null, cx), { primary: !prompt.checkout }))
        .when(Boolean(cwd), (el) => el.child(this.button(t, "create-checkout", "Create in checkout", (cx) => choose(cwd, cx),
          { primary: Boolean(prompt.checkout), tip: cwd }))))
      .child(div().text_size(11.5).whitespace_normal().text_color(t.muted)
        .child(cwd ? `${prompt.checkout ? "Selected checkout" : "Available folder"}: ${cwd}` : "No checkout folder in this space."));
  }

  tagChoices(t, prompt) {
    const catalog = this.data?.tags ?? {};
    const names = [...new Set([...Object.keys(catalog), ...prompt.original])].sort();
    return v_flex().id("tag-choices").min_w(0).gap(4)
      .child(div().text_size(11).text_color(t.dim).child(names.length ? "Tags · select any" : "No tags defined."))
      .child(v_flex().id("tag-options").max_h(160).min_w(0).gap(3).overflow_y_scrollbar()
        .children(names.map((tag) => div().id(`tag-option-${tag}`).min_w(0).px(6).py(4).rounded(4)
          .bg(prompt.tags.has(tag) ? t.selected : t.raised).text_size(11.5).text_color(t.foreground)
          .whitespace_normal().cursor_pointer().tooltip(catalog[tag] ?? "Definition removed; existing membership can be removed.")
          .on_click((_e, cx) => {
            cx.stop_propagation();
            prompt.tags.has(tag) ? prompt.tags.delete(tag) : prompt.tags.add(tag);
            cx.notify();
          }).child(`${prompt.tags.has(tag) ? "☑" : "☐"} ${tag}${Object.hasOwn(catalog, tag) ? "" : " · definition removed"}`))));
  }

  actions(t, issue) {
    const id = issue.id;
    const s = this.session(issue);
    const reachable = Boolean(s && (s.live || s.pane));
    const list = [];
    const ask = (kind) => (cx) => { this.ask({ kind, id }); cx.notify(); };
    if (reachable) list.push(this.button(t, `go-${id}`, "Go to session", (cx) => { this.go(issue); cx.notify(); }, { primary: true, tip: "Show the session's terminal (a)" }));
    if (reachable && s.pane) list.push(this.button(t, `peek-${id}`, "Peek", () => run("terminal.peek", { terminal: s.address }), { tip: "Peek at it over this tab (p)" }));
    if (this.runnable(issue)) list.push(this.button(t, `run-${id}`, "Run", (cx) => { if (this.confirmed(`run-${id}`, cx)) this.act(cx, `run ${id}`, ["run", id], 120000); }, { primary: true, tip: "Start an agent session on this issue" }));
    if (s) list.push(this.button(t, `send-${id}`, "Send…", ask("send"), { tip: "Send text through the recorded session launcher (s)" }));
    if (issue.state === "waiting") list.push(this.button(t, `resume-${id}`, "Resume…", ask("resume"), { tip: "Authorize the waiting session to continue (v)" }));
    if (issue.state === "waiting" && hasCheck(issue.waiting)) list.push(this.button(t, `check-${id}`, "Run now", (cx) => this.act(cx, `run ${id}`, ["queue", "run", id], 600000), { tip: "Observe this gate subject to its replay policy. An early timer check may stay pending; isolated production gates cannot be forced to replay." }));
    list.push(this.button(t, `note-${id}`, "Note…", ask("note"), { tip: "Add a note (m)" }));
    list.push(this.button(t, `edit-${id}`, "Edit", (cx) => { this.ask({ kind: "edit", id, tags: issue.tags }); cx.notify(); }, { tip: "Assign or remove tags, or open the full issue editor" }));
    if (issue.state === "claimed") list.push(this.button(t, `release-${id}`, "Release", (cx) => { if (this.confirmed(`release-${id}`, cx)) this.act(cx, `release ${id}`, ["release", id]); }, { danger: true }));
    if (issue.state === "waiting") list.push(this.button(t, `reopen-${id}`, "Reopen", (cx) => { if (this.confirmed(`reopen-${id}`, cx)) this.act(cx, `reopen ${id}`, ["reopen", id]); }, { danger: true }));
    if (issue.state !== "closed") list.push(this.button(t, `close-${id}`, "Close…", ask("close"), { tip: "Close as done or abandoned (x)" }));
    return h_flex().flex_wrap().gap(6).children(list);
  }

  // Keep selectable Markdown intact, including fenced examples, link labels
  // and URL fragments. Use the CLI's original spelling and canonical target
  // for a separate action immediately below each mention-bearing passage.
  prose(t, key, text, mentions) {
    const body = TextView.markdown(key, text).selectable(true);
    if (!mentions?.length) return body;
    return v_flex().min_w(0).gap(4).child(body)
      .child(h_flex().min_w(0).flex_wrap().gap(6).children(mentions.map((mention) => {
        const label = mention.text ?? `#${mention.id}`;
        const error = mention.error ?? `Unknown issue ${label}`;
        return div().id(`mention-${key}-${mention.start}`).min_w(0).whitespace_normal()
          .text_color(mention.resolved ? t.accent : t.muted).cursor_pointer()
          .tooltip(mention.resolved ? `Open issue ${mention.id}` : error)
          .on_click((_e, cx) => {
            cx.stop_propagation();
            if (mention.resolved) this.visit(mention.id, cx);
            else { this.say(`${label}: ${error}`, "error"); cx.notify(); }
          }).child(label);
      })));
  }

  details(t, now) {
    if (!this.open || !this.selected) return null;
    const d = this.detail?.id === this.selected ? this.detail : null;
    // Closed targets have a show response, but no active dashboard row.
    const issue = this.data.issues.find((i) => i.id === this.selected) ?? (d && !d.failed ? {
      ...d, attention: [], session: d.claim ?? null, blocked_by: d.deps?.blocked_by ?? [], blocks: d.deps?.blocks ?? [],
    } : null);
    const body = issue ? this.detailView(t, issue, now)
      : v_flex().gap(6).p(10).text_color(d?.failed ? t.blocked : t.dim).child(d?.failed ?? "Reading issue…")
        .child(this.button(t, "hide-detail", "Hide details", (cx) => this.hideDetail(cx)));
    if (!this.trail?.length) return body;
    return v_flex().min_w(0).gap(6)
      .child(this.button(t, "back-detail", `Back to ${this.trail.at(-1)}`, (cx) => this.back(cx), { tip: "Back (Esc)" }))
      .child(body);
  }

  detailView(t, issue, now) {
    const d = this.detail?.id === issue.id ? this.detail : null;
    const s = this.session(issue);
    const w = issue.waiting;
    const line = (label, text, color = t.muted) => h_flex().gap(8).items_start()
      .child(div().w(64).flex_none().text_size(11).text_color(t.dim).child(label))
      .child(div().flex_1().min_w(0).text_size(12).text_color(color).child(text));
    const edges = (label, list) => h_flex().gap(8).items_start()
      .child(div().w(64).flex_none().text_size(11).text_color(t.dim).child(label))
      .child(v_flex().flex_1().min_w(0).gap(2).children(list.map((b) => h_flex().id(`edge-${label}-${b.id}`).gap(6).text_size(12).cursor_pointer()
        .hover((st) => st.text_color(t.foreground)).text_color(b.state === "closed" && b.close_reason === "done" ? t.dim : t.muted)
        .on_click((_e, cx) => { cx.stop_propagation(); this.visit(b.id, cx); })
        .child(div().flex_none().child(b.id))
        .child(v_flex().flex_1().min_w(0).whitespace_normal().child(b.title)
          .child(div().text_size(11).text_color(t.dim).child(repositoryPath(b.repository))))
        .child(div().flex_none().text_color(t.dim).child(b.close_reason ?? b.state)))));
    const session = issue.session ?? issue.claim ?? d?.claim;
    const diagnostics = session?.diagnostics;
    const authority = diagnostics?.claim_authority ?? (issue.state !== "claimed" || session?.active === false
      ? "none" : session?.lease_until && Date.parse(session.lease_until) <= now ? "expired" : "claimed");
    const notes = d?.notes ?? [];
    const mentions = d?.mentions;
    const noteMentions = mentions?.notes.length ? new Map(mentions.notes.map((n) => [n.seq, n.mentions])) : null;
    const events = (d?.events ?? []).slice(-8).reverse();
    const content = d?.content;
    const legacy = content?.kind === "legacy_description" ? content.text : !content ? d?.description : null;
    const section = (name, text, refs) => v_flex().id(`content-${issue.id}-${name}`).min_w(0).flex_none().gap(4).pt(2)
      .child(div().text_size(11).text_color(t.dim).whitespace_normal().child(name))
      .child(div().min_w(0).text_size(12.5).text_color(t.foreground)
        .child(this.prose(t, `section-${issue.id}-${name}`, text, refs)));
    return v_flex().id(`detail-${issue.id}`).gap(9).p(10).rounded(8).bg(t.background).border_1().border_color(t.border)
      .child(h_flex().gap(8).items_start()
        .child(div().flex_1().min_w(0).text_size(13.5).font_semibold().text_color(t.foreground).child(issue.title))
        .child(this.button(t, "hide-detail", "Hide details", (cx) => this.hideDetail(cx), { tip: "Hide details and expand the issue list (Esc)" })))
      .child(h_flex().gap(6).items_center().flex_wrap()
        .child(this.issueId(t, issue.id, "detail", t.dim))
        .child(this.typeBadge(t, issue.type))
        .child(div().text_size(11).text_color(t.dim).child(`· ${issue.state} · updated ${ago(issue.updated_at, now)} ago`))
        .child(div().flex_1())
        .children(PRIORITIES.map((p) => div().id(`prio-${issue.id}-${p}`).px(5).h(18).flex().items_center().rounded(5).text_size(10.5).font_semibold()
          .text_color(p === issue.priority ? t.accent_foreground : t.dim).when(p === issue.priority, (el) => el.bg(t.accent))
          .cursor_pointer().hover((st) => st.bg(p === issue.priority ? t.accent : t.hover))
          .on_click((_e, cx) => { cx.stop_propagation(); if (p !== issue.priority) this.act(cx, `${issue.id} → ${p}`, ["edit", issue.id, "-p", p]); })
          .child(p))))
      .child(line("repository", repositoryPath(issue.repository)))
      .children(this.reasons(issue).map((why) => line("needs you", why, t.blocked)))
      .when(Boolean(session), (el) => el.child(line("session", [
        session?.agent ?? short(session?.actor),
        session?.harness,
        session?.launcher ? `launcher ${session.launcher}` : null,
        issue.wake_count ? `${issue.wake_count}/${this.data.max_wakes} wakes` : null,
      ].filter(Boolean).join(" · "))))
      .when(Boolean(session), (el) => el
        .child(line("terminal", `${terminalPresence(session)}${session.terminal ? ` · ${session.terminal}` : " · no recorded terminal"}`))
        .when(Boolean(s?.status), (el) => el.child(line("agent", `observed ${s.status} in Herdr`)))
        .child(line("readiness", diagnostics?.harness_ready === true ? "ready" : diagnostics?.harness_ready === false ? "not ready" : "unknown"))
        .child(line("claim", [
          authority,
          session.lease_until ? `${issue.state === "waiting" ? "historical lease" : "lease"} ${ago(session.lease_until, now)}` : null,
        ].filter(Boolean).join(" · "))))
      .when(Boolean(session?.cause), (el) => el.child(line("restored", [
        session.cause.kind, session.cause.wait_id, session.cause.result_id,
        session.cause.event_id ?? session.cause.event,
      ].filter((value) => value != null).join(" · ")))
        .when(Boolean(session.cause.message), (el) => el.child(line("decision", session.cause.message))))
      .when(Boolean(session?.result?.evidence), (el) => el.child(div().text_size(11).text_color(t.dim).child("Restored session evidence"))
        .child(this.gateResult(t, session.result, issue.id, "detail-session")))
      .when(Boolean(w), (el) => el
        .child(this.waitingInfo(t, issue, "detail"))
        .when(hasCheck(w), (el) => el
          .child(line("schedule", gateSchedule(w, this.data?.queue_runner, now), w.phase === "stalled" ? t.blocked : t.muted))
          .when(!w.result, (el) => el.child(line("last check", "not checked"))))
        .when(!hasCheck(w), (el) => el.child(line("resolve", `Human: trk resume ${issue.id} --message "<your decision>" --json; or trk close ${issue.id} / trk reopen ${issue.id}.`))))
      .when(!w && Boolean(issue.gate_result ?? d?.gate_result) && (issue.gate_result ?? d?.gate_result)?.result_id !== session?.result?.result_id, (el) => el
        .child(div().text_size(11).text_color(t.dim).child("Latest accepted gate evidence"))
        .child(this.gateResult(t, issue.gate_result ?? d?.gate_result, issue.id, "detail-latest")))
      .when(Boolean(issue.links?.length), (el) => el.child(h_flex().gap(8).items_start()
        .child(div().w(64).flex_none().text_size(11).text_color(t.dim).child("links"))
        .child(h_flex().flex_1().min_w(0).flex_wrap().gap(6).children(issue.links.map((_l, n) => this.link(t, issue, n, "detail"))))))
      .child(line("blockers", issue.blocker_mode === "any" ? "any — one must finish as done" : "all — every blocker must finish as done"))
      .when(issue.blocked_by.length > 0, (el) => el.child(edges("blockers", issue.blocked_by)))
      .when(issue.blocks.length > 0, (el) => el.child(edges("blocks", issue.blocks)))
      .child(this.prompt?.id === issue.id ? this.promptBox(t) : this.actions(t, issue))
      .when(Boolean(d?.failed), (el) => el.child(div().text_size(11.5).text_color(t.blocked).child(d.failed)))
      .children((d?.tags ?? issue.tags ?? []).map((tag) => section(`Tag · ${tag}`,
        this.data?.tags?.[tag] ?? "Definition removed. This assignment is retained until explicitly removed.")))
      .children(content?.kind === "fields"
        ? content.fields.map((name) => section(name, content.answers[name], mentions?.answers[name]))
        : legacy ? [section("Description", legacy, mentions?.description)] : [])
      .when(notes.length > 0, (el) => el.child(v_flex().gap(6)
        .child(div().text_size(11).text_color(t.dim).child("Notes"))
        .children(notes.map((n) => v_flex().gap(1).pl(8).border_l(2).border_color(t.border)
          .child(div().text_size(10.5).text_color(t.dim).child(`${short(n.actor)} · ${ago(n.at, now)} ago`))
          .child(div().text_size(12).text_color(t.muted).child(this.prose(t, `note-${issue.id}-${n.seq}`, n.body, noteMentions?.get(n.seq))))))))
      .when(events.length > 0, (el) => el.child(v_flex().gap(2)
        .child(div().text_size(11).text_color(t.dim).child("Timeline"))
        .children(events.map((e) => h_flex().gap(6).text_size(11)
          .child(div().w(32).flex_none().text_color(t.dim).child(ago(e.at, now)))
          .child(div().flex_none().max_w(90).truncate().text_color(t.dim).child(short(e.actor)))
          .child(div().flex_1().min_w(0).truncate().text_color(t.muted).child(eventText(e)))))));
  }

  queueChip(t, now) {
    const queue = this.data?.queue;
    if (!queue) return null;
    const failure = queue.last_failure;
    const detail = [
      `Queue intent ${queue.enabled ? "enabled" : "disabled"} · observed ${queue.status}`,
      queue.runner ? `runner pid ${queue.runner.pid} on ${queue.runner.host}` : null,
      failure ? `Last failure at ${failure.at}: ${failure.message}` : null,
      failure ? `${failure.consecutive_failures} consecutive failures` : null,
      failure?.exit != null ? `exit ${failure.exit}` : null,
      failure?.signal != null ? `signal ${failure.signal}` : null,
      failure?.next_retry_at ? `Restart ${countdown(failure.next_retry_at, now)} (${failure.next_retry_at})` : null,
    ].filter(Boolean).join("\n");
    const tone = queue.status === "working" || queue.status === "restarting" ? t.working
      : queue.status === "running" ? t.done : queue.status === "down" ? t.blocked : t.dim;
    return div().id("queue-status").flex_none().text_size(10.5).text_color(tone)
      .tooltip(detail).child(`queue ${queue.status}`);
  }

  queueControls(t) {
    if (!this.data?.queue || !this.context?.dir) return null;
    return h_flex().id("queue-controls").flex_none().gap(3).items_center().flex_wrap()
      .child(this.button(t, "queue-start", "Start checks", (cx) => this.act(cx, "queue start", ["queue", "start"]),
        { tip: "Enable queue intent and start or adopt supervision for executable waiting gates; check observed status for a live runner. Manual waits have no handler. Non-ID passes may also clean up eligible closed-as-done resources. Worker admissions are independent." }))
      .child(this.button(t, "queue-stop", "Stop checks", (cx) => {
        if (this.confirmed("queue-stop", cx)) this.act(cx, "queue stop", ["queue", "stop"]);
      }, { danger: true, tip: "Disable queue intent and stop verified local runners; remote runners stop at a disabled boundary. Enabled worker admissions remain independent." }))
      .child(this.button(t, "queue-log", "Log", () => {
        this.reveal();
        run("terminal.open", {
          argv: ["env", `TRK_HOME=${this.context.dir}`, "trk", "queue", "log", "-f"],
          folder: this.context.dir, place: "down", name: "Queue log",
        });
      }, { tip: "Follow trk queue log in a pane below" }));
  }

  header(t, title, now) {
    const c = this.data?.counts;
    const runner = this.data?.queue_runner;
    const schedule = runner ? [
      runner.next_pass_at ? `next pass ${countdown(runner.next_pass_at, now)}` : "next pass pending",
      runner.pause_seconds != null ? `every ${runner.pause_seconds}s` : null,
      `runner pid ${runner.pid}`,
    ].filter(Boolean).join(" · ") : "no runner";
    const queue = this.queueChip(t, now);
    const reapable = this.data?.issues.some((i) => i.attention.some((a) => a.startsWith("session ended")));
    return h_flex().min_h(40).py(4).flex_wrap().flex_none().px(12).gap(8).items_center().border_b(1).border_color(t.border)
      .child(div().flex_1().min_w(0).truncate().font_semibold().text_color(t.foreground).child(title))
      .when(Boolean(queue), (el) => el.child(queue))
      .when(Boolean(this.data), (el) => el.child(div().id("check-schedule").flex_none().text_size(10.5).text_color(t.dim)
        .when(!runner && this.data?.issues.some((i) => hasCheck(i.waiting)), (el) => el.tooltip("Executable waiting checks have no queue runner. Start checks in Automation. Manual waits need a human decision."))
        .child(schedule)))
      .when(Boolean(c), (el) => el.child(div().flex_none().text_size(10.5).text_color(t.dim).child(`${c.closed} closed`)))
      .when(reapable, (el) => el.child(this.button(t, "reap", "Reap", (cx) => { if (this.confirmed("reap", cx)) this.act(cx, "reap", ["reap"]); }, { tip: "Release the claims of ended sessions" })))
      .child(this.button(t, "new", "New", (cx) => { this.ask({ kind: "create" }); cx.notify(); }, { tip: "New issue (c)" }));
  }

  sortRow(t) {
    return h_flex().id("sort").min_h(28).py(4).flex_wrap().flex_none().px(8).gap(2).items_center().text_size(10.5).text_color(t.dim)
      .child(div().flex_none().mr(2).child("Sort"))
      .children(SORT_ORDER.map((key) => {
        const active = key === this.sort.key;
        return h_flex().id(`sort-${key}`).h(20).px(4).flex_none().items_center().rounded(4)
          .when(active, (el) => el.bg(t.selected).text_color(t.accent).font_semibold())
          .cursor_pointer().hover((s) => s.bg(t.hover).text_color(t.foreground))
          .tooltip("Click to sort; click again to reverse (o: next key, O: reverse)")
          .on_click((_e, cx) => { cx.stop_propagation(); this.sortBy(key, cx); })
          .child(`${SORT_KEYS[key].label}${active ? this.sort.desc ? " ↓" : " ↑" : ""}`);
      }))
      .child(h_flex().id("group-epic").h(20).ml(6).px(4).flex_none().items_center().rounded(4)
        .when(this.group === "epic", (el) => el.bg(t.selected).text_color(t.accent).font_semibold())
        .cursor_pointer().hover((s) => s.bg(t.hover).text_color(t.foreground))
        .tooltip("Toggle grouping by epic (e)")
        .on_click((_e, cx) => { cx.stop_propagation(); this.toggleGrouping(cx); })
        .child(`Group: ${this.group === "epic" ? "Epic" : "Off"}`));
  }

  repositoryLabel(repo) {
    if (!repo) return "No repository";
    const name = repositoryName(repo);
    return this.collisions?.has(name) ? repositoryPath(repo) : name;
  }

  filterRow(t) {
    const { repository, epic, tag, text } = this.filters;
    const repos = this.data?.repositories ?? [];
    const selected = repository ? this.repoById?.get(repository) : null;
    const menu = this.filterMenu;
    const catalog = this.data?.tags ?? {};
    const names = menu === "epic"
      ? [...new Set((this.data?.issues ?? []).map((i) => i.epic ?? ""))].sort()
      : menu === "repository" ? [null, "", ...repos.map((repo) => repo.id)]
      : menu === "tag" ? [...new Set([...Object.keys(catalog), ...(this.data?.issues ?? []).flatMap((i) => i.tags ?? []), ...(tag ? [tag] : [])])].sort() : [];
    const control = (key, label, value) => h_flex().min_w(0).gap(3).items_center()
      .child(this.button(t, `filter-${key}`, `${label}: ${value === null ? "All" : value.length > 24 ? value.slice(0, 23) + "…" : value || "No epic"}`, (cx) => {
        this.filterMenu = menu === key ? null : key; cx.notify();
      }, { primary: value !== null, tip: value ?? `Filter by ${label.toLowerCase()}` }))
      .when(value !== null, (el) => el.child(this.button(t, `clear-${key}`, "×", (cx) => this.setFilter(key, null, cx), { tip: `Clear only ${label.toLowerCase()} filter` })));
    return v_flex().id("filters").min_w(0).flex_none().px(8).py(4).gap(4)
      .child(h_flex().min_w(0).flex_wrap().gap(6).items_center()
        .child(control("repository", "Repository", repository === null ? null : selected ? repositoryPath(selected) : repository || "No repository"))
        .child(control("epic", "Epic", epic))
        .child(control("tag", "Tag", tag))
        .child(this.button(t, "filter-text", text ? `Issue: ${text.length > 24 ? text.slice(0, 23) + "…" : text}` : "Issue: All", (cx) => { this.ask({ kind: "filter" }); cx.notify(); }, { tip: text || "Filter by issue ID or title" }))
        .when(Boolean(text), (el) => el.child(this.button(t, "clear-text", "×", (cx) => this.setFilter("text", "", cx), { tip: "Clear only issue filter" }))))
      .when(Boolean(menu), (el) => el.child(v_flex().id("filter-options").min_w(0).max_h(160).gap(3).overflow_y_scrollbar()
        .when(!names.length, (el) => el.child(div().text_color(t.dim).child(menu === "tag" ? "No tags defined." : "No epics.")))
        .children(names.map((name) => div().id(`filter-option-${menu}-${name}`).min_w(0).px(6).py(4).rounded(4).bg(t.raised)
          .text_size(11.5).text_color(t.foreground).whitespace_normal().cursor_pointer()
          .on_click((_e, cx) => { cx.stop_propagation(); this.setFilter(menu, name, cx); })
          .child(menu === "repository" ? name === null ? "All repositories" : name === "" ? "No repository"
            : repositoryPath(this.repoById.get(name)) : name || "No epic")))));
  }

  viewRow(t) {
    return h_flex().id("views").min_h(32).px(8).py(4).gap(6).flex_wrap().flex_none().items_center()
      .child(Tabs.new("view-tabs").flex().flex_row().flex_none().border_b(1).border_color(t.border).children(["issues", "queue"].map((view) =>
        Tab.new(`view-${view}`).selected(this.view === view).h(28).px(10).flex().items_center()
          .border_b(2).border_color(this.view === view ? t.accent : t.border)
          .text_size(12).font_medium().text_color(this.view === view ? t.foreground : t.muted)
          .cursor_pointer().child(view === "issues" ? "Issues" : "Automation")
          .on_click((_e, cx) => {
            cx.stop_propagation();
            this.view = view;
            this.prompt = null;
            this.confirm = null;
            this.handle.focus();
            cx.notify();
          }))));
  }

  workersView(t) {
    const workers = this.data.workers ?? [];
    const worker = this.worker();
    const at = workers.indexOf(worker);
    this.workerSlot = Math.min(this.workerSlot, Math.max(0, (worker?.attempts.length ?? 0) - 1));
    const start = Math.floor(Math.max(0, at) / 6) * 6;
    const preview = worker && this.workerPreview?.worker === worker.worker ? this.workerPreview.data : null;
    const line = (text) => div().min_w(0).whitespace_normal().text_size(11.5).text_color(t.muted).child(text);
    return v_flex().id("automation-workers").min_w(0).px(8).py(8).gap(6).flex_none()
      .child(div().font_semibold().child("Workers"))
      .child(line("j/k select worker · [/] select occupied slot · Enter open issue · s start · x pause new starts · p preview · i issues"))
      .when(!workers.length, (el) => el.child(line("No workers configured.")))
      .children(workers.slice(start, start + 6).map((w) => h_flex().id(`worker-row-${w.worker}`).min_w(0).flex_wrap().gap(6).px(6).py(5).rounded(6)
        .when(w === worker, (el) => el.bg(t.selected)).cursor_pointer().hover((s) => s.bg(t.hover))
        .on_click((_e, cx) => this.selectWorker(w.worker, cx))
        .child(div().min_w(0).whitespace_normal().font_semibold().child(w.worker))
        .child(line(`${w.occupied}/${w.slots ?? "?"} slots · ${this.workerState(w)}`))))
      .when(workers.length > 6, (el) => el.child(h_flex().gap(6).flex_wrap().items_center()
        .child(line(`${start + 1}–${Math.min(start + 6, workers.length)} of ${workers.length} workers`))
        .child(this.button(t, "workers-prev", "Previous workers", (cx) => this.moveWorker(Math.max(0, start - 6), cx)))
        .child(this.button(t, "workers-next", "Next workers", (cx) => this.moveWorker(Math.min(workers.length - 1, start + 6), cx)))))
      .when(Boolean(worker), (el) => el.child(v_flex().id("worker-detail").min_w(0).gap(6).p(8).rounded(6).border_1().border_color(t.border)
        .child(line(`Worker ${worker.worker} · ${worker.intent} · ${this.workerState(worker)}`))
        .child(line(`Selector: ${worker.query ?? "(definition removed)"}`))
        .child(line(`Occupied: ${worker.occupied}/${worker.slots ?? "?"}; available: ${worker.available}. Waiting sessions retain slots.`))
        .child(line(`Selection: ${worker.selection.decision}${worker.selection.issues.length ? ` · would start ${worker.selection.issues.join(", ")}` : ""}`))
        .when(Boolean(worker.selection.error), (el) => el.child(line(`Selector error: ${worker.selection.error?.message ?? JSON.stringify(worker.selection.error)}`)))
        .child(h_flex().gap(6).flex_wrap()
          .child(this.button(t, `worker-start-${worker.worker}`, "Start worker", (cx) => this.workerAction("start", cx), { tip: "Enable new session starts for this worker only (s; confirm)" }))
          .child(this.button(t, `worker-stop-${worker.worker}`, "Pause new starts", (cx) => this.workerAction("stop", cx), { tip: "Do not cancel sessions or waiting checks (x; confirm)" }))
          .child(this.button(t, `worker-preview-${worker.worker}`, "Preview (no launch)", (cx) => this.workerAction("preview", cx))))
        .child(line("Pausing does not cancel sessions or waiting checks. Queue controls below are independent of worker admissions; non-ID queue passes may also clean up eligible closed-as-done resources."))
        .when(Boolean(preview), (el) => el.child(line(`Preview result: ${preview.decision}; would start ${(preview.results ?? []).map((r) => r.issue).join(", ") || "none"}; nothing launched.`)))
        .child(line("Occupied slots (click to inspect the owning issue)"))
        .when(!worker.attempts.length, (el) => el.child(line("No occupied slots.")))
        .children(worker.attempts.map((a, n) => v_flex().id(`worker-slot-${a.id ?? n}`).min_w(0).p(5).gap(3).rounded(4)
          .when(n === this.workerSlot, (el) => el.bg(t.selected)).cursor_pointer().hover((s) => s.bg(t.hover))
          .on_click((_e, cx) => this.openOwnedIssue(a.issue, cx))
          .child(line(`${n === this.workerSlot ? "› " : ""}${a.issue} · ${this.slotState(a)}`))
          .child(line(a.diagnostic))))
        .child(line(worker.last_dispatch ? `Last dispatch: ${worker.last_dispatch.decision} · ${worker.last_dispatch.at}` : "Last dispatch: none recorded"))
        .children((worker.last_dispatch?.results ?? []).map((r) => line(`${r.issue}: ${r.status}${r.error?.message ? ` · ${r.error.message}` : ""}`)))
        .when(Boolean(worker.last_failure), (el) => el.child(line(`Last failure: ${worker.last_failure?.message} · ${worker.last_failure?.at}${worker.last_failure?.next_retry_at ? ` · retry ${worker.last_failure.next_retry_at}` : ""}`)))
        .child(line(worker.next_action))
        .child(line(`Log: ${worker.log_path}`))));
  }

  checkRow(t, check) {
    const expanded = this.expandedChecks.has(check.seq);
    const failed = checkNeedsAttention(check);
    const color = failed ? t.blocked : check.result === "passed" || check.result === "woken" ? t.done : t.dim;
    return v_flex().id(`check-${check.seq}`).min_w(0).flex_none().rounded(7)
      .when(this.selected === check.issue_id && this.open, (el) => el.bg(t.selected))
      .child(h_flex().id(`check-row-${check.seq}`).min_h(30).px(8).py(5).gap(7).items_center().flex_wrap().cursor_pointer().hover((s) => s.bg(t.hover))
        .tooltip("Open issue details")
        .on_click((_e, cx) => this.select(check.issue_id, cx))
        .child(div().text_size(10.5).text_color(t.dim).child(check.at.replace("T", " ").replace(/Z$/, " UTC")))
        .child(this.issueId(t, check.issue_id, `check-${check.seq}`))
        .child(div().font_semibold().text_color(color).child(failed && check.result === "woken" ? "woken (failed)" : check.result))
        .when(check.duration_ms != null, (el) => el.child(div().text_size(10.5).text_color(t.dim).child(`${check.duration_ms} ms`)))
        .child(this.button(t, `check-output-${check.seq}`, expanded ? "▾ Output" : "▸ Output", (cx) => {
          expanded ? this.expandedChecks.delete(check.seq) : this.expandedChecks.add(check.seq);
          cx.notify();
        })))
      .when(Boolean(check.wake) && check.wake.status !== "not_requested", (el) => el.child(v_flex().min_w(0).px(10).pb(6).gap(3)
        .child(div().text_size(11).text_color(failed ? t.blocked : t.dim).child(`Delivery: ${check.wake.status}`))
        .child(div().text_size(11.5).text_color(failed ? t.blocked : t.muted).child(check.wake.detail))
        .when(Boolean(check.wake.next_action), (body) => body.child(div().text_size(11.5).text_color(t.muted).child(check.wake.next_action)))))
      .when(expanded, (el) => el.child(v_flex().id(`check-output-body-${check.seq}`).min_w(0).px(10).pb(8).gap(4)
        .when(check.output_truncated, (el) => el.child(div().text_size(10.5).text_color(t.dim).child("Output truncated · showing tail")))
        .child(div().min_w(0).text_size(11.5).font_family("monospace").whitespace_normal().text_color(t.muted)
          .child(check.output || "No output."))));
  }

  upcomingRow(t, issue, now) {
    const phase = issue.waiting.phase;
    return v_flex().id(`upcoming-${issue.id}`).min_w(0).rounded(7)
      .when(this.selected === issue.id && this.open, (el) => el.bg(t.selected))
      .cursor_pointer().hover((s) => s.bg(t.hover)).tooltip("Open issue details")
      .on_click((_e, cx) => this.select(issue.id, cx))
      .child(h_flex().min_h(30).px(8).py(5).gap(7).items_center().flex_wrap()
        .child(this.issueId(t, issue.id, "upcoming"))
        .child(div().text_size(11).text_color(t.muted).tooltip(repositoryPath(issue.repository)).child(this.repositoryLabel(issue.repository)))
      .child(div().flex_1().min_w(0).whitespace_normal().text_color(t.foreground).child(issue.title))
      .child(div().text_size(10.5).text_color(phase === "stalled" ? t.blocked : phase === "running" ? t.working : t.dim)
        .child(gateSchedule(issue.waiting, this.data.queue_runner, now))))
      .child(this.waitingInfo(t, issue, "upcoming", true).px(8).pb(6));
  }

  queueView(t, now) {
    this.order = [];
    const controls = this.queueControls(t);
    const runs = this.data.condition_runs ?? [];
    const rank = { running: 0, queued: 1, scheduled: 2, stalled: 3 };
    const upcoming = this.data.issues.filter((i) => i.state === "waiting" && hasCheck(i.waiting)).sort((a, b) => {
      const x = a.waiting, y = b.waiting;
      return compare(rank[x.phase] ?? 3, rank[y.phase] ?? 3)
        || compare(x.queue_position ?? Infinity, y.queue_position ?? Infinity)
        || compare(x.eta_at ?? x.next_run_at ?? x.schedule?.next_check_at ?? "", y.eta_at ?? y.next_run_at ?? y.schedule?.next_check_at ?? "")
        || compare(a.id, b.id);
    });
    const detailUpcoming = upcoming.some((i) => i.id === this.selected);
    const shown = this.failedOnly ? runs.filter(checkNeedsAttention) : runs;
    const detailSeq = !detailUpcoming ? shown.find((r) => r.issue_id === this.selected)?.seq : null;
    const details = this.details(t, now);
    const list = v_flex().id("trk-checks").w_full().flex_1().min_w(0).min_h(0).px(6).pb(8).overflow_y_scrollbar()
      .when(this.prompt?.kind === "create", (el) => el.child(div().pt(8).child(this.promptBox(t))))
      .when(Boolean(this.error), (el) => el.child(div().p(10).text_color(t.blocked).child(this.error)))
      .child(this.workersView(t))
      .child(v_flex().id("automation-checks").min_w(0).px(8).pt(12).pb(4).gap(6).border_t(1).border_color(t.border)
        .child(div().font_semibold().child("Waiting checks"))
        .when(Boolean(this.data.queue), (el) => el.child(div().whitespace_normal().text_size(11.5).text_color(t.muted)
          .child(`Queue intent ${this.data.queue?.enabled ? "enabled" : "disabled"} · observed ${this.data.queue?.status}. Executable waiting gates only; manual waits have no handler. Non-ID passes may also clean up eligible closed-as-done resources. Worker admissions are independent.`)))
        .when(Boolean(controls), (el) => el.child(controls))
        .child(this.button(t, "queue-failed", this.failedOnly ? "Failed only: On" : "Failed only: Off", (cx) => {
          this.failedOnly = !this.failedOnly; cx.notify();
        }, { primary: this.failedOnly })))
      .child(div().id("checks-upcoming").px(8).pt(8).pb(4).font_semibold().text_color(t.foreground).child("Upcoming"))
      .when(!upcoming.length, (el) => el.child(div().px(8).py(6).text_color(t.dim).child("No upcoming gates.")))
      .children(upcoming.flatMap((issue) => [this.upcomingRow(t, issue, now), ...(!this.wide && details && issue.id === this.selected ? [details] : [])]))
      .child(div().id("checks-history").px(8).pt(8).pb(4).font_semibold().text_color(t.foreground).child("Completed"))
      .when(!shown.length, (el) => el.child(div().p(10).text_color(t.dim).child(this.failedOnly ? "No failed gate checks." : "No recorded gate checks yet.")))
      .children(shown.flatMap((r) => [this.checkRow(t, r), ...(!this.wide && details && r.seq === detailSeq ? [details] : [])]))
      .when(!this.wide && Boolean(details) && !detailUpcoming && detailSeq == null, (el) => el.child(details));
    if (!this.wide || !details) return list;
    return h_resizable("trk-checks-details").w_full().flex_1().min_h(0)
      .child(resizable_panel().size_range(280).child(v_flex().w_full().h_full().min_w(0).min_h(0).child(list)))
      .child(resizable_panel().size_range(300).child(v_flex().w_full().h_full().min_w(0).min_h(0).p(10).overflow_y_scrollbar().child(details)));
  }

  statusFooter(t) {
    return this.busy || this.status
      ? h_flex().min_h(26).flex_none().px(12).py(6).gap(8).items_center().border_t(1).border_color(t.border).text_size(11.5)
        .when(Boolean(this.busy), (el) => el.child(svg("mods/trk/spinner.svg").size(11).flex_none().text_color(t.working).spin(900)))
        .child(div().flex_1().min_w(0).whitespace_normal().text_color(this.status?.level === "error" ? t.blocked : t.muted).child(this.busy ? `${this.busy}…` : this.status.text))
      : null;
  }

  render() {
    const t = theme();
    this.want = this.location();
    if (this.context || props()?.fixedTab) {
      // Never paint another machine's data while a space switch is loading.
      if ((this.want.on ?? null) !== (this.context?.on ?? null) ||
          (this.want.fixed && !samePanel(this.want, this.context))) {
        this.data = null;
        this.detail = null;
        this.error = null;
      }
    }
    this.readSessions();
    this.publishCounts();
    this.wide = (this.size?.width ?? 0) >= WIDE;
    const now = Date.now();
    const root = v_flex().id("trk").track_focus(this.handle).on_key_down((e, cx) => this.key(e, cx))
      .on_size_change((size, cx) => { this.size = size; cx.notify(); })
      .size_full().min_h(0).bg(t.chrome).text_color(t.foreground).text_size(12.8);
    const name = this.want.on ? `Global issues · ${this.want.on}` : "Global issues";
    const repos = this.data?.repositories;
    if (this.inventory !== repos) {
      this.inventory = repos;
      const seen = new Set(["No repository"]);
      this.collisions = new Set();
      this.repoById = new Map();
      for (const repo of repos ?? []) {
        this.repoById.set(repo.id, repo);
        const name = repositoryName(repo);
        if (seen.has(name)) this.collisions.add(name);
        seen.add(name);
      }
    }
    root.child(this.header(t, name, now)).child(this.viewRow(t));
    if (this.view === "issues") root.child(this.sortRow(t)).child(this.filterRow(t));

    if (!this.data) {
      const text = this.error ?? "Reading…";
      const missing = /not installed|trk install/i.test(text);
      return root.child(v_flex().p(14).gap(8)
        .child(div().text_size(12).text_color(this.error ? t.muted : t.dim).child(text))
        .when(Boolean(this.error) && missing, (el) => el.child(div().text_size(12).text_color(t.dim).child("Run `trk install` once to initialize your user tracker."))));
    }

    if (this.view === "queue") {
      const footer = this.statusFooter(t);
      return root.child(this.queueView(t, now)).when(Boolean(footer), (el) => el.child(footer));
    }

    const issues = this.data.issues.filter((i) => this.matches(i));
    const comparator = issueComparator(this.sort);
    const groups = GROUPS.map((g) => {
      const members = issues.filter((i) => this.groupOf(i) === g.id).sort(comparator);
      const buckets = this.group === "epic" ? epicBuckets(members, this.sort) : [{ members }];
      for (const bucket of buckets) {
        if (bucket.epic === undefined) continue;
        bucket.key = JSON.stringify([g.id, bucket.epic]);
        bucket.folded = this.foldedEpics.has(bucket.key);
      }
      return { ...g, members, buckets };
    }).filter((g) => g.members.length);
    this.order = groups.flatMap((g) => this.folded.has(g.id) ? [] : g.buckets.flatMap((b) => b.folded ? [] : b.members.map((i) => i.id)));
    // Also covers refreshes and turning grouping back on around a flat-mode selection.
    if (!this.trail && (this.data.issues.some((i) => i.id === this.selected && !this.matches(i)) ||
        groups.some((g) => g.buckets.some((b) => b.folded && b.members.some((i) => i.id === this.selected))))) {
      this.selected = null;
      this.detail = null;
      this.open = false;
      this.prompt = null;
      this.confirm = null;
    }
    if (props()?.focus === "agent") setAgentOrder(groups.flatMap((g) => g.buckets.flatMap((b) => b.members)).map((i) => i.session?.terminal).filter(Boolean));
    const details = this.details(t, now);
    const inline = !this.wide && Boolean(details);
    // Share boundaries across every section. Measure the list, not the dashboard:
    // the native divider can make this pane narrow even in a wide window.
    // Reserve row/list padding, priority, gaps and the deepest rendered hierarchy.
    const indent = groups.some((g) => !this.folded.has(g.id) && g.buckets.some((b) => b.epic !== undefined)) ? EPIC_ROW_INDENT : 0;
    const available = Math.max(0, (this.listWidth ?? this.size?.width ?? 280) - 74 - indent);
    const columns = { id: Math.min(88, available * 0.20), type: Math.min(112, available * 0.22), repository: Math.min(124, available * 0.23) };

    const rows = groups.flatMap((g) => {
      const open = !this.folded.has(g.id);
      const head = h_flex().id(`group-${g.id}`).min_h(30).pt(6).px(8).gap(6).flex_none().items_center().text_size(13).font_semibold().cursor_pointer()
        .hover((s) => s.text_color(t.foreground))
        .on_click((_e, cx) => { open ? this.folded.add(g.id) : this.folded.delete(g.id); cx.notify(); })
        .child(div().min_w(0).whitespace_normal().text_color(t.foreground).child(g.label.toUpperCase()))
        .child(div().flex_none().text_size(11.5).font_medium().text_color(t[g.color] ?? t.muted).child(String(g.members.length)))
        .child(div().flex_1())
        .when(!open, (el) => el.child(div().text_color(t.muted).child("›")));
      if (!open) return [head];
      return [head, ...g.buckets.flatMap((bucket) => {
        const id = `epic-${g.id}-${JSON.stringify(bucket.epic)}`;
        const subhead = bucket.epic !== undefined
          ? [h_flex().id(id).min_h(22).px(12).gap(6).flex_none().items_center().text_size(12).font_semibold().text_color(t.foreground)
            .child(div().id(`fold-${id}`).size(20).flex_none().flex().items_center().justify_center().rounded(4)
              .cursor_pointer().hover((s) => s.bg(t.hover).text_color(t.foreground))
              .tooltip(`${bucket.folded ? "Expand" : "Collapse"} ${bucket.epic ?? "No epic"}`)
              .on_click((_e, cx) => { cx.stop_propagation(); this.toggleEpic(bucket.key, cx); })
              .child(bucket.folded ? "▸" : "▾"))
            .child(div().min_w(0).whitespace_normal().child(bucket.epic ?? "No epic"))
            .child(div().flex_none().text_size(11).font_medium().text_color(t.muted).child(String(bucket.members.length)))]
          : [];
        const indent = subhead.length ? EPIC_ROW_INDENT : 0;
        return [...subhead, ...(bucket.folded ? [] : bucket.members.flatMap((i) => (inline && i.id === this.selected ? [this.row(t, i, now, columns, indent), details] : [this.row(t, i, now, columns, indent)])))];
      })];
    });

    const list = v_flex().id("trk-list").w_full().flex_1().min_w(0).min_h(0).px(6).pb(8).gap(1).overflow_y_scrollbar()
      .on_size_change((size, cx) => {
        const width = size.width / Number(settings().zoom ?? 1);
        if (this.listWidth !== width) { this.listWidth = width; cx.notify(); }
      })
      .when(this.prompt?.kind === "create", (el) => el.child(div().pt(8).child(this.promptBox(t))))
      .when(this.prompt?.kind === "filter", (el) => el.child(div().pt(8).child(this.promptBox(t))))
      .when(Boolean(this.error), (el) => el.child(div().p(10).text_size(11.5).text_color(t.blocked).child(this.error)))
      .when(inline && !this.order.includes(this.selected), (el) => el.child(details))
      .when(issues.length === 0, (el) => el.child(div().p(10).text_size(12).text_color(t.dim).child(this.data.issues.length
        ? "No issues match these filters." : "Nothing open. New files an issue; `trk run` starts an agent on it.")))
      .children(rows);

    const footer = this.statusFooter(t);

    // Unsized panes share the initial width equally; this stable group keeps user resizing.
    const body = this.wide && details
      ? h_resizable("trk-list-details").w_full().flex_1().min_h(0)
        .child(resizable_panel().size_range(280)
          .child(v_flex().w_full().h_full().min_w(0).min_h(0).child(list)))
        .child(resizable_panel().size_range(300)
          .child(v_flex().id("trk-detail").w_full().h_full().min_w(0).min_h(0).p(10).overflow_y_scrollbar()
            .child(details)))
      : list;

    return root.child(body).when(Boolean(footer), (el) => el.child(footer));
  }
}
