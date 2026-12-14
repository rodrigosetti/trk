import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import { SourceTextModule, SyntheticModule } from "node:vm";

const source = await readFile(new URL("./main.js", import.meta.url), "utf8");

// Retain rendered content and conditional children; native checks cover styling.
class Element {
  constructor(kind) {
    this.kind = kind;
    this.nodes = [];
    return new Proxy(this, {
      get(target, key, receiver) {
        return Reflect.get(target, key, receiver) ?? (() => receiver);
      },
    });
  }
  child(node) { this.nodes.push(node); return this; }
  children(nodes) { this.nodes.push(...nodes); return this; }
  when(condition, apply) { return condition ? apply(this) : this; }
  id(value) { this.elementId = value; return this; }
  tooltip(value) { this.tooltipText = value; return this; }
  on_click(action) { this.click = action; return this; }
  selectable(value) { this.isSelectable = value; return this; }
}

function content(node) {
  if (typeof node === "string") return [node];
  return node.kind === "spinner" ? ["spinner"] : node.nodes.flatMap(content);
}

function emptyContainers(node) {
  if (typeof node === "string" || node.kind === "spinner") return 0;
  return Number(node.nodes.length === 0) + node.nodes.reduce((n, child) => n + emptyContainers(child), 0);
}

async function dashboard(state) {
  const commands = [];
  const executions = [];
  const notifications = [];
  const modules = {
    "gpui-kit": { View: class {}, div: () => new Element("div"), svg: () => new Element("spinner") },
    "gpui-base": {
      v_flex: () => new Element("column"), h_flex: () => new Element("row"),
      h_resizable: () => new Element("split"), resizable_panel: () => new Element("panel"),
      Tabs: { new: (id) => new Element("tabs").id(id) }, Tab: { new: (id) => new Element("tab").id(id) },
      InputState: { new: () => ({
        text: "", on() {}, focus() {}, set_value(text) { this.text = text; }, value() { return this.text; },
      }) },
      Input: { new: () => new Element("input") }, TextView: { markdown: (id, text) => new Element("markdown").id(id).child(text) },
    },
    herdr: {
      spaces: () => state.spaces,
      panes: () => state.panes,
      focused: () => state.focused,
      props: () => state.props,
      run: (name, args) => {
        commands.push({ name, args });
        state.run?.(name, args);
        // Both opening and selecting a mod tab move focus away from the terminal.
        if (name === "tab.new") {
          const space = state.spaces.find((s) => s.id === args.space);
          space.tabs.push({ id: "dashboard" });
          state.panes.push({ pane: "dashboard-pane", tab: "dashboard", mod: args.mod, terminal: null, cwd: null });
        }
        state.focused = { pane: "dashboard-pane" };
      },
      exec: async (command, args, options) => {
        executions.push({ command, args, options });
        if (state.exec) return state.exec(command, args, options);
        return state.output ?? { code: 0, stdout: JSON.stringify({ ok: true, data: {} }), stderr: "" };
      },
      hc: async (args) => {
        executions.push({ command: "hc", args });
        if (state.hc) return state.hc(args);
        throw new Error("Unexpected core command");
      },
      agents: () => state.agents ?? [], terminals: () => state.terminals ?? [], theme: () => ({}), settings: () => ({}),
      notify: (message) => notifications.push(message), checking: () => state.checking ?? true, shared: (key) => state.shared?.get(key),
      setShared: (key, value) => state.shared?.set(key, value), setBadge() {}, setAgentOrder: (order) => { state.agentOrder = order; },
      nextCommand: () => state.nextCommand?.() ?? new Promise(() => {}), window: () => state.window === null ? null : { visible: state.visible ?? true }, layout() {},
    },
  };
  const mod = new SourceTextModule(source);
  await mod.link((name) => {
    const exports = modules[name];
    return new SyntheticModule(Object.keys(exports), function () {
      for (const [key, value] of Object.entries(exports)) this.setExport(key, value);
    });
  });
  await mod.evaluate();
  const view = new mod.namespace.default();
  view.init({}, state.cx ?? { focus_handle: () => ({ focus() { state.hasFocus = true; }, is_focused: () => state.hasFocus ?? false }) });
  return { view, commands, executions, notifications };
}

function spaceState() {
  return {
    spaces: [
      { id: "other", active: false, folder: "/other", tabs: [{ id: "other-tab" }] },
      { id: "current", active: true, folder: "/original", machine: null, tabs: [{ id: "first" }, { id: "second" }] },
    ],
    // Deliberately not in space/tab order.
    panes: [
      { pane: "other-pane", tab: "other-tab", terminal: "t1", cwd: "/other/live" },
      { pane: "second-pane", tab: "second", terminal: "t2", cwd: "/second-project" },
      { pane: "first-pane", tab: "first", terminal: "t3", cwd: "/current-project" },
    ],
    focused: { pane: "first-pane" },
  };
}

const reply = (data, schema_version = 12) => ({ code: 0, stderr: "", stdout: JSON.stringify({ ok: true, schema_version, data }) });
const flush = async () => { for (let i = 0; i < 30; i++) await Promise.resolve(); };

async function pollingDashboard(overrides = {}) {
  let now = 100000;
  const timers = new Map();
  let redraws = 0;
  const polls = [];
  const plain = [];
  const state = { ...spaceState(), checking: false, ...overrides };
  let sendCommand;
  state.nextCommand = () => new Promise((resolve) => { sendCommand = resolve; });
  const cx = {
    focus_handle: () => ({ focus() {}, is_focused: () => false }), notify() { redraws++; },
    timer: { every: (ms, run) => timers.set(ms, run) },
    spawn: (run) => { run(cx).catch((e) => { state.failure = e; }); },
  };
  state.cx = cx;
  state.exec = async (_command, args, options) => {
    if (args.includes("--wait-change")) return new Promise((resolve, reject) => polls.push({ args, options, resolve, reject }));
    if (args.includes("whoami")) return reply({ home: "/user/.trk" });
    if (args.includes("dashboard")) {
      plain.push({ args, options });
      return reply({ issues: [], etag: "initial" });
    }
    if (args.includes("show")) return reply({ id: args[2], notes: [{ body: "fresh detail" }] });
    throw new Error(`Unexpected command: ${args}`);
  };
  const originalNow = Date.now;
  Date.now = () => now;
  const panel = await dashboard(state);
  const tick = async (ms = 300) => {
    timers.get(ms)(cx);
    await flush();
    if (state.failure) throw state.failure;
  };
  await flush();
  return {
    ...panel, state, cx, polls, plain, tick,
    get redraws() { return redraws; },
    advance: (ms) => { now += ms; },
    command: async (name) => { sendCommand(name); await flush(); },
    async close() {
      await panel.view.close();
      for (const poll of polls) poll.resolve(reply({ issues: [], etag: "closed" }));
      await flush();
      Date.now = originalNow;
      if (state.failure) throw state.failure;
    },
  };
}

test("long polls return their etag, stay single-flight, and maintain snapshots/details locally and remotely", async () => {
  for (const remote of [false, true]) {
    const state = spaceState();
    if (remote) state.spaces[1].machine = "vps";
    const h = await pollingDashboard(state);
    try {
      assert.equal(h.plain.length, 1);
      assert.equal(h.polls.length, 1);
      assert.deepEqual(h.polls[0].args, ["--json", "dashboard", "--wait-change", "initial", "--timeout", "240s"]);
      assert.equal(h.polls[0].options.timeout, 300000);
      assert.equal(h.polls[0].options.cwd, undefined);
      assert.equal(h.polls[0].options.on, remote ? "vps" : null);
      await h.tick();
      await h.tick(1000);
      assert.equal(h.polls.length, 1);
      assert.equal(h.plain.length, 1, "render ticks must not fetch snapshots");

      const id = "00001";
      h.view.selected = id;
      h.view.open = true;
      h.view.expandedChecks.add(9);
      h.view.render();
      h.polls[0].resolve(reply({
        etag: "next", issues: [{ ...sortIssues()[0], id, repository: null, attention: ["review"] }],
        condition_runs: [],
      }));
      await flush();
      assert.equal(h.polls.length, 2);
      assert.equal(h.polls[1].args.at(-3), "next");
      assert.equal(h.view.detail.notes[0].body, "fresh detail");
      assert.equal(h.view.expandedChecks.size, 0);
      assert.equal(h.view.data.issues[0].id, id);
      assert.ok(h.notifications.some((n) => n.title === `${id} needs you`));
      assert.deepEqual(h.executions.find((e) => e.args.includes("show")).args,
        ["--json", "show", id, "--with", "notes,events,deps", "--mentions"]);
      h.polls[1].resolve(reply({ etag: "removed", issues: [] }));
      await flush();
      assert.equal(h.view.selected, null);
      assert.equal(h.view.detail, null);
      assert.equal(h.view.error, null);
    } finally { await h.close(); }
  }
});

test("context switches discard old poll results and errors without overlapping polls", async () => {
  for (const fail of [false, true]) {
    const h = await pollingDashboard();
    try {
      h.view.want = { cwd: "/other-project", on: "vps" };
      await h.tick();
      assert.equal(h.plain.length, 2, "new context loads immediately");
      assert.equal(h.polls.length, 1, "old poll still owns the single-flight slot");
      if (fail) h.polls[0].reject(new Error("old context failed"));
      else h.polls[0].resolve(reply({ etag: "stale", issues: [{ id: "stale" }] }));
      await flush();
      assert.equal(h.view.error, null);
      assert.equal(h.view.context.dir, "/user/.trk");
      assert.deepEqual(h.view.data.issues, []);
      assert.equal(h.polls.length, 2);
      assert.equal(h.polls[1].options.cwd, undefined);
      assert.equal(h.polls[1].options.on, "vps");
      assert.equal(h.polls[1].args.at(-3), "initial");
    } finally { await h.close(); }
  }
});

test("hidden windows finish the current poll then pause and resume when shown", async () => {
  const h = await pollingDashboard();
  try {
    h.state.visible = false;
    h.polls[0].resolve(reply({ etag: "hidden", issues: [] }));
    await flush();
    await h.tick();
    h.advance(60000);
    await h.tick();
    assert.equal(h.polls.length, 1);
    assert.equal(h.plain.length, 1);
    h.state.visible = true;
    await h.tick();
    assert.equal(h.polls.length, 2);
    assert.equal(h.polls[1].args.at(-3), "hidden");
  } finally { await h.close(); }
  const hidden = await pollingDashboard({ visible: false });
  try {
    assert.equal(hidden.polls.length, 0);
    hidden.state.visible = true;
    await hidden.tick();
    assert.equal(hidden.polls.length, 1);
  } finally { await hidden.close(); }
});

test("poll errors surface and back off from 2 seconds to a minute, resetting on success", async () => {
  const h = await pollingDashboard();
  try {
    for (const delay of [2000, 4000, 8000, 16000, 32000, 60000, 60000]) {
      const count = h.polls.length;
      h.polls.at(-1).reject(new Error("connection lost"));
      await flush();
      assert.equal(h.view.error, "cannot run trk: connection lost");
      assert.equal(h.view.context.fallback, false);
      h.advance(delay - 1);
      await h.tick();
      assert.equal(h.polls.length, count);
      h.advance(1);
      await h.tick();
      assert.equal(h.polls.length, count + 1);
    }
    h.polls.at(-1).resolve(reply({ etag: "recovered", issues: [] }));
    await flush();
    assert.equal(h.view.error, null);
    const count = h.polls.length;
    h.polls.at(-1).reject(new Error("failed again"));
    await flush();
    h.advance(2000);
    await h.tick();
    assert.equal(h.polls.length, count + 1);
  } finally { await h.close(); }
});

test("older trk falls back to visible-only 10-second loads for that context", async () => {
  const h = await pollingDashboard();
  try {
    h.polls[0].resolve({ code: 2, stdout: "", stderr: "error: unexpected argument '--wait-change' found" });
    await flush();
    assert.match(h.view.error, /unexpected argument/);
    h.advance(9999);
    await h.tick();
    assert.equal(h.plain.length, 1);
    h.advance(1);
    await h.tick();
    assert.equal(h.plain.length, 2);
    assert.equal(h.view.error, null);
    assert.equal(h.polls.length, 1);
    h.state.visible = false;
    h.advance(10000);
    await h.tick();
    assert.equal(h.plain.length, 2);
    h.state.visible = true;
    await h.tick();
    assert.equal(h.plain.length, 3);
    h.view.want = { cwd: "/new", on: "vps" };
    await h.tick();
    assert.equal(h.polls.length, 2, "capability fallback must not leak into a new context");
  } finally { await h.close(); }
});

test("explicit refresh and writes load immediately while a poll is pending and supersede its result", async () => {
  const h = await pollingDashboard({ props: { fixedTab: true }, shared: new Map([
    ["trk-tabs.project", { space: "current", cwd: "/pinned", on: "vps", epoch: 1 }],
  ]) });
  try {
    assert.deepEqual(h.polls[0].args.slice(0, 2), ["--json", "dashboard"]);
    await h.command("refresh");
    assert.equal(h.plain.length, 2);
    assert.equal(h.polls.length, 1);
    h.polls[0].resolve(reply({ etag: "obsolete", issues: [{ id: "obsolete" }] }));
    await flush();
    assert.deepEqual(h.view.data.issues, []);
    assert.equal(h.polls[1].args.at(-3), "initial");
    const exec = h.state.exec;
    h.state.exec = (command, args, options) => args.includes("note") ? reply({}) : exec(command, args, options);
    h.view.act(h.cx, "note example", ["note", "example", "--", "new note"]);
    await flush();
    assert.equal(h.view.status.text, "note example: done");
    assert.equal(h.executions.filter((e) => e.args.at(-1) === "dashboard").length, 3);
  } finally { await h.close(); }
});

test("global dashboard follows the shown machine, not its terminal directory", async () => {
  const state = spaceState();
  const { view, executions } = await dashboard(state);
  state.spaces[1].active = false;
  state.spaces[0].active = true;
  state.spaces[0].machine = "vps";
  await view.trk(["dashboard"]);
  assert.equal(view.location().cwd, "/other/live");
  assert.equal(executions[0].options.cwd, undefined);
  assert.equal(executions[0].options.on, "vps");
});

test("a local installation selected by herdr open survives the panel and launch process boundaries", async () => {
  const state = spaceState();
  state.props = { home: "/alternate tracker" };
  const { view, executions } = await dashboard(state);
  await view.trk(["dashboard"]);
  await view.trk(["run", "001ab"]);
  assert.deepEqual(executions[0].args, ["TRK_HOME=/alternate tracker", "trk", "--json", "dashboard"]);
  assert.deepEqual(executions[1].args, ["TRK_HOME=/alternate tracker", "TRK_HERDR_SPACE=current", "trk", "--json", "run", "001ab"]);
  assert.ok(executions.every((e) => e.options.cwd === undefined && e.options.on === null));
});

test("a space without a terminal cwd uses its own folder, never another space's", async () => {
  const state = spaceState();
  state.panes = state.panes.filter((p) => p.tab === "other-tab");
  state.focused = { pane: "other-pane" };
  const { view, executions } = await dashboard(state);
  await view.trk(["dashboard"]);
  assert.equal(view.location().cwd, "/original");
  assert.equal(executions[0].options.cwd, undefined);
  state.spaces[1].folder = "";
  assert.equal(view.location().cwd, null);
});

test("working rows prefix the title once and omit empty metadata without losing links", async () => {
  const { view } = await dashboard(spaceState());
  view.agentsBy = new Map([["t3", { status: "working" }]]);
  view.panesBy = new Map();
  view.liveTerminals = new Set(["t3"]);
  const issue = {
    id: "08md2", title: "A long title that can wrap", priority: "P2", type: "code-change",
    state: "claimed", group: "running", attention: [], links: [], session: { terminal: "t3" },
  };
  const columns = { id: 88, type: 112, repository: 124 };
  const row = view.row({}, issue, Date.now(), columns);
  assert.deepEqual(content(row), ["P2", issue.id, issue.type, "No repository", "spinner", issue.title]);
  assert.equal(emptyContainers(row), 0, "a spinner-only issue must not reserve an empty metadata row");

  issue.links = [{ url: "https://example.com/pr/1", label: "Review" }, { url: "https://example.com" }];
  assert.deepEqual(content(view.row({}, issue, Date.now(), columns)),
    ["P2", issue.id, issue.type, "No repository", "spinner", issue.title, "↗", "Review", "+1"]);

  // Attention still takes precedence; other session statuses stay below the title.
  issue.links = [];
  issue.attention = ["review required"];
  assert.deepEqual(content(view.row({}, issue, Date.now(), columns)),
    ["P2", issue.id, issue.type, "No repository", issue.title, "review required"]);
  issue.attention = [];
  for (const [status, label] of [["idle", "omp idle"], ["done", "agent done"]]) {
    view.agentsBy.set("t3", { status });
    issue.session.agent = "omp";
    assert.deepEqual(content(view.row({}, issue, Date.now(), columns)),
      ["P2", issue.id, issue.type, "No repository", issue.title, label]);
  }
});

test("rendered session presence uses the recorded launcher, independently of Herdr agent reports and authority", async () => {
  const now = Date.now();
  for (const [alive, label] of [[true, "present"], [false, "absent"], [null, "unknown"]]) {
    for (const visible of [false, true]) {
      const state = { ...spaceState(), panes: [], agents: [], terminals: [] };
      if (visible) {
        state.agents.push({ address: "recorded", status: "working" });
        state.terminals.push({ address: "recorded", state: "live" });
      }
      const { view, commands } = await dashboard(state);
      const issue = { ...sortIssues()[0], state: "claimed", group: "running", session: {
        terminal: "recorded", launcher: "custom-profile", agent: "implementer", harness: "omp",
        active: true, alive, lease_until: new Date(now - 60000).toISOString(),
        diagnostics: { terminal_presence: alive, harness_ready: null, claim_authority: "expired" },
      } };
      view.data = { issues: [issue] };
      view.selected = issue.id;
      view.open = true;
      const tree = view.render();
      const detail = content(findElement(tree, `detail-${issue.id}`));
      assert.ok(detail.includes(`${label} · recorded`), `${label}, visible ${visible}`);
      assert.ok(detail.includes("readiness") && detail.includes("unknown"));
      assert.ok(detail.some((text) => text.startsWith("expired · lease ")));
      assert.equal(detail.includes("observed working in Herdr"), visible);
      assert.ok(!detail.some((text) => /terminal gone|ended|disconnected|^running$/.test(text)));
      assert.equal(Boolean(findElement(tree, `go-${issue.id}`)), visible);
      assert.ok(findElement(tree, `send-${issue.id}`), "launcher delivery does not require a Herdr pane");
      view.go(issue);
      if (visible) assert.equal(commands.at(-1).name, "terminal.peek");
      else {
        assert.equal(commands.length, 0);
        assert.match(view.status.text, new RegExp(`not visible in Herdr; recorded-launcher presence ${label}$`));
      }
      assert.equal(issue.state, "claimed", "presence and agent observations do not change lifecycle");
    }
  }
});

test("invisible Rex and tmux sessions stay unknown and waiting leases are historical without claim authority", async () => {
  for (const launcher of ["rex", "tmux"]) {
    const { view, commands } = await dashboard({ ...spaceState(), panes: [], terminals: [], agents: [] });
    const issue = { ...sortIssues()[0], state: "waiting", group: "waiting", waiting: {
      kind: "manual", pending_work: "Await a decision",
    }, session: {
      terminal: "retained-terminal", launcher, harness: "omp", active: false,
      lease_until: "2026-11-20T10:35:00Z", alive: null,
    } };
    view.data = { issues: [issue] };
    view.selected = issue.id;
    view.open = true;
    let tree = view.render();
    let detail = content(findElement(tree, `detail-${issue.id}`));
    assert.ok(detail.includes("unknown · retained-terminal"), launcher);
    assert.ok(detail.some((text) => text.startsWith("none · historical lease ")));
    assert.ok(!detail.some((text) => /terminal gone|ended|disconnected|^running$/.test(text)));
    assert.ok(findElement(tree, `resume-${issue.id}`));
    assert.ok(findElement(tree, `send-${issue.id}`));
    assert.equal(findElement(tree, `go-${issue.id}`), undefined);
    view.key({ key: "p" }, sortContext);
    assert.equal(commands.length, 0, "Peek must not target an invisible non-Herdr terminal");
    for (const [alive, label] of [[true, "present"], [false, "absent"]]) {
      issue.session.alive = alive;
      tree = view.render();
      detail = content(findElement(tree, `detail-${issue.id}`));
      assert.ok(detail.includes(`${label} · retained-terminal`), `${launcher}: ${label}`);
      assert.ok(detail.some((text) => text.startsWith("none · historical lease ")));
    }
  }
});

test("terminal presence does not imply harness readiness or resurrect a claim, and local done is only an agent report", async () => {
  const state = { ...spaceState(), panes: [], terminals: [],
    agents: [{ address: "retained", status: "done" }] };
  const { view } = await dashboard(state);
  const issue = { ...sortIssues()[0], state: "claimed", group: "running", session: {
    terminal: "retained", launcher: "rex", alive: true, active: true,
    diagnostics: { terminal_presence: null, harness_ready: false, claim_authority: "none" },
  } };
  view.data = { issues: [issue] };
  view.selected = issue.id;
  view.open = true;
  let tree = view.render();
  let detail = content(findElement(tree, `detail-${issue.id}`));
  assert.ok(detail.includes("unknown · retained"), "an explicit unknown probe must not reuse older alive data");
  assert.ok(detail.includes("not ready") && detail.includes("none"));
  assert.ok(detail.includes("observed done in Herdr"));
  assert.ok(content(findElement(tree, `row-${issue.id}`)).includes("agent done"));
  assert.ok(!detail.includes("finished"));
  issue.session.diagnostics.terminal_presence = true;
  issue.session.diagnostics.harness_ready = true;
  tree = view.render();
  detail = content(findElement(tree, `detail-${issue.id}`));
  assert.ok(detail.includes("present · retained"));
  assert.ok(detail.includes("ready") && detail.includes("none"));
});

test("unclaim failures show the CLI recovery hint in the dashboard status", async () => {
  const state = spaceState();
  const message = "04kq7 is claimed by agent:omp:s1; only the claimant may release it";
  const hint = "run `trk release 04kq7 --force` to override (recorded)";
  state.output = {
    code: 5, stderr: "",
    stdout: JSON.stringify({ ok: false, error: { code: "not_claimant", message, hint } }),
  };
  const { view } = await dashboard(state);
  let pending;
  const cx = { notify() {}, spawn: (run) => { pending = run(cx); } };
  view.act(cx, "release 04kq7", ["release", "04kq7"]);
  await pending;
  assert.equal(view.status.level, "error");
  assert.equal(view.busy, null);
  view.data = { issues: [] };
  view.folded = new Set();
  assert.ok(content(view.render()).includes(`release 04kq7: ${message}\n${hint}`));
});

test("CLI errors without hints retain their message and fallback diagnostics", async () => {
  const state = spaceState();
  const { view } = await dashboard(state);
  for (const [stdout, stderr, expected] of [
    [JSON.stringify({ ok: false, error: { message: "not claimed" } }), "", "not claimed"],
    [JSON.stringify({ ok: false, error: "legacy error" }), "", "legacy error"],
    ["", "permission denied\n", "permission denied"],
    ["invalid output\n", "", "invalid output"],
    ["", "", "trk exited 5"],
  ]) {
    state.output = { code: 5, stdout, stderr };
    await assert.rejects(view.trk(["release", "04kq7"]), { message: expected });
  }
});

test("current CLI renders notes, closes issues, releases claims and resumes sessions only with human authorization", async () => {
  const repo = fileURLToPath(new URL("../../../", import.meta.url));
  const target = resolve(repo, process.env.CARGO_TARGET_DIR ?? "target");
  execFileSync("cargo", ["build", "--locked", "-p", "trk-cli", "--target-dir", target], { cwd: repo, stdio: "pipe" });
  const temporary = join(target, "tmp");
  await mkdir(temporary, { recursive: true });
  const folder = await mkdtemp(join(temporary, "trk-herdr-contract-"));
  try {
    const home = join(folder, "home");
    await mkdir(home);
    execFileSync("git", ["init", "-q"], { cwd: folder, stdio: "pipe" });
    const env = {
      ...process.env, HOME: home, TRK_USER_DIR: join(folder, "user"),
      TRK_ACTOR: "human:dashboard@example.com", TRK_NOW: "2026-11-20T10:00:00Z",
    };
    delete env.TRK_DIR;
    env.TRK_HOME = join(folder, ".trk");
    delete env.TRK_RUN_ID;
    delete env.TRK_AUTHORITY_GENERATION;
    const cli = (args) => execFileSync(join(target, "debug", "trk"), args, { cwd: folder, env, encoding: "utf8" });
    const manifest = join(folder, "contract.toml");
    await writeFile(manifest, `schema = 2
[exports.compositions]
local = "compositions.local"
[compositions.local]
default_type = "task"
types = { task = "types.task", bug = "types.bug", research = "types.research" }
routes = { task = { agent = "agents.contract", workflow = "workflows.notes" }, bug = { agent = "agents.contract", workflow = "workflows.notes" }, research = { agent = "agents.contract", workflow = "workflows.notes" } }
compute = { default = "compute.contract" }
[types.task]
repository = "optional"
fields = []
[types.bug]
fields = ["reproduction", "acceptance"]
[types.research]
fields = []
[agents.contract]
instructions = ["prompts.contract"]
tools = { mode = "unrestricted" }
integrations = {}
[prompts.contract]
source = "inline"
text = "Offline dashboard contract: {{ issue.title }}"
[workflows.notes]
workspace = "repository_or_session"
deliverable = "notes"
[compute.profiles.contract]
harness = "harnesses.contract"
model = "contract"
[harnesses.contract]
command = "/bin/sh"
args = ["-c", "exit 0"]
tool_policy = { unrestricted = [] }
integrations = []
briefing = "arg"
`);
    cli(["--json", "install", "--from", manifest]);
    const identity = JSON.parse(cli(["--json", "whoami"])).data;
    assert.equal(identity.db, join(folder, ".trk", "trk.db"));
    assert.match(await readFile(join(folder, ".trk", "config.toml"), "utf8"), /^schema = 2$/m);
    const legacy = "Legacy **description**\n\nSecond paragraph.\n";
    const configPath = join(folder, ".trk", "config.toml");
    const tagConfig = '\n[tags]\nmeasure-first = "Measure before changing code.\\nKeep the baseline."\nreview-carefully = "Review every affected caller."\n';
    await writeFile(configPath, await readFile(configPath, "utf8") + tagConfig);
    cli(["--json", "epic", "create", "panel-tags", "-d", "Panel acceptance fixture"]);
    const issue = JSON.parse(cli(["--json", "create", "Current CLI dashboard issue"])).data;
    const longAnswer = "## Evidence\n\n" + "Multiline **Markdown** answer with Unicode 尾.\n\n".repeat(120) + "Last line.\n";
    const fields = JSON.parse(cli(["--json", "create", "Saved sections", "--repo", ".", "--type", "bug",
      "--field", `reproduction=${longAnswer}`, "--field", "acceptance=Must preserve the original field names."])).data;
    const empty = JSON.parse(cli(["--json", "create", "Empty fields"])).data;
    cli(["--json", "edit", fields.id, "--type", "research"]);
    // Retained content snapshots are independent of today's type definition.
    // Current named-answer filing above still goes through the public CLI.
    const db = new DatabaseSync(join(folder, ".trk", "trk.db"));
    try {
      db.prepare("UPDATE issue SET content = NULL, description = ? WHERE id = ?").run(legacy, issue.id);
      db.prepare("UPDATE issue SET description = ? WHERE id = ?").run("Obsolete description", fields.id);
      db.prepare("UPDATE issue SET description = ? WHERE id = ?").run("Do not render this", empty.id);
      const save = db.prepare("UPDATE issue SET content = ? WHERE id = ?");
      save.run(JSON.stringify({
        kind: "fields", fields: ["reproduction", "acceptance"], origin: { resource: "historical.types.bug" },
        answers: { acceptance: "Must preserve the original field names.", reproduction: longAnswer },
      }), fields.id);
      save.run(JSON.stringify({ kind: "fields", fields: [], answers: {}, origin: {} }), empty.id);
    } finally { db.close(); }
    cli(["--json", "note", issue.id, "--", "Ordinary v5 note"]);
    const state = {
      ...spaceState(), props: { folder },
      exec: async (_command, args) => {
        const result = spawnSync(join(target, "debug", "trk"), args, { cwd: folder, env, encoding: "utf8" });
        if (result.error) throw result.error;
        return { code: result.status, stdout: result.stdout, stderr: result.stderr };
      },
    };
    const { view, executions } = await dashboard(state);
    const pending = [];
    const cx = { ...sortContext, spawn: (run) => { pending.push(run(cx)); } };
    const settle = async () => { while (pending.length) await pending.shift(); };
    view.context = { cwd: folder, on: null };
    view.render();
    view.load(cx);
    await settle();
    assert.equal(view.error, null, "the embedded consumer must accept the current CLI's schema");
    const tagged = JSON.parse(cli(["--json", "create", "Tagged panel issue", "--epic", "panel-tags", "--tag", "measure-first"])).data;
    const sibling = JSON.parse(cli(["--json", "create", "Epic sibling", "--epic", "panel-tags"])).data;
    const outside = JSON.parse(cli(["--json", "create", "Outside epic", "--tag", "measure-first"])).data;
    view.load(cx);
    await settle();
    const click = (id) => {
      const element = findElement(view.render(), id);
      assert.ok(element, `missing rendered control ${id}`);
      element.click({}, cx);
    };
    click("filter-epic");
    click("filter-option-epic-panel-tags");
    click("filter-tag");
    click("filter-option-tag-measure-first");
    view.render();
    assert.deepEqual(view.order, [tagged.id]);
    assert.equal(findElement(view.render(), `row-${outside.id}`), undefined);
    click("clear-tag");
    view.render();
    assert.deepEqual(new Set(view.order), new Set([tagged.id, sibling.id]));
    assert.equal(view.filters.epic, "panel-tags");
    view.select(tagged.id, cx);
    await settle();
    assert.ok(content(view.render()).includes("Measure before changing code.\nKeep the baseline."));
    click(`edit-${tagged.id}`);
    click("tag-option-review-carefully");
    click("tag-option-measure-first");
    click("prompt-cancel");
    assert.deepEqual(JSON.parse(cli(["--json", "show", tagged.id])).data.tags, ["measure-first"]);
    click(`edit-${tagged.id}`);
    click("tag-option-review-carefully");
    click("prompt-ok");
    await settle();
    assert.deepEqual(view.data.issues.find((i) => i.id === tagged.id).tags, ["measure-first", "review-carefully"]);
    click(`edit-${tagged.id}`);
    click("tag-option-measure-first");
    click("prompt-ok");
    await settle();
    click("filter-tag");
    click("filter-option-tag-measure-first");
    assert.ok(content(view.render()).includes("No issues match these filters."));
    click("clear-tag");
    view.select(tagged.id, cx);
    await settle();
    // Removing a definition must retain and explain the assignment, not hide it.
    await writeFile(configPath, (await readFile(configPath, "utf8")).replace('review-carefully = "Review every affected caller."\n', ""));
    view.load(cx);
    await settle();
    assert.ok(content(view.render()).includes("Definition removed. This assignment is retained until explicitly removed."));
    click(`edit-${tagged.id}`);
    assert.ok(content(findElement(view.render(), "tag-option-review-carefully"))[0].includes("definition removed"));
    click("tag-option-review-carefully");
    click("prompt-ok");
    await settle();
    assert.deepEqual(view.data.issues.find((i) => i.id === tagged.id).tags, []);
    view.ask({ kind: "create" });
    view.input.set_value("Created with multiple tags");
    // Restore the catalog; refresh must not reset in-progress choices.
    await writeFile(configPath, await readFile(configPath, "utf8") + 'review-carefully = "Review every affected caller."\n');
    view.load(cx);
    await settle();
    click("tag-option-measure-first");
    click("tag-option-review-carefully");
    click("prompt-ok");
    await settle();
    const createdWithTags = view.data.issues.find((i) => i.title === "Created with multiple tags");
    assert.deepEqual(createdWithTags.tags, ["measure-first", "review-carefully"]);
    assert.equal(JSON.parse(cli(["--json", "show", createdWithTags.id])).data.repository ?? null, null,
      "quick filing must not inherit the panel's checkout or active epic");
    assert.equal(view.filters.epic, "panel-tags", "creating must not discard independent filters");
    click("clear-epic");
    let tree = view.render();
    assert.ok(content(findElement(tree, `row-${issue.id}`)).includes(issue.title));
    view.select(issue.id, cx);
    await settle();
    tree = view.render();
    assert.ok(content(findElement(tree, `detail-${issue.id}`)).includes("Ordinary v5 note"));
    assert.ok(content(tree).includes("Timeline"));
    assert.equal(content(tree).some((text) => /to.agent/i.test(text)), false);
    assert.deepEqual(content(findElement(tree, `content-${issue.id}-Description`)), ["Description", legacy]);
    assert.equal(findElement(tree, `section-${issue.id}-Description`).isSelectable, true);
    for (const width of [640, 1000]) {
      view.size = { width };
      view.select(fields.id, cx);
      await settle();
      tree = view.render();
      const detail = findElement(tree, `detail-${fields.id}`);
      const texts = content(detail);
      assert.ok(texts.indexOf("reproduction") < texts.indexOf("acceptance"), "filing order, not answer-key order");
      assert.deepEqual(content(findElement(detail, `content-${fields.id}-reproduction`)), ["reproduction", longAnswer]);
      assert.deepEqual(content(findElement(detail, `content-${fields.id}-acceptance`)), ["acceptance", "Must preserve the original field names."]);
      assert.equal(findElement(detail, `section-${fields.id}-reproduction`).isSelectable, true);
      assert.equal(findElement(detail, `section-${fields.id}-acceptance`).isSelectable, true);
      assert.ok(texts.includes("research"), "changing type must retain historical fields");
      assert.equal(texts.includes("Description"), false);
      assert.equal(texts.includes("Obsolete description"), false);
      view.select(empty.id, cx);
      await settle();
      tree = view.render();
      assert.equal(content(tree).includes("Description"), false, "empty fields must not fall back to description");
      assert.equal(content(tree).includes("Do not render this"), false);
      assert.equal(content(tree).includes(longAnswer), false, "switching rows removes previous sections");
      view.select(issue.id, cx);
      await settle();
      tree = view.render();
      assert.deepEqual(content(findElement(tree, `content-${issue.id}-Description`)), ["Description", legacy]);
      assert.equal(content(tree).includes(longAnswer), false);
      assert.ok(content(tree).indexOf(legacy) < content(tree).indexOf("Notes"), "notes remain separate from saved content");
    }
    delete view.size;

    findElement(tree, `note-${issue.id}`).click({}, cx);
    view.input.set_value("Note submitted from the dashboard");
    view.submit(cx);
    await settle();
    assert.equal(view.status.text, `note ${issue.id}: done`);
    assert.ok(content(view.render()).includes("Note submitted from the dashboard"));

    cli(["--json", "claim", issue.id]);
    view.load(cx, true);
    await settle();
    const clickRelease = () => findElement(view.render(), `release-${issue.id}`).click({}, cx);
    const beforeRelease = executions.length;
    clickRelease();
    assert.deepEqual(content(findElement(view.render(), `release-${issue.id}`)), ["Release?"]);
    assert.equal(executions.length, beforeRelease, "the first click only confirms");
    clickRelease();
    clickRelease();
    await settle();
    const releases = executions.filter((e) => e.args.includes("release"));
    assert.equal(releases.length, 1, "confirmed Release dispatches once");
    assert.equal(releases[0].command, "trk");
    assert.deepEqual(releases[0].args, ["--json", "release", issue.id]);
    assert.equal(releases[0].options.cwd, undefined);
    assert.equal(view.status.text, `release ${issue.id}: done`);
    const released = JSON.parse(cli(["--json", "show", issue.id])).data;
    assert.equal(released.state, "open");
    assert.equal(released.claim, null);
    assert.equal(view.data.issues.find((i) => i.id === issue.id).state, "open");
    assert.equal(view.detail.state, "open");
    assert.equal(view.detail.claim, null);
    tree = view.render();
    assert.ok(content(findElement(tree, `detail-${issue.id}`)).some((text) => text.includes("· open ·")));
    assert.equal(findElement(tree, `release-${issue.id}`), undefined);
    assert.ok(findElement(tree, `run-${issue.id}`));

    cli(["--json", "claim", issue.id, "--as", "agent:omp:other"]);
    const claimed = JSON.parse(cli(["--json", "show", issue.id])).data;
    view.load(cx, true);
    await settle();
    clickRelease();
    clickRelease();
    await settle();
    assert.equal(view.status.level, "error");
    assert.ok(content(view.render()).includes(view.status.text));
    assert.ok(view.status.text.includes(`trk release ${issue.id} --force`));
    assert.deepEqual(JSON.parse(cli(["--json", "show", issue.id])).data, claimed);
    assert.equal(view.data.issues.find((i) => i.id === issue.id).state, "claimed");
    assert.equal(view.detail.claim.actor, claimed.claim.actor);
    assert.ok(findElement(view.render(), `release-${issue.id}`));

    // Isolated schema-2 launcher records deliveries, never user terminals.
    await writeFile(configPath, await readFile(configPath, "utf8") + `
[launcher]
use = ["contract"]
send_retries = 1
[launcher.profiles.contract]
start = ["sh", "-c", "printf '%s\\\\n' resume-terminal"]
exists = ["sh", "-c", "exit 0"]
send = ["sh", "-c", "printf '%s\\\\n%s\\\\n' \\"$0\\" \\"$1\\" >> deliveries", "{name}", "{text}"]
`);
    const waiting = JSON.parse(cli(["--json", "create", "Waiting dashboard session", "--repo", ".", "--type", "research"])).data;
    cli(["--json", "run", waiting.id]);
    const original = JSON.parse(cli(["--json", "show", waiting.id])).data.claim;
    await writeFile(join(folder, "deliveries"), "");
    for (const message of ["Continue with option B.", "--continue with 'quoted' instructions\nand a second line"]) {
      cli(["--json", "wait", waiting.id, "--force", "--reason", "Human decision"]);
      view.load(cx, true);
      await settle();
      view.select(waiting.id, cx);
      await settle();
      findElement(view.render(), `resume-${waiting.id}`).click({}, cx);
      view.input.set_value(" \n ");
      view.submit(cx);
      assert.equal(view.prompt.kind, "resume", "blank input must not authorize continuation");
      assert.equal(JSON.parse(cli(["--json", "show", waiting.id])).data.state, "waiting");

      const before = JSON.parse(cli(["--json", "show", waiting.id, "--with", "all"])).data;
      const deliveries = await readFile(join(folder, "deliveries"), "utf8");
      env.TRK_ACTOR = original.actor;
      view.input.set_value(message);
      view.submit(cx);
      await settle();
      assert.equal(view.status.level, "error");
      assert.ok(view.status.text.includes("only a human may authorize trk resume"));
      assert.deepEqual(JSON.parse(cli(["--json", "show", waiting.id, "--with", "all"])).data, before);
      assert.equal(await readFile(join(folder, "deliveries"), "utf8"), deliveries);

      env.TRK_ACTOR = "human:dashboard@example.com";
      env.TRK_NOW = "2026-11-20T10:05:00Z";
      findElement(view.render(), `resume-${waiting.id}`).click({}, cx);
      view.input.set_value(`  ${message}  `);
      view.submit(cx);
      await settle();
      assert.equal(view.status.text, `resume ${waiting.id}: done`);
      const resumed = JSON.parse(cli(["--json", "show", waiting.id, "--with", "all"])).data;
      assert.equal(resumed.state, "claimed");
      assert.equal(resumed.waiting, null);
      assert.equal(resumed.claim.actor, original.actor);
      assert.equal(resumed.claim.terminal, original.terminal);
      assert.equal(resumed.claim.lease_until, "2026-11-20T10:35:00Z");
      assert.equal(resumed.wake_count, before.wake_count);
      assert.ok(resumed.notes.some((note) => note.actor === env.TRK_ACTOR && note.body.includes(message)));
      const delivered = (await readFile(join(folder, "deliveries"), "utf8")).slice(deliveries.length);
      assert.ok(delivered.startsWith(`${original.terminal}\n[trk-delivery source=human-resume actor="human:dashboard@example.com"]\n`));
      assert.ok(delivered.endsWith(`\n\n${message}\n[/trk-delivery]\n`));
    }

    for (const reason of ["done", "abandoned"]) {
      for (const text of ["", "--outcome='quoted' text\nand a second line"]) {
        const closing = JSON.parse(cli(["--json", "create", `Close as ${reason} ${text ? "with" : "without"} a note`])).data;
        view.load(cx, true);
        await settle();
        view.select(closing.id, cx);
        await settle();
        findElement(view.render(), `close-${closing.id}`).click({}, cx);
        view.input.set_value(text);
        findElement(view.render(), reason === "abandoned" ? "prompt-abandon" : "prompt-ok").click({}, cx);
        await settle();
        assert.equal(view.status.text, `close ${closing.id} (${reason}): done`);
        const command = executions.filter((e) => e.args.includes("close")).at(-1);
        assert.deepEqual(command.args, [
          "--json", "close", closing.id,
          ...(reason === "abandoned" ? ["--abandoned"] : []),
          ...(text ? [`--message=${text}`] : []),
        ]);
        const closed = JSON.parse(cli(["--json", "show", closing.id, "--with", "all"])).data;
        assert.equal(closed.state, "closed");
        assert.equal(closed.close_reason, reason);
        assert.deepEqual(closed.notes.map((note) => note.body), text ? [text] : []);
      }
    }
    // Exercise actual filing and the CLI's saved mention projection, not a
    // second client-side parser. Both issues live in the same user tracker.
    click("new");
    click("create-checkout");
    view.input.set_value("Deliberate checkout");
    click("prompt-ok");
    await settle();
    const associated = view.data.issues.find((i) => i.title === "Deliberate checkout");
    assert.equal(associated.repository.id, view.data.issues.find((i) => i.id === fields.id).repository.id);
    assert.ok(content(findElement(view.render(), `detail-${associated.id}`)).some((s) => s.includes(associated.repository.primary_root)));
    click("filter-repository");
    click(`filter-option-repository-${associated.repository.id}`);
    click("new");
    view.input.set_value("Independent filing");
    click("prompt-ok");
    await settle();
    const independent = view.data.issues.find((i) => i.title === "Independent filing");
    assert.equal(independent.repository, null);
    assert.equal(view.filters.repository, associated.repository.id);
    const prefix = "Voir déjà ";
    cli(["--json", "note", associated.id, `${prefix}#${independent.id}`]);
    cli(["--json", "close", independent.id]);
    view.load(cx);
    await settle();
    click(`row-${associated.id}`);
    await settle();
    const note = view.detail.notes.at(-1);
    click(`mention-note-${associated.id}-${note.seq}-${Buffer.byteLength(prefix)}`);
    await settle();
    assert.ok(content(findElement(view.render(), `detail-${independent.id}`)).includes(independent.title));
    click("back-detail");
    await settle();
    assert.equal(view.selected, associated.id);
    assert.equal(view.filters.repository, associated.repository.id);
    const origin = JSON.parse(cli(["--json", "show", associated.id, "--with", "deps"])).data;
    assert.deepEqual(origin.deps.blocked_by, []);
    assert.deepEqual(origin.deps.blocks, []);
    assert.equal(origin.derived.ready, true);
  } finally {
    await rm(folder, { recursive: true, force: true });
  }
});

test("incompatible dashboard or identity responses show the version warning without using their data", async () => {
  for (const command of ["dashboard", "whoami"]) {
    const state = spaceState();
    state.exec = (_command, args) => {
      if (args[1] === command) return reply(null, 11);
      return reply(args.includes("whoami") ? { home: "/user/.trk" } : { issues: [], etag: "current" });
    };
    const { view } = await dashboard(state);
    view.context = { cwd: "/current-project" };
    let pending;
    const cx = { ...sortContext, spawn: (run) => { pending = run(cx); } };
    view.load(cx);
    await pending;
    assert.equal(view.data, null);
    assert.equal(view.context.dir, undefined);
    assert.match(view.error, /version 12; the installed trk writes 11/);
    assert.ok(content(view.render()).includes(view.error));
  }
});

function findElement(node, id) {
  if (typeof node === "string") return null;
  return node.elementId === id ? node : node.nodes.map((child) => findElement(child, id)).find(Boolean);
}

test("late section reads cannot overwrite another row and untagged legacy details stay readable", async () => {
  const state = spaceState();
  const reads = [];
  state.exec = (_command, args) => new Promise((resolve) => reads.push({ id: args[2], resolve }));
  const { view } = await dashboard(state);
  view.context = { cwd: "/current-project" };
  view.data = { issues: sortIssues() };
  view.size = { width: 1000 };
  view.render();
  const pending = [];
  const cx = { ...sortContext, spawn: (run) => pending.push(run(cx)) };
  view.select("a", cx);
  view.select("b", cx);
  reads[1].resolve(reply({ id: "b", description: "Untagged legacy\n\n**body**" }));
  await pending[1];
  reads[0].resolve(reply({
    id: "a", content: { kind: "fields", fields: ["old field"], answers: { "old field": "Stale answer" }, origin: {} },
  }));
  await pending[0];
  const texts = content(view.render());
  assert.ok(texts.includes("Description"));
  assert.ok(texts.includes("Untagged legacy\n\n**body**"));
  assert.equal(texts.includes("old field"), false);
  assert.equal(texts.includes("Stale answer"), false);
});

test("Run confirmation survives refresh and dispatches once after a stale action completes", async () => {
  const state = { ...spaceState(), props: { fixedTab: true }, shared: new Map() };
  const { view, executions, notifications } = await dashboard(state);
  const pending = [];
  const cx = { ...sortContext, spawn: (run) => { pending.push(run(cx)); } };
  const pin = { space: "current", cwd: "/current-project", on: null, epoch: 1 };
  const enter = (location) => {
    state.shared.set("trk-tabs.project", location);
    const loc = view.location();
    view.context = { ...loc, key: JSON.stringify(loc), dir: "/user/.trk" };
    view.enter(view.context.dir);
  };
  enter(pin);
  let finish;
  state.exec = () => new Promise((resolve) => { finish = resolve; });
  view.act(cx, "run old", ["queue", "run", "old"]);
  enter({ ...pin, cwd: "/other-project", epoch: 2 });
  finish({ code: 5, stderr: "", stdout: JSON.stringify({
    ok: false, error: { message: "condition failed", hint: "Inspect its output" },
  }) });
  await pending.shift();
  assert.equal(view.busy, null, "an old project's completion must clear the panel's busy command");
  assert.equal(view.status, null, "stale results must not replace the new project's status");
  assert.deepEqual(notifications.map((n) => [n.title, n.body, n.level]),
    [["run old: failed", "condition failed\nInspect its output", "error"]],
    "an error after navigation must still reach the person without replacing the new project's footer");

  const issues = sortIssues();
  view.data = { issues };
  view.selected = "b";
  view.open = true;
  view.size = { width: 1000 };
  const clickRun = () => findElement(view.render(), "run-b").click({}, cx);
  clickRun();
  assert.deepEqual(content(findElement(view.render(), "run-b")), ["Run?"]);
  assert.equal(executions.length, 1, "arming must not dispatch");

  // Exercise the real snapshot/detail refresh, not just a repaint.
  state.exec = async (_command, args) =>
    reply(args.includes("dashboard") ? { issues: [...issues].reverse() } : { id: "b" });
  view.load(cx);
  await pending.shift();
  assert.deepEqual(content(findElement(view.render(), "run-b")), ["Run?"]);
  state.exec = () => new Promise((resolve) => { finish = resolve; });
  clickRun();
  clickRun();
  clickRun();
  const runs = executions.filter((e) => e.args.includes("run") && !e.args.includes("queue"));
  assert.equal(runs.length, 1);
  assert.equal(runs[0].command, "env");
  assert.deepEqual(runs[0].args, ["TRK_HERDR_SPACE=current", "trk", "--json", "run", "b"]);
  assert.equal(runs[0].options.timeout, 120000);
  assert.equal(view.confirm, null, "pending commands must not arm another launch");

  // Hiding/reopening the fixed tab changes its epoch, even in the same project.
  enter({ ...pin, cwd: "/other-project", epoch: 3 });
  finish({ code: 0, stderr: "", stdout: JSON.stringify({ ok: true, data: {} }) });
  await pending.shift();
  assert.equal(view.busy, null);
  state.exec = async (_command, args) => args.includes("run")
    ? { code: 5, stderr: "", stdout: JSON.stringify({
        ok: false, error: { message: "b is claimed, not ready", hint: "Refresh before retrying" },
      }) }
    : reply(args.includes("dashboard") ? { issues } : { id: "b" });
  clickRun();
  clickRun();
  await pending.shift();
  await pending.shift();
  assert.equal(view.status.level, "error");
  assert.ok(content(view.render()).includes("run b: b is claimed, not ready\nRefresh before retrying"));
});

test("Run confirmation cancels with selection or details and respects refreshed eligibility", async () => {
  const { view, executions } = await dashboard(spaceState());
  view.data = { issues: sortIssues() };
  view.selected = "b";
  view.open = true;
  view.detail = { id: "b" };
  const clickRun = (id) => findElement(view.render(), `run-${id}`).click({}, sortContext);
  clickRun("b");
  view.select("c", sortContext, false);
  view.select("b", sortContext, false);
  view.open = true;
  clickRun("b");
  assert.deepEqual(content(findElement(view.render(), "run-b")), ["Run?"]);
  view.hideDetail(sortContext);
  view.open = true;
  clickRun("b");
  assert.equal(executions.length, 0, "reopening details needs fresh confirmation");
  for (const state of ["claimed", "waiting", "closed"]) {
    view.data.issues[1].state = state;
    assert.equal(findElement(view.render(), "run-b"), undefined);
  }
  view.data.issues[1].state = "open";
  view.data.issues[1].blocked_by = [{ id: "blocker", state: "open", title: "blocker" }];
  assert.equal(findElement(view.render(), "run-b"), undefined);
  view.data.issues[1].blocked_by[0].state = "closed";
  view.data.issues[1].blocked_by[0].close_reason = "abandoned";
  assert.equal(findElement(view.render(), "run-b"), undefined);
  view.data.issues[1].blocked_by[0].close_reason = "done";
  assert.ok(findElement(view.render(), "run-b"));
  const issue = view.data.issues[1];
  issue.blocked_by.push({ id: "alternative", state: "closed", close_reason: "abandoned", title: "alternative" });
  assert.equal(findElement(view.render(), "run-b"), undefined);
  issue.blocker_mode = "any";
  assert.ok(findElement(view.render(), "run-b"));
  issue.blocked_by[0].state = "open";
  issue.blocked_by[0].close_reason = null;
  assert.equal(findElement(view.render(), "run-b"), undefined);
});

function sortIssues() {
  return [
    ["a", "P1", 3, 1, "research"],
    ["b", "P0", 4, 2, "bug"],
    ["c", "P1", 1, 4, "ops"],
    ["d", "P2", 2, 3, "change"],
  ].map(([id, priority, created, updated, type]) => ({
    id, priority, type, title: id, group: "ready", state: "open", attention: [],
    created_at: `2026-11-0${created}T00:00:00Z`, updated_at: `2026-11-0${updated}T00:00:00Z`,
    links: [], blocked_by: [], blocks: [], session: { terminal: `t-${id}` },
  }));
}

const sortContext = { notify() {}, stop_propagation() {} };

test("tag filters compose with issue search; empty catalogs and long orphan names remain usable", async () => {
  const { view, commands, executions } = await dashboard(spaceState());
  const longTags = ["a-very-long-tag-name-".repeat(5), "another-long-tag-name-".repeat(5)];
  const issues = sortIssues();
  issues[0].tags = longTags;
  issues[0].links = [{ url: "https://example.com/review", label: "Review" }];
  view.data = { issues, tags: {} };
  view.context = { dir: "/user/.trk", cwd: "/current-project" };
  const click = (id) => findElement(view.render(), id).click({}, sortContext);
  for (const width of [280, 640, 1000]) {
    view.size = { width };
    view.selected = "a";
    view.detail = { id: "a", tags: longTags };
    view.open = true;
    const tree = view.render();
    for (const tag of longTags) assert.equal(findElement(tree, `tag-row-a-${tag}`).tooltipText, tag);
    assert.ok(findElement(tree, "copy-row-a"));
    assert.ok(findElement(tree, "link-row-a-0"));
    assert.ok(findElement(tree, "edit-a"));
    assert.ok(content(tree).includes("Definition removed. This assignment is retained until explicitly removed."));
  }
  click(`tag-row-a-${longTags[0]}`);
  view.ask({ kind: "filter" });
  view.input.set_value("A");
  view.submit(sortContext);
  view.render();
  assert.deepEqual(view.order, ["a"]);
  click("clear-tag");
  assert.equal(view.filters.text, "A");
  view.render();
  assert.deepEqual(view.order, ["a"]);
  click("clear-text");
  view.ask({ kind: "create" });
  assert.ok(content(view.render()).includes("No tags defined."));
  click("prompt-cancel");
  assert.equal(executions.length, 0);
  click("edit-a");
  click("prompt-editor");
  assert.equal(commands.at(-1).name, "terminal.open");
  assert.deepEqual(commands.at(-1).args.argv, ["env", "TRK_HOME=/user/.trk", "trk", "edit", "a"]);
});

test("global issue controls retain blockers, original mentions and URLs across filters, navigation and refresh", async () => {
  for (const width of [410, 1000]) {
    const state = spaceState();
    const { view, executions, commands } = await dashboard(state);
    const a = { id: "repo-a", label: "api", primary_root: "/one/api" };
    const b = { id: "repo-b", label: null, primary_root: "/two/api" };
    const unused = { id: "repo-c", label: "other", primary_root: "/work/archive" };
    const url = "https://example.org/results#00004";
    const blocked = { ...sortIssues()[0], id: "00001", title: "Origin", repository: a, group: "blocked",
      links: [{ url, label: "Artifact" }], blocked_by: [{ id: "00002", repository: b, title: "Prerequisite", state: "open" }] };
    const other = { ...sortIssues()[1], id: "00002", title: "Prerequisite", repository: b };
    const standalone = { ...sortIssues()[2], id: "00003", title: "Standalone", repository: null };
    const closed = { ...sortIssues()[3], id: "00004", title: "Old plan", state: "closed", repository: unused };
    const snapshot = { issues: [blocked, other, standalone], repositories: [a, b, unused] };
    const legacy = "See #00002; https://example.org/results#00004";
    const historical = "../old:old-id-404";
    const unknown = "copy:old-id-404";
    const note = `尾 ${historical} ${unknown}`;
    const byId = {
      [blocked.id]: { ...blocked, description: legacy, notes: [{ seq: 7, body: note }],
        mentions: {
          description: [{ start: 4, end: 10, id: other.id, resolved: true }], answers: {},
          notes: [{ seq: 7, mentions: [
            { start: 4, end: 4 + historical.length, id: closed.id, text: historical, resolved: true },
            { start: 5 + historical.length, end: Buffer.byteLength(note), id: "old-id-404", text: unknown, resolved: false, error: "Ambiguous source" },
          ] }],
        } },
      [other.id]: { ...other, content: { kind: "fields", fields: ["scope"], answers: { scope: "Revisit #00004" } },
        mentions: { description: [], answers: { scope: [{ start: 8, end: 14, id: closed.id, resolved: true }] }, notes: [] } },
      [closed.id]: closed,
    };
    const pending = [], opened = [];
    const cx = { ...sortContext, open_url: (value) => opened.push(value), spawn: (run) => pending.push(run(cx)) };
    const settle = async () => { while (pending.length) await pending.shift(); };
    const click = async (id) => {
      const control = findElement(view.render(), id);
      assert.ok(control, id);
      control.click({}, cx);
      await settle();
    };
    state.exec = (_command, args) => {
      if (args.includes("dashboard")) return reply(snapshot);
      if (args.includes("show")) return reply(byId[args[2]]);
      if (args.includes("run")) return reply({});
      throw new Error(`Unexpected command: ${args}`);
    };
    view.context = { ...view.location(), dir: "/personal/tracker", revision: 0 };
    view.size = { width };
    view.load(cx);
    await settle();
    await click("group-blocked");
    assert.deepEqual(content(findElement(view.render(), "repository-row-00001")), ["api · /one/api"]);
    assert.deepEqual(content(findElement(view.render(), "repository-row-00002")), ["api · /two/api"]);
    assert.deepEqual(content(findElement(view.render(), "repository-row-00003")), ["No repository"]);
    await click("filter-repository");
    assert.ok(content(findElement(view.render(), "filter-options")).includes("other · /work/archive"));
    await click("filter-option-repository-");
    view.render();
    assert.deepEqual(view.order, [standalone.id]);
    await click("filter-repository");
    await click("filter-option-repository-repo-a");
    await click("row-00001");
    let tree = view.render();
    assert.deepEqual(view.order, [blocked.id]);
    assert.equal(findElement(tree, "run-00001"), undefined);
    assert.ok(content(findElement(tree, "edge-blockers-00002")).includes("api · /two/api"));
    assert.deepEqual(content(findElement(tree, "section-00001-Description")), [legacy]);
    assert.deepEqual(content(findElement(tree, "note-00001-7")), [note]);
    await click("link-detail-00001-0");
    assert.deepEqual(opened, [url]);
    const reads = executions.length;
    await click(`mention-note-00001-7-${5 + historical.length}`);
    assert.ok(content(view.render()).includes(`${unknown}: Ambiguous source`));
    assert.equal(executions.length, reads, "unknown old keys must not be retried as issue IDs");
    await click("mention-note-00001-7-4");
    assert.ok(content(view.render()).includes("Old plan"));
    await click("back-detail");
    await click("mention-section-00001-Description-4");
    assert.ok(findElement(view.render(), "detail-00002"));
    await click("mention-section-00002-scope-8");
    byId[closed.id].title = "Refreshed plan";
    b.primary_root = "/moved/api";
    await view.readDashboard(cx, view.context, view.context.revision, ["dashboard", "--wait-change", "before"]);
    assert.ok(content(view.render()).includes("Refreshed plan"));
    await click("back-detail");
    assert.ok(content(findElement(view.render(), "detail-00002")).includes("api · /moved/api"));
    view.key({ key: "escape" }, cx);
    await settle();
    tree = view.render();
    assert.deepEqual(view.order, [blocked.id]);
    assert.ok(content(findElement(tree, "edge-blockers-00002")).includes("api · /moved/api"));
    assert.ok(executions.every((e) => e.args.includes("dashboard") || e.args.includes("show")), "navigation is read-only");
    await click("edge-blockers-00002");
    await click("run-00002");
    await click("run-00002");
    const launch = executions.find((e) => e.args.includes("run"));
    assert.deepEqual(launch.args, ["TRK_HERDR_SPACE=current", "trk", "--json", "run", other.id]);
    assert.equal(launch.options.cwd, undefined);
    await click("new");
    await click("create-checkout");
    await click("prompt-editor");
    assert.deepEqual(commands.at(-1).args.argv, ["env", "TRK_HOME=/personal/tracker", "trk", "create", "--repo", "/current-project"]);
    await click("new");
    await click("create-checkout");
    await click("create-none");
    await click("prompt-editor");
    assert.deepEqual(commands.at(-1).args.argv, ["env", "TRK_HOME=/personal/tracker", "trk", "create"]);
    await click("filter-repository");
    await click("filter-option-repository-null");
    view.render();
    assert.deepEqual(new Set(view.order), new Set([blocked.id, other.id, standalone.id]));
  }
});

test("default priority order matches the dashboard's priority then oldest-first order", async () => {
  const { view } = await dashboard(spaceState());
  const issues = sortIssues();
  view.data = { issues };
  view.render();
  assert.deepEqual(view.order, ["b", "c", "a", "d"]);
  assert.deepEqual(view.data.issues.map((i) => i.id), ["a", "b", "c", "d"], "rendering must not reorder the snapshot");
});

for (const [key, expected, reversed] of [
  ["priority", ["b", "c", "a", "d"], ["d", "c", "a", "b"]],
  ["updated", ["c", "d", "b", "a"], ["a", "b", "d", "c"]],
  ["created", ["c", "d", "a", "b"], ["b", "a", "d", "c"]],
  ["type", ["b", "d", "c", "a"], ["a", "c", "d", "b"]],
]) {
  test(`${key} prop and button use natural direction, then flip only that key`, async () => {
    for (const reverse of [false, true]) {
      const state = { ...spaceState(), props: { sort: `${reverse ? "-" : ""}${key}` } };
      const { view } = await dashboard(state);
      view.data = { issues: sortIssues() };
      view.render();
      assert.deepEqual(view.order, reverse ? reversed : expected);
      view.sortBy(key, sortContext);
      view.render();
      assert.deepEqual(view.order, reverse ? expected : reversed);
      // Returning from a different key resets to natural, not its last direction.
      view.sortBy(key === "type" ? "created" : "type", sortContext);
      view.sortBy(key, sortContext);
      view.render();
      assert.deepEqual(view.order, expected);
    }
  });

  test(`${key} ties retain ascending priority, creation time and id in both directions`, async () => {
    const { view } = await dashboard({ ...spaceState(), props: { sort: key } });
    const issues = [
      ["z", "P1", 3], ["b", "P1", 2], ["a", "P1", 2], ["urgent", "P0", 4],
    ].map(([id, priority, day]) => ({
      ...sortIssues()[0], id, priority, created_at: `2026-11-0${day}T00:00:00Z`,
    }));
    // Force equal primary values; the remaining fields exercise the fixed tie-breaks.
    if (key === "priority") issues.forEach((i) => { i.priority = "P1"; });
    if (key === "created") issues.forEach((i) => { i.created_at = "2026-11-01T00:00:00Z"; });
    const expected = key === "priority" ? ["a", "b", "z", "urgent"] : ["urgent", "a", "b", "z"];
    view.data = { issues };
    view.render();
    assert.deepEqual(view.order, expected);
    view.sortBy(key, sortContext);
    view.data = { issues: [...issues].reverse() };
    view.render();
    assert.deepEqual(view.order, expected);
  });
}

test("invalid sort props fall back to priority without throwing", async () => {
  for (const sort of [undefined, null, "", "-", "Updated", "--type", "unknown", "toString", "__proto__", 1, {}]) {
    const { view } = await dashboard({ ...spaceState(), props: { sort } });
    view.data = { issues: sortIssues() };
    view.render();
    assert.deepEqual(view.order, ["b", "c", "a", "d"]);
    assert.deepEqual(view.sort, { key: "priority", desc: false });
  }
});

test("sort row buttons and keyboard cycle, reverse and respect prompts and modifiers", async () => {
  const { view } = await dashboard(spaceState());
  view.data = { issues: sortIssues() };
  let tree = view.render();
  assert.equal(content(findElement(tree, "sort-priority")).join(""), "Priority ↑");
  findElement(tree, "sort-updated").click({}, sortContext);
  tree = view.render();
  assert.deepEqual(view.order, ["c", "d", "b", "a"]);
  assert.equal(content(findElement(tree, "sort-updated")).join(""), "Updated ↓");
  findElement(tree, "sort-updated").click({}, sortContext);
  view.render();
  assert.deepEqual(view.order, ["a", "b", "d", "c"]);

  // With no selection, the shortcuts still work and wrap in registry order.
  for (const [key, desc] of [["created", false], ["type", false], ["priority", false], ["updated", true]]) {
    view.key({ key_char: "o" }, sortContext);
    assert.deepEqual(view.sort, { key, desc });
  }
  view.key({ key_char: "O" }, sortContext);
  view.render();
  assert.deepEqual(view.order, ["a", "b", "d", "c"]);
  for (const modifiers of [{ control: true }, { platform: true }, { alt: true }]) {
    view.key({ key_char: "o", modifiers }, sortContext);
    view.key({ key_char: "O", modifiers }, sortContext);
  }
  view.prompt = { kind: "create" };
  view.key({ key_char: "o" }, sortContext);
  view.key({ key_char: "O" }, sortContext);
  assert.deepEqual(view.sort, { key: "updated", desc: false });
});

test("sort stays within groups and drives navigation and agent order without losing selection on refresh", async () => {
  const state = { ...spaceState(), props: { focus: "agent", sort: "updated" } };
  const { view } = await dashboard(state);
  view.context = { dir: "/user/.trk", cwd: "/current-project" };
  view.enter(view.context.dir);
  const issues = sortIssues();
  issues[0].group = "running";
  issues[3].group = "blocked";
  const attention = { ...issues[0], id: "attention", attention: ["review"], session: { terminal: "t-attention" } };
  view.data = { issues: [...issues, attention] };
  view.selected = "b";
  view.render();
  assert.deepEqual(view.order, ["attention", "a", "c", "b"]);
  assert.deepEqual(state.agentOrder, ["t-attention", "t-a", "t-c", "t-b", "t-d"]);
  view.sortBy("updated", sortContext);
  view.render();
  assert.deepEqual(view.order, ["attention", "a", "b", "c"]);
  assert.equal(view.selected, "b");
  for (const [key_char, selected] of [["j", "c"], ["k", "b"], ["g", "attention"], ["G", "c"]]) {
    view.key({ key_char }, sortContext);
    assert.equal(view.selected, selected);
  }
  state.output = reply({ issues: [...issues, attention].reverse() });
  let pending;
  const cx = { ...sortContext, spawn: (run) => { pending = run(cx); } };
  view.load(cx);
  await pending;
  view.render();
  assert.equal(view.selected, "c");
  assert.deepEqual(view.order, ["attention", "a", "b", "c"]);
  view.folded.delete("blocked");
  view.render();
  assert.deepEqual(view.order, ["attention", "a", "b", "c", "d"]);
  const { view: another } = await dashboard(spaceState());
  another.data = { issues: sortIssues() };
  another.render();
  assert.deepEqual(another.order, ["b", "c", "a", "d"], "panels must not share sort state");
});

function epicIssues() {
  const issues = sortIssues();
  for (const [index, epic] of ["Alpha", "Zulu", "Alpha", "Beta"].entries()) issues[index].epic = epic;
  return [...issues, {
    ...issues[1], id: "unassigned", epic: null, type: "aaa",
    created_at: "2026-10-31T00:00:00Z", updated_at: "2026-11-09T00:00:00Z",
    session: { terminal: "t-unassigned" },
  }];
}

function listEntries(tree) {
  return findElement(tree, "trk-list").nodes
    .filter((n) => /^(group-|epic-|row-)/.test(n.elementId))
    .map((n) => ({ id: n.elementId, text: content(n) }));
}

for (const [key, expected, reversed] of [
  ["priority", ["b", "c", "a", "d", "unassigned"], ["d", "c", "a", "b", "unassigned"]],
  ["updated", ["c", "a", "d", "b", "unassigned"], ["a", "c", "b", "d", "unassigned"]],
  ["created", ["c", "a", "d", "b", "unassigned"], ["b", "a", "c", "d", "unassigned"]],
  ["type", ["b", "d", "c", "a", "unassigned"], ["a", "c", "d", "b", "unassigned"]],
]) {
  test(`epic buckets rank by their top ${key} row in both directions, with No epic last`, async () => {
    for (const reverse of [false, true]) {
      const state = { ...spaceState(), props: { group: "epic", sort: `${reverse ? "-" : ""}${key}`, focus: "agent" } };
      const { view } = await dashboard(state);
      const issues = epicIssues();
      view.data = { issues };
      const tree = view.render();
      const order = reverse ? reversed : expected;
      assert.deepEqual(view.order, order);
      assert.deepEqual(state.agentOrder, order.map((id) => `t-${id}`));
      const entries = listEntries(tree);
      assert.deepEqual(entries.filter((n) => n.id.startsWith("row-")).map((n) => n.id), order.map((id) => `row-${id}`));
      const epics = [...new Set(order.map((id) => issues.find((i) => i.id === id).epic))];
      assert.deepEqual(entries.filter((n) => n.id.startsWith("epic-")).map((n) => n.text),
        epics.map((epic) => ["▾", epic ?? "No epic", epic === "Alpha" ? "2" : "1"]));
      assert.deepEqual(issues.map((i) => i.id), ["a", "b", "c", "d", "unassigned"], "leave snapshot order intact");
    }
  });

  test(`${key} bucket ties use epic name while row ties retain the fixed tie-break`, async () => {
    const { view } = await dashboard({ ...spaceState(), props: { group: "epic", sort: key } });
    const base = sortIssues()[0];
    const issues = [
      { ...base, id: "zulu", epic: "Zulu", priority: "P0", created_at: "2026-10-01T00:00:00Z" },
      { ...base, id: "alpha-z", epic: "Alpha" },
      { ...base, id: "alpha-a", epic: "Alpha" },
    ];
    if (key === "priority") issues.forEach((i) => { i.priority = "P1"; });
    if (key === "created") issues.forEach((i) => { i.created_at = base.created_at; });
    view.data = { issues };
    for (const reverse of [false, true]) {
      if (reverse) view.sortBy(key, sortContext);
      view.render();
      assert.deepEqual(view.order, ["alpha-a", "alpha-z", "zulu"]);
    }
  });
}

test("epic disclosures fold independently in every state, including No epic, without folding parents", async () => {
  const { view, commands } = await dashboard({ ...spaceState(), props: { group: "epic" } });
  const groups = ["attention", "running", "waiting", "ready", "blocked"];
  view.data = { issues: groups.flatMap((group) => epicIssues().map((i) => ({
    ...i, id: `${group}-${i.id}`, group,
    state: group === "running" ? "claimed" : group === "waiting" ? "waiting" : "open",
    attention: group === "attention" ? ["review"] : [],
  }))) };
  view.folded.clear();
  let tree = view.render();
  assert.deepEqual(listEntries(tree).filter((n) => n.id.startsWith("group-")).map((n) => n.text),
    ["NEEDS YOU", "IN FLIGHT", "WAITING", "READY", "BLOCKED"].map((label) => [label, "5"]));
  const all = [...view.order];
  for (const group of groups) {
    for (const epic of ["Alpha", "Zulu", "Beta", null]) {
      const header = `epic-${group}-${JSON.stringify(epic)}`;
      let stopped = false;
      findElement(tree, `fold-${header}`).click({}, { ...sortContext, stop_propagation() { stopped = true; } });
      tree = view.render();
      const hidden = view.data.issues.filter((i) => i.group === group && i.epic === epic).map((i) => i.id);
      assert.equal(stopped, true, "disclosure must not bubble to future scope navigation");
      assert.deepEqual(content(findElement(tree, header)), ["▸", epic ?? "No epic", String(hidden.length)]);
      assert.deepEqual(view.order, all.filter((id) => !hidden.includes(id)));
      for (const id of hidden) assert.equal(findElement(tree, `row-${id}`), undefined);
      findElement(tree, `fold-${header}`).click({}, sortContext);
      tree = view.render();
      assert.deepEqual(content(findElement(tree, header)), ["▾", epic ?? "No epic", String(hidden.length)]);
      assert.deepEqual(view.order, all);
    }
    findElement(tree, `group-${group}`).click({}, sortContext);
    tree = view.render();
    assert.equal(listEntries(tree).some((n) => n.id.startsWith(`epic-${group}-`) || n.id.startsWith(`row-${group}-`)), false);
    assert.equal(view.order.some((id) => id.startsWith(`${group}-`)), false);
    findElement(tree, `group-${group}`).click({}, sortContext);
    tree = view.render();
  }
  assert.deepEqual(commands, [], "folding must not navigate to an epic or agent");
});

test("all-unassigned states stay flat, while a single assigned epic still gets a header", async () => {
  const { view } = await dashboard({ ...spaceState(), props: { group: "epic" } });
  view.folded.clear();
  view.data = { issues: ["attention", "running", "waiting", "ready", "blocked"].flatMap((group) =>
    sortIssues().slice(0, 2).map((i, index) => ({
      ...i, id: `${group}-${i.id}`, group, epic: index ? null : undefined,
      attention: group === "attention" ? ["review"] : [],
    }))) };
  let tree = view.render();
  assert.deepEqual(listEntries(tree).filter((n) => n.id.startsWith("epic-")), []);
  assert.equal(content(tree).includes("No epic"), false);
  view.data.issues = [{ ...sortIssues()[0], epic: "Only epic" }];
  tree = view.render();
  assert.deepEqual(listEntries(tree).filter((n) => n.id.startsWith("epic-")).map((n) => n.text), [["▾", "Only epic", "1"]]);
});

test("flat mode shows epic tags and blocked hints identify only cross-epic blockers", async () => {
  const { view } = await dashboard(spaceState());
  const issues = epicIssues();
  const blocked = {
    ...issues[0], group: "blocked", blocked_by: [
      { id: "same", state: "open", epic: "Alpha" },
      { id: "other", state: "claimed", epic: "Beta" },
      { id: "none", state: "open", epic: null },
      { id: "closed", state: "closed", close_reason: "done", epic: "Gamma" },
    ],
  };
  view.data = { issues: [blocked, issues[4]] };
  view.folded.clear();
  let tree = view.render();
  assert.deepEqual(content(findElement(tree, "epic-row-a")), ["Alpha"]);
  assert.equal(findElement(tree, "epic-row-unassigned"), undefined);
  assert.ok(content(findElement(tree, "row-a")).includes("by same, other (Beta), none (No epic)"));
  view.toggleGrouping(sortContext);
  tree = view.render();
  assert.equal(findElement(tree, "epic-row-a"), undefined);
  assert.ok(content(findElement(tree, "row-a")).includes("by same, other (Beta), none (No epic)"));
  blocked.epic = null;
  tree = view.render();
  assert.ok(content(findElement(tree, "row-a")).includes("by same (Alpha), other (Beta), none"));
});

test("group toggle and sort preserve selection and details, and navigation skips all headers", async () => {
  const { view } = await dashboard(spaceState());
  view.data = { issues: epicIssues() };
  view.size = { width: 1000 };
  view.selected = "a";
  view.open = true;
  const detail = { id: "a" };
  view.detail = detail;
  let tree = view.render();
  assert.deepEqual(view.order, ["unassigned", "b", "c", "a", "d"]);
  assert.deepEqual(content(findElement(tree, "group-epic")), ["Group: Off"]);
  findElement(tree, "group-epic").click({}, sortContext);
  tree = view.render();
  assert.deepEqual(view.order, ["b", "c", "a", "d", "unassigned"]);
  assert.deepEqual(content(findElement(tree, "group-epic")), ["Group: Epic"]);
  assert.equal(view.selected, "a");
  assert.equal(view.detail, detail);
  assert.equal(view.open, true);
  findElement(tree, "sort-updated").click({}, sortContext);
  tree = view.render();
  assert.deepEqual(view.order, ["c", "a", "d", "b", "unassigned"]);
  assert.equal(view.selected, "a");
  assert.equal(view.detail, detail);
  assert.ok(findElement(tree, "detail-a"));
  view.key({ key_char: "e" }, sortContext);
  view.render();
  assert.deepEqual(view.order, ["unassigned", "c", "d", "b", "a"]);
  assert.equal(view.selected, "a");
  assert.equal(view.detail, detail);
  view.key({ key_char: "e" }, sortContext);
  view.render();
  view.hideDetail(sortContext);
  for (const [key_char, selected] of [["j", "d"], ["j", "b"], ["j", "unassigned"], ["k", "b"], ["g", "c"], ["G", "unassigned"]]) {
    view.key({ key_char }, sortContext);
    assert.equal(view.selected, selected);
  }
  for (const modifiers of [{ control: true }, { platform: true }, { alt: true }]) view.key({ key_char: "e", modifiers }, sortContext);
  view.prompt = { kind: "create" };
  view.key({ key_char: "e" }, sortContext);
  assert.equal(view.group, "epic");
  const { view: another } = await dashboard(spaceState());
  another.data = view.data;
  another.render();
  assert.deepEqual(another.order, ["unassigned", "b", "c", "a", "d"]);
});

test("fixed dashboard targets its remote machine without depending on a working directory", async () => {
  const state = spaceState();
  state.props = { fixedTab: true };
  state.shared = new Map([["trk-tabs.project", { space: "current", cwd: "/srv/pinned project", on: "vps", epoch: 1 }]]);
  const { view, executions } = await dashboard(state);
  const loc = view.location();
  view.context = { ...loc, key: JSON.stringify(loc) };
  await view.trk(["dashboard"]);
  assert.deepEqual(executions[0].args, ["--json", "dashboard"]);
  assert.equal(executions[0].options.cwd, undefined);
  assert.equal(executions[0].options.on, "vps");
  state.spaces[1].active = false;
  state.spaces[0].active = true;
  await assert.rejects(view.trk(["close", "old-issue"]), /no longer selected/);
  assert.equal(executions.length, 1, "a stale action must never execute against the old or a discovered project");
  view.data = { issues: [{ id: "old-issue" }] };
  view.detail = { id: "old-issue" };
  view.render();
  assert.equal(view.data, null);
  assert.equal(view.detail, null);
});

test("fixed dashboard blur never reveals native work or retakes focus from prompts and other controls", async () => {
  const state = spaceState();
  state.props = { fixedTab: true };
  state.shared = new Map([["trk-tabs.project", { space: "current", cwd: "/pinned", on: null, epoch: 7 }]]);
  const { view } = await dashboard(state);
  const loc = view.location();
  view.context = { ...loc, key: JSON.stringify(loc) };
  view.takeFocus();
  state.hasFocus = false;
  view.follow({});
  assert.equal(state.shared.get("trk-tabs.reveal"), undefined);
  assert.equal(state.hasFocus, false);
  view.ask({ kind: "create" });
  view.follow({});
  assert.equal(state.shared.get("trk-tabs.reveal"), undefined);
  assert.equal(state.hasFocus, false);
  state.hasFocus = true;
  view.follow({});
  assert.equal(state.shared.get("trk-tabs.reveal"), undefined);
});

test("same-named roots on different machines never retain another project's pending action", async () => {
  const { view } = await dashboard(spaceState());
  view.context = { on: null };
  view.enter("/srv/project");
  view.selected = "local-1";
  view.prompt = { kind: "close", id: "local-1" };
  view.context = { on: "remote" };
  view.enter("/srv/project");
  assert.equal(view.selected, null);
  assert.equal(view.prompt, null);
});

test("epic folds survive sorting, refresh, parent folding and grouping toggles without sharing panel state", async () => {
  const state = { ...spaceState(), props: { group: "epic", focus: "agent" } };
  const { view } = await dashboard(state);
  view.data = { issues: epicIssues() };
  let tree = view.render();
  const header = 'epic-ready-"Alpha"';
  findElement(tree, `fold-${header}`).click({}, sortContext);
  tree = view.render();
  assert.deepEqual(view.order, ["b", "d", "unassigned"]);
  assert.deepEqual(state.agentOrder, ["t-b", "t-c", "t-a", "t-d", "t-unassigned"], "folding must not change session navigation");
  findElement(tree, "sort-type").click({}, sortContext);
  tree = view.render();
  assert.deepEqual(view.order, ["b", "d", "unassigned"]);
  findElement(tree, "group-ready").click({}, sortContext);
  tree = view.render();
  assert.deepEqual(view.order, []);
  findElement(tree, "group-ready").click({}, sortContext);
  tree = view.render();
  assert.deepEqual(content(findElement(tree, header)), ["▸", "Alpha", "2"]);
  findElement(tree, "group-epic").click({}, sortContext);
  tree = view.render();
  assert.deepEqual(view.order, ["unassigned", "b", "d", "c", "a"]);
  findElement(tree, "group-epic").click({}, sortContext);
  view.context = { dir: "/user/.trk", cwd: "/current-project" };
  const refreshed = [...epicIssues().reverse(), { ...epicIssues()[0], id: "new-alpha" }];
  state.output = reply({ issues: refreshed });
  let pending;
  const cx = { ...sortContext, spawn: (run) => { pending = run(cx); } };
  view.load(cx);
  await pending;
  tree = view.render();
  assert.deepEqual(view.order, ["b", "d", "unassigned"]);
  assert.deepEqual(content(findElement(tree, header)), ["▸", "Alpha", "3"]);
  findElement(tree, `fold-${header}`).click({}, sortContext);
  view.render();
  assert.deepEqual(view.order, ["b", "d", "c", "a", "new-alpha", "unassigned"]);
  const { view: another } = await dashboard({ ...spaceState(), props: { group: "epic" } });
  another.data = { issues: epicIssues() };
  another.render();
  assert.deepEqual(another.order, ["b", "c", "a", "d", "unassigned"]);
});

for (const width of [500, 1000]) {
  test(`collapsing a selected epic clears selection and details at width ${width}; keyboard skips hidden rows`, async () => {
    const { view } = await dashboard({ ...spaceState(), props: { group: "epic" } });
    view.data = { issues: epicIssues() };
    view.size = { width };
    view.selected = "a";
    view.detail = { id: "a" };
    view.open = true;
    let tree = view.render();
    assert.ok(findElement(tree, "detail-a"));
    findElement(tree, 'fold-epic-ready-"Alpha"').click({}, sortContext);
    tree = view.render();
    assert.equal(view.selected, null);
    assert.equal(view.detail, null);
    assert.equal(view.open, false);
    assert.equal(findElement(tree, "detail-a"), undefined);
    for (const [event, expected] of [
      [{ key_char: "j" }, "b"], [{ key: "down" }, "d"], [{ key_char: "G" }, "unassigned"],
      [{ key: "up" }, "d"], [{ key_char: "g" }, "b"], [{ key_char: "k" }, "b"],
    ]) {
      view.key(event, sortContext);
      assert.equal(view.selected, expected);
      assert.equal(view.open, false);
    }
    findElement(tree, 'fold-epic-ready-"Alpha"').click({}, sortContext);
    view.render();
    assert.equal(view.selected, "b", "expanding another subgroup preserves selection");
    view.key({ key_char: "j" }, sortContext);
    assert.equal(view.selected, "c");
  });
}

test("grouping and refresh cannot leave a selected issue inside a folded epic; all-unassigned remains flat", async () => {
  const state = { ...spaceState(), props: { group: "epic" } };
  const { view } = await dashboard(state);
  view.data = { issues: epicIssues() };
  let tree = view.render();
  findElement(tree, "fold-epic-ready-null").click({}, sortContext);
  view.toggleGrouping(sortContext);
  view.render();
  view.select("unassigned", sortContext, false);
  view.toggleGrouping(sortContext);
  view.render();
  assert.equal(view.selected, null);
  assert.deepEqual(view.order, ["b", "c", "a", "d"]);
  view.selected = "b";
  view.context = { dir: "/user/.trk", cwd: "/current-project" };
  const issues = epicIssues().map((i) => i.id === "b" ? { ...i, epic: null } : i);
  state.output = reply({ issues });
  let pending;
  const cx = { ...sortContext, spawn: (run) => { pending = run(cx); } };
  view.load(cx);
  await pending;
  tree = view.render();
  assert.equal(view.selected, null);
  assert.deepEqual(view.order, ["c", "a", "d"]);
  assert.deepEqual(content(findElement(tree, "epic-ready-null")), ["▸", "No epic", "2"]);
  view.data = { issues: issues.filter((i) => i.epic === null) };
  tree = view.render();
  assert.deepEqual(view.order, ["unassigned", "b"], "a remembered No epic fold must not hide a flat unassigned state");
  assert.equal(findElement(tree, "epic-ready-null"), undefined);
});

function checkRuns() {
  return [
    { seq: 8, issue_id: "a", result: "failed", exit: 2, output: "failed\n<raw output>", output_truncated: true },
    { seq: 7, issue_id: "b", result: "woken", exit: 1, output: "repair needed" },
    { seq: 6, issue_id: "c", result: "woken", exit: 0, output: "follow-up ready" },
    { seq: 5, issue_id: "d", result: "retry", exit: 75, output: "pending" },
    { seq: 4, issue_id: "closed", result: "passed", exit: 0, output: "passed output" },
    { seq: 3, issue_id: "a", result: "skipped", exit: 0, output: "" },
  ].map((r) => ({ at: "2026-11-25T12:30:00Z", duration_ms: 123, timed_out: false, ...r }));
}

test("Waiting Queue shows recorded results, expands literal output and filters failed wakes", async () => {
  const { view } = await dashboard(spaceState());
  view.data = { issues: sortIssues(), condition_runs: checkRuns() };
  let tree = view.render();
  findElement(tree, "view-queue").click({}, sortContext);
  tree = view.render();
  const text = content(tree);
  for (const label of ["failed", "woken (failed)", "woken", "retry", "passed", "skipped", "2026-11-25 12:30:00 UTC", "123 ms"]) {
    assert.ok(text.includes(label), label);
  }
  assert.ok(!text.includes("failed\n<raw output>"), "output starts collapsed");
  findElement(tree, "check-output-8").click({}, sortContext);
  tree = view.render();
  assert.ok(content(tree).includes("failed\n<raw output>"), "output is literal, not markdown/HTML");
  assert.ok(content(tree).includes("Output truncated · showing tail"));
  findElement(tree, "queue-failed").click({}, sortContext);
  tree = view.render();
  assert.ok(findElement(tree, "check-8"));
  assert.ok(findElement(tree, "check-7"));
  for (const seq of [6, 5, 4, 3]) assert.equal(findElement(tree, `check-${seq}`), undefined);
  findElement(tree, "view-issues").click({}, sortContext);
  assert.ok(findElement(view.render(), "row-a"));
  findElement(view.render(), "view-queue").click({}, sortContext);
  assert.ok(content(view.render()).includes("failed\n<raw output>"), "switching views retains expansion and filter");
});

test("Waiting Queue explains missed pass wakes independently of condition success", async () => {
  const { view } = await dashboard(spaceState());
  view.view = "queue";
  view.failedOnly = true;
  view.data = {
    issues: [],
    condition_runs: [
      { ...checkRuns()[4], seq: 10, wake: {
        status: "delivery_failed",
        detail: "send to original failed: connection refused",
        next_action: "Inspect notes; run a tracked replacement while open.",
      } },
      { ...checkRuns()[4], seq: 9, wake: {
        status: "delivered", detail: "Wake delivered", next_action: null,
      } },
    ],
  };
  const tree = view.render();
  assert.ok(findElement(tree, "check-10"));
  assert.equal(findElement(tree, "check-9"), undefined);
  const text = content(tree);
  assert.ok(text.includes("passed"));
  assert.ok(text.includes("send to original failed: connection refused"));
  assert.ok(text.includes("Inspect notes; run a tracked replacement while open."));
});

test("check IDs copy without selecting and row clicks open closed issues exactly once", async () => {
  for (const width of [400, 1000]) {
    const state = spaceState();
    const { view, executions } = await dashboard(state);
    view.view = "queue";
    view.size = { width };
    view.data = { issues: sortIssues(), condition_runs: [...checkRuns(), { ...checkRuns()[4], seq: 2 }] };
    state.output = { code: 0, stderr: "", stdout: JSON.stringify({
      ok: true, data: {
        id: "closed", title: "Completed issue", type: "change", priority: "P2", state: "closed",
        links: [], deps: { blocked_by: [], blocks: [] }, notes: [], events: [],
      },
    }) };
    let copied, stopped = false, pending;
    const cx = {
      ...sortContext, write_to_clipboard: (id) => { copied = id; },
      stop_propagation: () => { stopped = true; }, spawn: (run) => { pending = run(cx); },
    };
    let tree = view.render();
    findElement(tree, "copy-check-4-closed").click({}, cx);
    assert.equal(copied, "closed");
    assert.equal(stopped, true);
    assert.equal(view.selected, null);
    findElement(tree, "check-row-4").click({}, cx);
    await pending;
    tree = view.render();
    assert.equal(view.selected, "closed");
    assert.equal(view.open, true);
    assert.ok(content(tree).includes("Completed issue"));
    assert.equal(content(tree).filter((s) => s === "Completed issue").length, 1, "repeated runs must not duplicate native detail IDs");
    assert.deepEqual(executions[0].args, ["--json", "show", "closed", "--with", "notes,events,deps", "--mentions"]);
    findElement(tree, "hide-detail").click({}, cx);
    assert.equal(findElement(view.render(), "detail-closed"), undefined);
  }
});

test("normal refresh supplies Waiting Queue in tab, split and fixed layout without a watch process", async () => {
  for (const props of [{ folder: "/pinned" }, {}, { fixedTab: true }]) {
    const state = { ...spaceState(), props, shared: new Map() };
    state.shared.set("trk-tabs.project", { space: "current", cwd: "/current-project", on: null, epoch: 1 });
    const { view, executions } = await dashboard(state);
    const loc = view.location();
    view.context = { ...loc, key: JSON.stringify(loc), dir: "/user/.trk" };
    view.enter(view.context.dir);
    view.view = "queue";
    view.render();
    let pending;
    const cx = { notify() {}, spawn: (run) => { pending = run(cx); } };
    const refresh = async (runs) => {
      state.output = reply({ issues: [], condition_runs: runs });
      view.load(cx);
      await pending;
    };
    await refresh([checkRuns()[0]]);
    findElement(view.render(), "check-output-8").click({}, sortContext);
    await refresh([checkRuns()[1], checkRuns()[0]]);
    let tree = view.render();
    assert.ok(findElement(tree, "check-7"), "another terminal's new run appears on refresh");
    assert.ok(content(tree).includes("failed\n<raw output>"), "refresh preserves expanded output");
    await refresh([]);
    tree = view.render();
    assert.ok(content(tree).includes("No recorded gate checks yet."));
    assert.equal(view.expandedChecks.has(8), false, "evicted runs release expansion state");
    assert.ok(executions.every((e) => e.args.at(-1) === "dashboard"), "no buffered --watch command");
    assert.equal(executions[0].options.cwd, undefined);
    assert.deepEqual(executions[0].args, ["--json", "dashboard"]);
  }
});

test("waiting details read named gate fields and dispatch queue run", async () => {
  const { view } = await dashboard(spaceState());
  const issue = {
    ...sortIssues()[0], state: "waiting", group: "waiting",
    waiting: {
      kind: "gated", gate: "project.gates.ready", on_pass: "close", due: true,
      schedule: { next_check_at: "2026-11-25T12:30:00Z" },
    },
  };
  view.data = { issues: [issue] };
  view.selected = issue.id;
  view.open = true;
  const calls = [];
  view.act = (_cx, label, args, timeout) => calls.push({ label, args, timeout });
  const tree = view.render();
  assert.ok(content(tree).includes("gated wait · project.gates.ready"));
  findElement(tree, `check-${issue.id}`).click({}, sortContext);
  assert.deepEqual(calls, [{
    label: `run ${issue.id}`, args: ["queue", "run", issue.id], timeout: 600000,
  }]);
});

test("Waiting Queue accepts only the canonical queue view", async () => {
  const { view } = await dashboard({ ...spaceState(), props: { view: "queue" } });
  assert.equal(view.view, "queue");
  view.data = { issues: [], condition_runs: [] };
  assert.ok(content(view.render()).includes("Automation"));
  assert.ok(findElement(view.render(), "view-queue"));
  const legacy = await dashboard({ ...spaceState(), props: { view: "checks", watchChecks: true } });
  assert.equal(legacy.view.view, "issues");
});

test("Waiting Queue has empty states and cannot dispatch hidden issue keyboard actions", async () => {
  const { view } = await dashboard({ ...spaceState(), props: { view: "queue" } });
  view.data = { issues: sortIssues(), condition_runs: [] };
  view.selected = "a";
  view.open = true;
  view.order = ["a", "b"];
  assert.ok(content(view.render()).includes("No recorded gate checks yet."));
  for (const key_char of ["j", "k", "o", "O", "e", "x"]) view.key({ key_char }, sortContext);
  assert.equal(view.selected, "a");
  assert.equal(view.prompt, null);
  assert.deepEqual(view.sort, { key: "priority", desc: false });
  findElement(view.render(), "queue-failed").click({}, sortContext);
  assert.ok(content(view.render()).includes("No failed gate checks."));
});

async function queueDashboard(overrides = {}) {
  const state = { ...spaceState(), shared: new Map(), window: null, ...overrides };
  state.exec = async (_command, args) => args.includes("whoami")
    ? reply({ home: "/user/.trk" })
    : state.output;
  const panel = await dashboard(state);
  state.checking = false;
  const loc = panel.view.location();
  panel.view.context = { ...loc, key: JSON.stringify(loc), dir: null, revision: 0 };
  return {
    ...panel, state,
    async snapshot(data, args = ["dashboard"]) {
      state.output = reply(data);
      const context = panel.view.context;
      await panel.view.readDashboard(sortContext, context, context.revision, args);
    },
  };
}

const sidebarCounts = (state, on = null) =>
  Object.values(state.shared.get("trk.issueCounts")?.[JSON.stringify(on)] ?? {}).at(-1);

test("sidebar counts follow loaded groups and live blocked sessions without extra reads", async () => {
  const h = await queueDashboard();
  try {
    assert.equal(sidebarCounts(h.state), undefined, "unloaded is not zero");
    await h.snapshot({ issues: [] });
    assert.deepEqual(sidebarCounts(h.state), { attention: 0, running: 0, ready: 0 });
    const issues = ["attention", "running", "ready", "waiting", "blocked"].map((group, i) => ({
      ...sortIssues()[0], id: group, group, state: group === "running" ? "claimed" : "open",
      attention: group === "attention" ? ["review"] : [], session: { terminal: `t-${i}` },
    }));
    await h.snapshot({ issues });
    assert.deepEqual(sidebarCounts(h.state), { attention: 1, running: 1, ready: 1 });
    h.state.agents = [{ address: "t-1", status: "blocked" }];
    const reads = h.executions.length;
    const tree = h.view.render();
    assert.deepEqual(content(findElement(tree, "group-attention")).slice(0, 2), ["NEEDS YOU", "2"]);
    assert.deepEqual(sidebarCounts(h.state), { attention: 2, running: 0, ready: 1 });
    h.state.agents = [];
    h.state.panes.push({ terminal: "t-1", status: "blocked" });
    h.view.render();
    assert.deepEqual(sidebarCounts(h.state), { attention: 2, running: 0, ready: 1 });
    h.state.panes.pop();
    h.view.render();
    assert.deepEqual(sidebarCounts(h.state), { attention: 1, running: 1, ready: 1 });
    assert.equal(h.executions.length, reads, "Herdr status changes do not fetch another dashboard");
    issues[2].group = "running";
    await h.snapshot({ issues });
    assert.deepEqual(sidebarCounts(h.state), { attention: 1, running: 2, ready: 0 });
    h.view.loadError(new Error("project unavailable"));
    assert.equal(sidebarCounts(h.state), undefined, "failed dashboard hides rather than zeroing counts");
  } finally { await h.view.close(); }
});

test("sidebar snapshots follow the machine across directories and remove only their producer on close", async () => {
  const shared = new Map();
  const local = await queueDashboard({ shared });
  const remoteState = spaceState();
  remoteState.spaces[1].machine = "vps";
  const remote = await queueDashboard({ ...remoteState, shared });
  const copy = await queueDashboard({ shared });
  try {
    await local.snapshot({ issues: [sortIssues()[0]] });
    await remote.snapshot({ issues: [] });
    await copy.snapshot({ issues: [sortIssues()[0]] });
    assert.deepEqual(sidebarCounts(local.state), { attention: 0, running: 0, ready: 1 });
    assert.deepEqual(sidebarCounts(remote.state, "vps"), { attention: 0, running: 0, ready: 0 });
    await copy.view.close();
    assert.deepEqual(sidebarCounts(local.state), { attention: 0, running: 0, ready: 1 });
    local.view.context = { cwd: "/second", on: null, dir: null, revision: 0 };
    await local.snapshot({ issues: [] });
    assert.deepEqual(sidebarCounts(local.state), { attention: 0, running: 0, ready: 0 }, "changing folders updates one shared snapshot");
    local.view.loadError(new Error("second unavailable"));
    assert.equal(sidebarCounts(local.state), undefined);
    await local.view.close();
    assert.equal(sidebarCounts(local.state), undefined);
    assert.ok(sidebarCounts(remote.state, "vps"), "local cleanup cannot remove remote counts");
  } finally { await copy.view.close(); await local.view.close(); await remote.view.close(); }
  assert.deepEqual(shared.get("trk.issueCounts"), {});
});

test("superseded dashboard responses cannot publish sidebar counts", async () => {
  const h = await pollingDashboard({ shared: new Map() });
  try {
    h.view.want = { cwd: "/another", on: "vps" };
    await h.tick();
    h.polls[0].resolve(reply({ issues: [sortIssues()[0]], etag: "stale" }));
    await flush();
    assert.deepEqual(sidebarCounts(h.state), { attention: 0, running: 0, ready: 0 });
    assert.deepEqual(sidebarCounts(h.state, "vps"), { attention: 0, running: 0, ready: 0 });
  } finally { await h.close(); }
});

function queueState(status = "stopped", overrides = {}) {
  return {
    status, enabled: status !== "stopped" && status !== "unmanaged",
    set_at: "2026-11-28T11:00:00Z", set_by: "human",
    runner: null, supervisor: null, last_failure: null, log_path: "/current-project/.trk/queue.log",
    ...overrides,
  };
}

test("the queue status chip is read-only and reflects every CLI status in both views", async () => {
  const { view, commands, executions } = await dashboard(spaceState());
  for (const status of ["running", "working", "stopped", "down", "unmanaged", "restarting"]) {
    view.data = {
      issues: [], queue: queueState(status),
      queue_runner: { pid: 999, host: "obsolete-host", busy: status !== "working" },
    };
    for (const tab of ["issues", "queue"]) {
      view.view = tab;
      const tree = view.render();
      const chip = findElement(tree, "queue-status");
      assert.ok(chip, `${status} is visible in ${tab}`);
      assert.deepEqual(content(chip), [`queue ${status}`]);
      assert.equal(Object.hasOwn(chip, "click"), false, "the header is not a control");
      for (const id of ["check-watcher", "watcher-peek", "watcher-restart", "watcher-stop"]) {
        assert.equal(findElement(tree, id), undefined);
      }
    }
  }
  view.data = { issues: [] };
  assert.equal(findElement(view.render(), "queue-status"), undefined, "older snapshots do not invent status");
  assert.deepEqual(commands, []);
  assert.deepEqual(executions, []);
});

test("queue status tooltips retain runner identity, failure diagnostics and a live retry countdown", async () => {
  const { view } = await dashboard(spaceState());
  const now = Date.parse("2026-11-28T12:00:00Z");
  const originalNow = Date.now;
  Date.now = () => now;
  try {
    const runner = { pid: 4321, host: "remote-host", busy: false };
    const failure = {
      at: "2026-11-28T11:59:00Z", message: "runner exited unexpectedly",
      exit: 17, signal: 9, consecutive_failures: 3,
      next_retry_at: "2026-11-28T12:00:30Z",
    };
    view.data = { issues: [], queue: queueState("running", { runner }) };
    let tip = findElement(view.render(), "queue-status").tooltipText;
    assert.match(tip, /4321/);
    assert.match(tip, /remote-host/);
    view.data.queue = queueState("restarting", {
      last_failure: failure,
      supervisor: { pid: 5678, host: "remote-host" },
    });
    tip = findElement(view.render(), "queue-status").tooltipText;
    for (const detail of ["runner exited unexpectedly", "2026-11-28", "11:59", "17", "9", "3", "30s"]) {
      assert.ok(tip.includes(detail), detail);
    }
    Date.now = () => now + 10000;
    assert.match(findElement(view.render(), "queue-status").tooltipText, /20s/);
    view.data.queue = queueState("stopped", { last_failure: { ...failure, next_retry_at: null } });
    tip = findElement(view.render(), "queue-status").tooltipText;
    assert.match(tip, /runner exited unexpectedly/, "stopping does not hide recorded failure");
    assert.doesNotMatch(tip, /20s|30s/, "cancelled retries do not retain a countdown");
  } finally { Date.now = originalNow; }
});

test("queue controls require the Queue view, a queue snapshot and a resolved database", async () => {
  const h = await queueDashboard();
  try {
    await h.snapshot({ issues: [], queue: queueState() });
    const ids = ["queue-start", "queue-stop", "queue-log"];
    for (const id of ids) assert.equal(findElement(h.view.render(), id), undefined);
    findElement(h.view.render(), "view-queue").click({}, sortContext);
    for (const id of ids) assert.ok(findElement(h.view.render(), id), id);
    const dir = h.view.context.dir;
    h.view.context.dir = null;
    for (const id of ids) assert.equal(findElement(h.view.render(), id), undefined);
    h.view.context.dir = dir;
    h.view.data = { issues: [] };
    for (const id of ids) assert.equal(findElement(h.view.render(), id), undefined);
    h.view.data = { issues: [], queue: queueState() };
    findElement(h.view.render(), "view-issues").click({}, sortContext);
    for (const id of ids) assert.equal(findElement(h.view.render(), id), undefined);
  } finally { await h.view.close(); }
});

test("retry countdowns keep redrawing without a live runner or waiting issues", async () => {
  const h = await pollingDashboard();
  try {
    h.polls[0].resolve(reply({
      etag: "retrying", issues: [], queue: queueState("restarting", {
        last_failure: {
          at: new Date(70000).toISOString(), message: "runner crashed",
          exit: 1, signal: null, consecutive_failures: 1,
          next_retry_at: new Date(130000).toISOString(),
        },
      }),
    }));
    await flush();
    assert.match(findElement(h.view.render(), "queue-status").tooltipText, /30s/);
    const redraws = h.redraws;
    h.advance(1000);
    await h.tick(1000);
    assert.equal(h.redraws, redraws + 1);
    assert.match(findElement(h.view.render(), "queue-status").tooltipText, /29s/);
    assert.equal(h.plain.length, 1, "countdown redraws do not reload the dashboard");
    assert.equal(h.polls.length, 2, "countdown redraws do not start another long poll");
  } finally { await h.close(); }
});

test("queue Start and confirmed Stop dispatch once while busy and refresh the snapshot", async () => {
  const h = await queueDashboard({ props: { view: "queue" } });
  const pending = [];
  const cx = { ...sortContext, spawn: (run) => { pending.push(run(cx)); } };
  const drain = async () => { while (pending.length) await pending.shift(); };
  try {
    await h.snapshot({ issues: [], queue: queueState() });
    const exec = h.state.exec;
    let finish;
    h.state.exec = (command, args, options) => args.includes("queue")
      ? new Promise((resolve) => { finish = resolve; })
      : exec(command, args, options);
    const click = (id) => findElement(h.view.render(), id).click({}, cx);
    click("queue-start");
    click("queue-start");
    click("queue-stop");
    assert.equal(h.view.busy, "queue start");
    assert.equal(h.view.confirm, null, "busy controls cannot arm Stop");
    assert.deepEqual(h.executions.filter((e) => e.args.includes("queue")).map((e) => e.args),
      [["--json", "queue", "start"]]);
    h.state.output = reply({ issues: [], queue: queueState("running") });
    finish(reply({}));
    await drain();
    assert.equal(h.view.busy, null);
    assert.equal(h.view.status.text, "queue start: done");
    assert.deepEqual(content(findElement(h.view.render(), "queue-status")), ["queue running"]);
    assert.equal(h.executions.filter((e) => e.args.at(-1) === "dashboard").length, 2);

    click("queue-stop");
    assert.deepEqual(content(findElement(h.view.render(), "queue-stop")), ["Stop checks?"]);
    assert.equal(h.executions.filter((e) => e.args.includes("stop")).length, 0);
    await h.snapshot({ issues: [], queue: queueState("working") });
    assert.deepEqual(content(findElement(h.view.render(), "queue-stop")), ["Stop checks?"], "refresh retains confirmation");
    click("queue-stop");
    click("queue-stop");
    click("queue-start");
    assert.equal(h.view.busy, "queue stop");
    assert.equal(h.view.confirm, null);
    assert.deepEqual(h.executions.filter((e) => e.args.includes("stop")).map((e) => e.args),
      [["--json", "queue", "stop"]]);
    h.state.output = reply({ issues: [], queue: queueState() });
    finish(reply({}));
    await drain();
    assert.equal(h.view.status.text, "queue stop: done");
    assert.deepEqual(content(findElement(h.view.render(), "queue-status")), ["queue stopped"]);
    assert.equal(h.executions.filter((e) => e.args.at(-1) === "dashboard").length, 4);
    click("queue-stop");
    click("view-issues");
    click("view-queue");
    assert.deepEqual(content(findElement(h.view.render(), "queue-stop")), ["Stop checks"], "leaving Automation cancels confirmation");
  } finally { await h.view.close(); }
});

test("queue controls and Log use the selected local, remote or fixed tracker", async () => {
  for (const mode of ["local", "remote", "fixed"]) {
    const state = spaceState();
    state.props = { view: "queue", ...(mode === "fixed" ? { fixedTab: true } : {}) };
    if (mode !== "local") state.spaces[1].machine = "vps";
    state.shared = new Map(mode === "fixed" ? [
      ["trk-tabs.project", { space: "current", cwd: "/srv/pinned project", on: "vps", epoch: 1 }],
    ] : []);
    const h = await queueDashboard(state);
    const pending = [];
    const cx = { ...sortContext, spawn: (run) => { pending.push(run(cx)); } };
    try {
      await h.snapshot({ issues: [], queue: queueState() });
      const exec = h.state.exec;
      h.state.exec = (command, args, options) => args.includes("queue") ? reply({}) : exec(command, args, options);
      findElement(h.view.render(), "queue-start").click({}, cx);
      while (pending.length) await pending.shift();
      const start = h.executions.find((e) => e.args.includes("start"));
      assert.deepEqual(start.args, ["--json", "queue", "start"]);
      assert.equal(start.options.cwd, undefined);
      assert.equal(start.options.on, mode === "local" ? null : "vps");
      findElement(h.view.render(), "queue-log").click({}, cx);
      assert.deepEqual(h.commands, [{
        name: "terminal.open", args: {
          argv: ["env", "TRK_HOME=/user/.trk", "trk", "queue", "log", "-f"],
          folder: "/user/.trk", place: "down", name: "Queue log",
        },
      }], "terminal.open inherits the focused space's machine without an on argument");
    } finally { await h.view.close(); }
  }
});

test("legacy opt-in hints only for unset queue intent and never starts the queue", async () => {
  for (const props of [{}, { watchQueue: false }, { watchQueue: true }]) {
    for (const queue of [null, queueState("stopped"), queueState("running"),
      queueState("stopped", { set_at: null }), queueState("stopped", { set_at: undefined })]) {
      const h = await queueDashboard({ props });
      try {
        await h.snapshot({ issues: [], ...(queue ? { queue } : {}) });
        const hinted = props.watchQueue === true && queue != null && queue.set_at == null;
        assert.deepEqual(h.notifications, hinted ? [{
          title: "Queue supervision moved to trk",
          body: "queue supervision moved to trk; Start to enable",
          level: "info",
        }] : []);
        assert.equal(h.state.shared.get("trk.queue.migrationHints")?.[JSON.stringify([null, "/user/.trk"])],
          hinted ? true : undefined);
        assert.ok(h.executions.every((e) => e.args.includes("dashboard") || e.args.includes("whoami")),
          "legacy opt-in must never run queue start, hostname or a watcher");
        assert.deepEqual(h.commands, []);
      } finally { await h.view.close(); }
    }
  }
});

test("migration hints survive refresh, panel copies and reloads while separating machine and database keys", async () => {
  const shared = new Map();
  const data = { issues: [], queue: queueState("stopped", { set_at: null }) };
  const first = await queueDashboard({ props: { watchQueue: true }, shared });
  await first.snapshot(data);
  await first.snapshot(data, ["dashboard", "--wait-change", "", "--timeout", "240s"]);
  assert.equal(first.notifications.length, 1);
  const copy = await queueDashboard({ props: { watchQueue: true }, shared });
  try {
    await copy.snapshot(data);
    assert.deepEqual(copy.notifications, [], "simultaneous panels share the migration hint");
  } finally { await copy.view.close(); await first.view.close(); }
  const reloaded = await queueDashboard({ props: { watchQueue: true }, shared });
  try {
    await reloaded.snapshot(data);
    assert.deepEqual(reloaded.notifications, [], "reloading does not repeat a hint");
  } finally { await reloaded.view.close(); }
  for (const [on, folder] of [["vps", "/current-project"], ["other-vps", "/current-project"], [null, "/another-project"]]) {
    const state = spaceState();
    state.spaces[1].machine = on;
    state.panes.find((p) => p.pane === "first-pane").cwd = folder;
    const h = await queueDashboard({ ...state, props: { watchQueue: true }, shared });
    try {
      await h.snapshot(data);
      await h.snapshot(data);
      assert.equal(h.notifications.length, on ? 1 : 0, `${on}:${folder}`);
      assert.equal(shared.get("trk.queue.migrationHints")[JSON.stringify([on, "/user/.trk"])], true);
    } finally { await h.view.close(); }
  }
  assert.equal(Object.keys(shared.get("trk.queue.migrationHints")).length, 3);
});

test("accepted local snapshots kill only exact-label live legacy terminals once per view address", async () => {
  const dir = "/user/.trk";
  const legacy = { address: "legacy", state: "live", labels: { "trk.queue.dir": dir } };
  const h = await queueDashboard({ terminals: [
    legacy, { ...legacy },
    { ...legacy, address: "finished", state: "finished" },
    { ...legacy, address: "other-project", labels: { "trk.queue.dir": "/other/.trk" } },
    { ...legacy, address: "prefix-match", labels: { "trk.queue.dir": `${dir}/child` } },
    { ...legacy, address: "remote/legacy" },
    { ...legacy, address: "unlabelled", labels: {} },
  ] });
  try {
    const data = { issues: [], queue: queueState() };
    await h.snapshot(data);
    await h.snapshot(data);
    assert.deepEqual(h.commands, [{ name: "terminal.kill", args: { terminal: "legacy" } }]);
    h.state.terminals.push({ ...legacy, address: "late-legacy" });
    await h.snapshot(data, ["dashboard", "--wait-change", "", "--timeout", "240s"]);
    await h.snapshot(data);
    assert.deepEqual(h.commands, [
      { name: "terminal.kill", args: { terminal: "legacy" } },
      { name: "terminal.kill", args: { terminal: "late-legacy" } },
    ], "poll snapshots clean newly discovered terminals without repeating kills");
    assert.ok(h.executions.every((e) => e.args.includes("dashboard") || e.args.includes("whoami")));
  } finally { await h.view.close(); }
  assert.equal(h.commands.length, 2, "closing a panel never kills terminals");
});

test("remote snapshots neither clean local-looking legacy terminals nor start watchers", async () => {
  const state = spaceState();
  state.spaces[1].machine = "vps";
  const h = await queueDashboard({
    ...state, props: { watchQueue: true },
    terminals: [{ address: "legacy", state: "live", labels: { "trk.queue.dir": "/user/.trk" } }],
  });
  await h.snapshot({ issues: [], queue: queueState("stopped", { set_at: null }) });
  await h.view.close();
  assert.deepEqual(h.commands, []);
  assert.ok(h.executions.every((e) => e.args.includes("dashboard") || e.args.includes("whoami")));
  assert.ok(h.executions.every((e) => e.options.on === "vps"));
});

test("superseded snapshots cannot clean legacy terminals or publish migration hints", async () => {
  const h = await queueDashboard({ props: { watchQueue: true } });
  try {
    await h.snapshot({ issues: [], queue: queueState() });
    h.state.terminals = [{ address: "legacy", state: "live", labels: { "trk.queue.dir": "/user/.trk" } }];
    let finish;
    h.state.exec = () => new Promise((resolve) => { finish = resolve; });
    const context = h.view.context;
    const pending = h.view.readDashboard(sortContext, context, context.revision, ["dashboard"]);
    context.revision++;
    finish(reply({ issues: [], queue: queueState("stopped", { set_at: null }) }));
    await pending;
    assert.deepEqual(h.commands, []);
    assert.deepEqual(h.notifications, []);
    assert.equal(h.state.shared.get("trk.queue.migrationHints"), undefined);
  } finally { await h.view.close(); }
});

function waitingGate(id, phase, waiting = {}) {
  return {
    ...sortIssues()[0], id, title: `Condition ${id}`, state: "waiting", group: "waiting", session: null,
    waiting: {
      kind: "gated", gate: "project.gates.ready", pending_work: "Waiting for a gate", phase, due: true, queue_position: null,
      eta_at: null, started_at: null, schedule: {}, estimated_duration_ms: 30000, ...waiting,
    },
  };
}

test("Queue Upcoming orders running, queued positions, scheduled times and stalled before history", async () => {
  const { view } = await dashboard(spaceState());
  const now = Date.parse("2026-11-28T12:00:00Z");
  const at = (seconds) => new Date(now + seconds * 1000).toISOString();
  const runner = { pid: 1234, host: "local-host", timeout_seconds: 90, pause_seconds: 10, next_pass_at: at(8) };
  view.data = {
    queue_runner: runner, condition_runs: checkRuns(), issues: [
      waitingGate("late", "scheduled", { eta_at: at(120) }),
      waitingGate("second", "queued", { queue_position: 2, eta_at: at(45) }),
      waitingGate("stuck", "stalled"),
      waitingGate("active", "running", { started_at: at(-12) }),
      waitingGate("early", "scheduled", { eta_at: at(60) }),
      waitingGate("first", "queued", { queue_position: 1, eta_at: at(15) }),
      waitingGate("human", null, { kind: "manual" }),
    ],
  };
  const text = content(view.queueView({}, now));
  assert.deepEqual(text.filter((s) => /^Condition /.test(s)), ["Condition active", "Condition first", "Condition second", "Condition early", "Condition late", "Condition stuck"]);
  for (const label of ["running 12s / 90s", "queued #1 · ETA in 15s", "queued #2 · ETA in 45s", "scheduled in 60s", "scheduled in 120s", "stalled"]) {
    assert.ok(text.includes(label), label);
  }
  assert.ok(text.indexOf("Upcoming") < text.indexOf("Condition active"));
  assert.ok(text.indexOf("Condition stuck") < text.indexOf("Completed"));
  assert.ok(text.indexOf("Completed") < text.indexOf("failed"));
  assert.equal(findElement(view.queueView({}, now), "upcoming-human"), undefined);
  assert.deepEqual(content(findElement(view.header({}, "Project", now), "check-schedule")), ["next pass in 8s · every 10s · runner pid 1234"]);
  const later = content(view.queueView({}, now + 5000));
  assert.ok(later.includes("running 17s / 90s"));
  assert.ok(later.includes("queued #1 · ETA in 10s"));
  assert.ok(later.includes("scheduled in 55s"));
  view.failedOnly = true;
  const filtered = view.queueView({}, now);
  assert.ok(findElement(filtered, "upcoming-first"), "Failed only filters history, not the queue");
  assert.equal(findElement(filtered, "check-4"), undefined);
});

test("Queue visibly stalls without a runner and keeps scheduled deadlines distinct from ETA", async () => {
  const { view } = await dashboard(spaceState());
  const now = Date.parse("2026-11-28T12:00:00Z");
  view.data = { queue_runner: null, condition_runs: [], issues: [
    waitingGate("stuck", "stalled"),
    waitingGate("later", "scheduled", { due: false, next_run_at: "2026-11-28T12:01:00Z",
      schedule: { next_check_at: "2026-11-28T11:00:00Z" } }),
    waitingGate("human", null, { kind: "manual" }),
  ] };
  const text = content(view.queueView({}, now));
  assert.ok(text.includes("stalled · no runner"));
  assert.ok(text.includes("scheduled in 60s · no runner"));
  assert.ok(!text.some((s) => s.includes("ETA")), "No estimated start is invented without a runner");
  assert.deepEqual(content(view.badge({}, view.data.issues[2], now)), ["decision"]);
  for (const tab of ["issues", "queue"]) {
    view.view = tab;
    assert.deepEqual(content(findElement(view.render(), "check-schedule")), ["no runner"]);
  }
  view.data.issues = [];
  assert.ok(content(view.queueView({}, now)).includes("No upcoming gates."));
});

test("waiting row and detail keep schedule phase distinct from due status", async () => {
  const { view } = await dashboard(spaceState());
  const now = Date.parse("2026-11-28T12:00:00Z");
  const issue = waitingGate("queued", "queued", { queue_position: 3, eta_at: "2026-11-28T12:00:45Z" });
  view.data = { issues: [issue], queue_runner: { pid: 12 } };
  view.render();
  assert.deepEqual(content(view.badge({}, issue, now)), ["queued #3 · ETA in 45s"]);
  const text = content(view.detailView({}, issue, now));
  assert.ok(text.includes("schedule"));
  assert.ok(text.includes("queued #3 · ETA in 45s"));
  assert.ok(text.some((s) => s.startsWith("due now")), "eligibility is independent of queue position and ETA");
});

test("Upcoming copies IDs without selecting and opens details once across queue and history", async () => {
  for (const width of [400, 1000]) {
    const state = spaceState();
    const { view, executions } = await dashboard(state);
    const issue = waitingGate("a", "running", { started_at: new Date().toISOString() });
    view.view = "queue";
    view.size = { width };
    view.data = { issues: [issue], queue_runner: { pid: 12, timeout_seconds: 60 }, condition_runs: checkRuns() };
    state.output = { code: 0, stderr: "", stdout: JSON.stringify({ ok: true, data: { ...issue, notes: [], events: [] } }) };
    let copied, stopped = false, pending;
    const cx = {
      ...sortContext, write_to_clipboard: (id) => { copied = id; },
      stop_propagation: () => { stopped = true; }, spawn: (run) => { pending = run(cx); },
    };
    let tree = view.render();
    findElement(tree, "copy-upcoming-a").click({}, cx);
    assert.equal(copied, "a");
    assert.equal(stopped, true);
    assert.equal(view.selected, null);
    findElement(tree, "upcoming-a").click({}, cx);
    await pending;
    tree = view.render();
    assert.equal(view.selected, "a");
    assert.equal(view.open, true);
    assert.equal(content(tree).filter((s) => s === issue.title).length, 2, "one queue title and one detail title, even with multiple recorded runs");
    assert.deepEqual(executions[0].args, ["--json", "show", "a", "--with", "notes,events,deps", "--mentions"]);
    findElement(tree, "hide-detail").click({}, cx);
    assert.equal(findElement(view.render(), "detail-a"), undefined);
  }
});

test("ordinary and remote dashboards carry their exact origin only for issue launches", async () => {
  for (const remote of [false, true]) {
    const state = spaceState();
    state.spaces[1].machine = remote ? "vps" : null;
    const { view, executions } = await dashboard(state);
    view.context = view.location();
    await view.trk(["run", "issue"]);
    await view.trk(["send", "issue", "hello"]);
    assert.equal(executions[0].command, "env");
    assert.deepEqual(executions[0].args, ["TRK_HERDR_SPACE=current", "trk", "--json", "run", "issue"]);
    assert.equal(executions[0].options.on, remote ? "vps" : null);
    assert.equal(executions[1].command, "trk");
    assert.deepEqual(executions[1].args, ["--json", "send", "issue", "hello"]);
  }
});

function automationWorkers() {
  return Array.from({ length: 9 }, (_, n) => ({
    worker: `worker-${n}`, configured: true, query: `type=change priority<=P${n % 4}`,
    slots: 1, occupied: n === 0 ? 1 : 0, available: n === 0 ? 0 : 1,
    enabled: n !== 1, intent: n === 1 ? "paused" : "enabled",
    status: n === 1 ? "disabled" : n === 2 ? "down" : "running",
    selection: { decision: n === 0 ? "full" : n === 1 ? "no_match" : "ready", issues: n > 1 ? ["ready-1"] : [], error: null },
    attempts: n === 0 ? [{ id: "attempt-1", issue: "a", state: "waiting", phase: "started", diagnostic: "owned session occupies a slot, including while waiting" }] : [],
    last_dispatch: n === 3 ? { decision: "failed", at: "2026-12-03T12:00:00Z", results: [{ issue: "b", status: "failed", error: { message: "launcher unavailable" } }] } : null,
    last_failure: null, next_action: "Inspect owned sessions and waiting-queue health separately.", log_path: "/project/.trk/queue.log",
  }));
}

test("Automation scans many workers and opens a waiting slot's issue at narrow and wide widths", async () => {
  for (const width of [280, 1000]) {
    const { view } = await dashboard({ ...spaceState(), props: { view: "queue", group: "epic" } });
    const issue = { ...sortIssues()[0], state: "waiting", group: "waiting", waiting: {
      kind: "gated", gate: "project.gates.landed", on_pass: "close", phase: "stalled", pending_work: "land the change",
    } };
    view.data = { issues: [issue], workers: automationWorkers(), queue: queueState("stopped") };
    view.context = { dir: "/project/.trk" };
    view.size = { width };
    let pending;
    const cx = { ...sortContext, spawn: (run) => { pending = run(cx); } };
    view.trk = async () => ({ data: { id: "a" } });
    let tree = view.render();
    const text = content(tree).join("\n");
    for (const state of ["Workers", "Waiting checks", "full", "paused", "no ready match", "service down", "last launch failed", "waiting-to-land", "slot retained"]) assert.ok(text.includes(state), state);
    assert.ok(content(findElement(tree, "worker-detail")).includes(`Selector: ${view.worker().query}`));
    for (let n = 1; n < 9; n++) view.key({ key_char: "j" }, sortContext);
    tree = view.render();
    assert.equal(view.worker().worker, "worker-8");
    assert.ok(findElement(tree, "worker-row-worker-8"), "navigation reveals the selected page");
    assert.equal(findElement(tree, "worker-row-worker-0"), undefined);
    view.key({ key_char: "g" }, sortContext);
    view.key({ key_char: "x" }, sortContext);
    assert.equal(view.confirm, "worker-stop-worker-0");
    view.key({ key: "down" }, sortContext);
    assert.equal(view.confirm, null, "changing workers cannot confirm another worker's action");
    view.key({ key_char: "g" }, sortContext);
    view.folded.add("waiting");
    view.foldedEpics.add(JSON.stringify(["waiting", issue.epic ?? null]));
    view.key({ key: "enter" }, cx);
    await pending;
    assert.equal(view.view, "issues");
    tree = view.render();
    assert.equal(view.selected, "a");
    assert.ok(findElement(tree, "detail-a"), "owned issue is revealed even inside folded groups");
    assert.equal(findElement(tree, "queue-controls"), undefined, "queue controls never become worker controls");
  }
});

test("Automation preview and lifecycle wait for CLI results, preserve errors, and keep queue commands separate", async () => {
  const h = await queueDashboard({ props: { view: "queue" } });
  const pending = [];
  const cx = { ...sortContext, spawn: (run) => { pending.push(run(cx)); } };
  const drain = async () => { while (pending.length) await pending.shift(); };
  try {
    const data = { issues: [], workers: automationWorkers(), queue: queueState() };
    await h.snapshot(data);
    let finish;
    const exec = h.state.exec;
    h.state.exec = (command, args, options) => args.includes("worker")
      ? new Promise((resolve) => { finish = resolve; }) : exec(command, args, options);
    const click = (id) => findElement(h.view.render(), id).click({}, cx);
    click("worker-preview-worker-0");
    assert.equal(h.view.status, null);
    assert.equal(h.view.workerPreview, null);
    assert.ok(content(h.view.render()).join("\n").includes("preview worker-0…"));
    click("worker-start-worker-0");
    assert.equal(h.view.confirm, null, "busy cannot arm another action");
    finish(reply({ decision: "full", results: [] }));
    await drain();
    assert.ok(content(h.view.render()).join("\n").includes("Preview result: full; would start none; nothing launched."));
    assert.deepEqual(h.executions.filter((e) => e.args.includes("worker")).map((e) => e.args),
      [["--json", "worker", "tick", "worker-0", "--dry-run"]]);
    for (const [id, action] of [["worker-start-worker-0", "start"], ["worker-stop-worker-0", "stop"]]) {
      click(id);
      assert.ok(content(findElement(h.view.render(), id))[0].endsWith("?"));
      click(id);
      assert.equal(h.view.status, null);
      finish({ code: 1, stdout: JSON.stringify({ ok: false, error: { message: "human-only operation", hint: "Ask a human to start workers." } }), stderr: "" });
      await drain();
      assert.equal(h.view.status.level, "error");
      assert.match(h.view.status.text, /human-only operation\nAsk a human/);
      assert.deepEqual(h.executions.filter((e) => e.args.includes(action) && e.args.includes("worker")).at(-1).args,
        ["--json", "worker", action, "worker-0"]);
    }
    assert.equal(h.executions.some((e) => e.args.includes("queue")), false);
    h.view.selectWorker("worker-2", cx);
    click("worker-preview-worker-2");
    finish(reply({ decision: "preview", results: [{ issue: "ready-1", status: "preview" }] }));
    await drain();
    assert.ok(content(h.view.render()).join("\n").includes("would start ready-1; nothing launched."));
    h.view.selectWorker("worker-0", cx);
    assert.ok(!content(h.view.render()).join("\n").includes("would start ready-1; nothing launched."), "preview is scoped to its worker");
  } finally { await h.view.close(); }
});

test("Automation distinguishes uncertain ownership and failed launch details without masking service health", async () => {
  const { view } = await dashboard({ ...spaceState(), props: { view: "queue" } });
  const workers = automationWorkers();
  workers[0].status = "down";
  workers[0].attempts[0].phase = "launching";
  workers[0].attempts[0].diagnostic = "Inspect launcher before releasing; unconfirmed launch retains its slot.";
  workers[0].last_failure = { at: "2026-12-03T12:01:00Z", message: "launcher failed", next_retry_at: "2026-12-03T12:02:00Z" };
  view.data = { issues: [], workers, queue: queueState("down") };
  const text = content(view.render()).join("\n");
  for (const state of ["service down", "full", "uncertain launch", "Inspect launcher before releasing", "launcher failed", "retry 2026-12-03T12:02:00Z"]) assert.ok(text.includes(state), state);
});

function gateRecord(overrides = {}) {
  return {
    result_id: "result-exact", wait_id: "wait-exact", attempt_id: "attempt-exact",
    last_checked_at: "2026-12-05T20:05:01Z",
    accepted: {
      kind: "gated", gate: "team.gates.unfamiliar-report", pending_work: "Read the report and finish analysis",
      display: { fields: [
        { key: "ready", label: "Report readiness", type: "boolean" },
        { key: "count", label: "Open findings", type: "integer" },
        { key: "observed", label: "Provider observation", type: "instant" },
        { key: "report", label: "Report artifact", type: "link" },
      ], link_hosts: ["reports.example.org"] },
    },
    evidence: { kind: "observation", observation: {
      outcome: "pending", summary: "Report still processing",
      primary_link: { label: "Report 42", url: "https://reports.example.org/42" },
      facts: {
        ready: { type: "boolean", value: false }, count: { type: "integer", value: 0 },
        observed: { type: "instant", value: null, unknown_reason: "Provider omitted the timestamp" },
        report: { type: "link", value: { label: "Artifact", url: null, warning: "URL removed: unapproved host" } },
        undeclared: { type: "string", value: "Do not show undeclared evidence" },
      },
    } },
    disposition: { disposition: "retry" }, wake: null, ...overrides,
  };
}

test("unknown named gates render pinned labels, unknown facts and safe generic links without provider reads", async () => {
  for (const width of [400, 1000]) {
    const { view, executions } = await dashboard(spaceState());
    const result = gateRecord();
    const issue = {
      ...sortIssues()[0], state: "waiting", group: "waiting", session: null,
      waiting: { ...result.accepted, result, phase: "queued", due: true, queue_position: 2,
        schedule: { next_check_at: "2026-12-05T20:06:01Z" }, on_pass: "wake" },
    };
    view.data = { issues: [issue], condition_runs: [] };
    view.size = { width };
    view.selected = issue.id;
    view.open = true;
    let tree = view.render();
    for (const label of ["gated wait · team.gates.unfamiliar-report", "Report still processing",
      "Pending work: Read the report and finish analysis", "Last check: 2026-12-05T20:05:01Z",
      "Report readiness", "false", "Open findings", "0", "Provider observation",
      "unknown · Provider omitted the timestamp", "Report artifact", "Artifact · URL removed: unapproved host"]) {
      assert.ok(content(tree).includes(label), label);
    }
    assert.ok(!content(tree).includes("Do not show undeclared evidence"));
    assert.ok(content(findElement(tree, `row-${issue.id}`)).some((s) => s.startsWith("due now")));
    let opened;
    findElement(tree, "gate-link-detail-result-exact").click({}, { ...sortContext, open_url: (url) => { opened = url; } });
    assert.equal(opened, "https://reports.example.org/42");
    assert.equal(Object.hasOwn(findElement(tree, "gate-fact-link-detail-result-exact-report"), "click"), false, "removed URLs are not clickable");
    view.view = "queue";
    tree = view.render();
    assert.ok(findElement(tree, `upcoming-${issue.id}`), "named gates enter Upcoming");
    assert.ok(content(tree).includes("Report readiness"), "selected check details show accepted display evidence");
    assert.deepEqual(executions, [], "rendering never executes handlers or queries providers");
  }
});

test("manual waits have decisions but no executable schedule, unlike gated waits", async () => {
  const { view } = await dashboard(spaceState());
  const manual = { ...sortIssues()[0], state: "waiting", group: "waiting", session: null,
    waiting: { kind: "manual", pending_work: "Choose a report" } };
  const gated = { ...manual, id: "gate", waiting: { kind: "gated", gate: "team.gates.unknown",
    pending_work: "Read report", due: false, phase: "scheduled", on_pass: "wake",
    schedule: { next_check_at: "2026-12-10T12:00:00Z" } } };
  view.data = { issues: [manual, gated], condition_runs: [] };
  const text = content(view.detailView({}, manual, Date.now()));
  assert.ok(text.includes("manual wait"));
  assert.ok(text.includes("Pending work: Choose a report"));
  assert.ok(text.includes(`Human: trk resume ${manual.id} --message "<your decision>" --json; or trk close ${manual.id} / trk reopen ${manual.id}.`));
  assert.ok(!text.includes("schedule"));
  assert.ok(!text.includes("never run"));
  assert.equal(findElement(view.detailView({}, manual, Date.now()), `check-${manual.id}`), undefined);
  assert.ok(findElement(view.detailView({}, gated, Date.now()), "check-gate"));
  assert.ok(content(view.detailView({}, gated, Date.now())).some((s) => s.startsWith("not due · next check 2026-12-10")));
  const queue = view.queueView({}, Date.now());
  assert.equal(findElement(queue, `upcoming-${manual.id}`), undefined);
  assert.ok(findElement(queue, "upcoming-gate"));
});

test("durable gate outcome survives delivery failure and is distinct from condition and runner errors", async () => {
  const { view } = await dashboard(spaceState());
  const recovery = "Inspect exact evidence; start a tracked replacement with trk run a --json.";
  const passed = gateRecord({ evidence: { kind: "observation", observation: {
    outcome: "satisfied", summary: "Report ready", facts: {},
  } }, disposition: { disposition: "pass_reopened" },
    wake: { status: "delivery_failed", detail: "Original terminal unavailable", next_action: recovery } });
  const issue = { ...sortIssues()[0], session: null, gate_result: passed };
  view.data = { issues: [issue], condition_runs: [] };
  view.selected = issue.id;
  view.open = true;
  const text = content(view.render());
  for (const label of ["Latest accepted gate evidence", "team.gates.unfamiliar-report · satisfied",
    "Report ready", "Delivery: delivery_failed", "Original terminal unavailable", recovery]) assert.ok(text.includes(label), label);
  assert.ok(!text.includes("team.gates.unfamiliar-report · needs_attention"));
  const attention = gateRecord({ evidence: { kind: "observation", observation: {
    outcome: "needs_attention", summary: "Report rejected", facts: {},
  } } });
  const condition = content(view.gateResult({}, attention, issue.id, "attention"));
  assert.ok(condition.includes("team.gates.unfamiliar-report · needs_attention"));
  assert.ok(!condition.some((s) => s.startsWith("Delivery:") || s.includes("runner error")));
  const runner = gateRecord({ evidence: { kind: "runner_error", error: {
    kind: "protocol", code: "invalid_json", diagnostic: { text: "<literal diagnostic>", truncated: true, original_bytes: 9000 },
  } } });
  const failure = content(view.gateResult({}, runner, issue.id, "runner"));
  for (const label of ["team.gates.unfamiliar-report · runner error", "protocol · invalid_json",
    "<literal diagnostic>", "Diagnostic truncated · 9000 original bytes", "unknown"]) assert.ok(failure.includes(label), label);
  assert.ok(!failure.includes("Report still processing"), "runner failures do not reuse earlier observation facts");
  const noHint = gateRecord({ ...passed, wake: { status: "delivery_failed", detail: "Connection lost" } });
  assert.ok(content(view.gateResult({}, noHint, issue.id, "recovery")).some((s) => s.includes("trk show a --json") && s.includes("trk log a --json") && s.includes("trk run a --json")));
});

test("restored session evidence stays tied to its immediate cause, independent of waiting and latest result", async () => {
  const { view } = await dashboard(spaceState());
  const exact = gateRecord();
  const latest = gateRecord({ result_id: "result-later", wait_id: "wait-later",
    evidence: { kind: "observation", observation: { outcome: "satisfied", summary: "Later observation", facts: {} } } });
  const issue = { ...sortIssues()[0], state: "claimed", session: {
    actor: "agent:omp:original", active: true,
    cause: { kind: "gate_result", result_id: exact.result_id, wait_id: exact.wait_id }, result: exact,
  }, gate_result: latest };
  view.data = { issues: [issue] };
  const text = content(view.detailView({}, issue, Date.now()));
  for (const label of ["Restored session evidence", "gate_result · wait-exact · result-exact",
    "Report still processing", "Latest accepted gate evidence", "Later observation"]) assert.ok(text.includes(label), label);
  const manual = { ...issue, gate_result: null, session: {
    actor: "human:ada@example.com", cause: { kind: "human_resume", wait_id: "manual-wait", event_id: 42, message: "Inspect the report" },
  } };
  const restored = content(view.detailView({}, manual, Date.now()));
  assert.ok(restored.includes("human_resume · manual-wait · 42"));
  assert.ok(restored.includes("Inspect the report"));
  assert.ok(!restored.includes("Restored session evidence"), "manual authorization must not synthesize a gate result");
});

test("release history renders the cause without confusing cancelled reservations with ended sessions", async () => {
  const { view } = await dashboard(spaceState());
  const issue = { ...sortIssues()[0], session: null };
  view.data = { issues: [issue] };
  for (const [payload, phrase] of [
    [{ reason: "waiting" }, "claim ended, waiting"],
    [{ reason: "closed" }, "claim ended (closed)"],
    [{ reason: "expired" }, "lease expired, open again"],
    [{ reason: "stolen" }, "claim taken over"],
    [{ reaped: true }, "session ended, open again"],
    [{ reaped: true, worker_attempt: "attempt-1" }, "reservation cancelled before launch, open again"],
    [{ worker_attempt: "attempt-1" }, "released, open again"],
    [{ reaped: true, worker_attempt: null }, "session ended, open again"],
    [{ reason: "unclaimed" }, "released, open again"],
    [{}, "released, open again"],
  ]) {
    view.detail = { id: issue.id, events: [{ op: "release", payload, actor: "human:test", at: issue.updated_at }] };
    const text = content(view.detailView({}, issue, Date.now()));
    assert.ok(text.includes(phrase), JSON.stringify(payload));
    assert.equal(text.includes("released (waiting)"), false);
    if (payload.reaped === true && typeof payload.worker_attempt === "string") {
      assert.equal(text.some((s) => s.includes("session ended")), false);
    }
  }
});

test("Release confirms the claimant action before dispatching release", async () => {
  const { view } = await dashboard(spaceState());
  const issue = { ...sortIssues()[0], state: "claimed", session: null };
  view.data = { issues: [issue] };
  const dispatched = [];
  view.act = (_cx, _label, args) => dispatched.push(args);
  const cx = { ...sortContext };
  const action = () => findElement(view.actions({}, issue), `release-${issue.id}`);
  assert.deepEqual(content(action()), ["Release"]);
  action().click({}, cx);
  assert.deepEqual(content(action()), ["Release?"]);
  assert.deepEqual(dispatched, []);
  action().click({}, cx);
  assert.deepEqual(dispatched, [["release", issue.id]]);
});
