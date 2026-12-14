import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { SourceTextModule, SyntheticModule } from "node:vm";

const source = await readFile(new URL("./main.js", import.meta.url), "utf8");
const panelSource = await readFile(new URL("../trk/main.js", import.meta.url), "utf8");
const locationSource = await readFile(new URL("./project.js", import.meta.url), "utf8");
class Element {
  constructor() {
    this.nodes = [];
    this.handlers = {};
    return new Proxy(this, { get: (target, key, receiver) => Reflect.get(target, key, receiver) ?? (() => receiver) });
  }
  child(node) { this.nodes.push(node); return this; }
  children(nodes) { this.nodes.push(...nodes); return this; }
  when(condition, apply) { return condition ? apply(this) : this; }
  id(value) { this.elementId = value; return this; }
  on_click(fn) { this.handlers.click = fn; return this; }
  on_mouse_up(button, fn) { this.handlers[`up-${button}`] = fn; return this; }
  on_mouse_down(button, fn) { this.handlers[`down-${button}`] = fn; return this; }
}
function find(node, id) {
  if (node?.elementId === id) return node;
  for (const child of node?.nodes ?? []) { const found = find(child, id); if (found) return found; }
}

async function setup() {
  const state = {
    spaces: [
      { id: "a", active: true, folder: "/a", machine: null, tabs: [{ id: "a1", active: true }, { id: "a2", active: false }] },
      { id: "b", active: false, folder: "/b", machine: "remote", tabs: [{ id: "b1", active: true }] },
    ],
    panes: [{ pane: "pa1", terminal: "ta1", tab: "a1", cwd: "/a", focused: true }, { pane: "pa2", terminal: "ta2", tab: "a2", cwd: "/a" }, { pane: "pb1", terminal: "tb1", tab: "b1", cwd: "/b" }],
    focus: { pane: "pa1", terminal: "ta1" },
    layout: { id: "trk-content", active: "work-body" },
    shared: new Map(), commands: [], executions: [], overlays: [], panelFocused: false,
  };
  const modules = {
    "gpui-kit": { View: class {}, div: () => new Element(), svg: () => new Element(), image: () => new Element() },
    "gpui-base": {
      h_flex: () => new Element(), v_flex: () => new Element(), h_resizable() {}, resizable_panel() {},
      InputState: { new: () => ({ on() {}, focus() { state.panelFocused = false; }, set_value() {} }) },
      Input: {}, TextView: {}, Tabs: {}, Tab: {},
      ScrollHandle: { new: () => ({ scroll_to_item() {} }) },
    },
    "./project.js": await import(`data:text/javascript;base64,${Buffer.from(locationSource).toString("base64")}`),
    herdr: {
      spaces: () => state.spaces, panes: () => state.panes, focused: () => state.focus,
      layout: () => state.layout, settings: () => ({ zoom: 1 }), theme: () => ({}),
      shared: (key) => state.shared.get(key), setShared: (key, value) => state.shared.set(key, value),
      window: () => ({ visible: true }), checking: () => true, nextCommand() {}, watchFolder() {},
      openOverlay: (overlay) => { state.overlays.push(overlay); state.panelFocused = false; },
      props: () => ({ fixedTab: true }), agents: () => [], terminals: () => [],
      notify() {}, setBadge() {}, setAgentOrder() {},
      exec: (...args) => state.executions.push(args),
      run: (command, args) => {
        state.commands.push({ command, args });
        if (command === "layout.select") state.layout.active = args.child;
        if (command === "terminal.peek") {
          state.overlays.push({ mod: "peek", terminal: args.terminal });
          state.panelFocused = false;
          state.focus = { pane: null, terminal: args.terminal, shown: args.terminal, agent: args.terminal };
        }
        if (command === "space.select") for (const space of state.spaces) space.active = space.id === args.id;
        if (command === "tab.select") {
          for (const space of state.spaces) if (space.tabs.some((t) => t.id === args.id)) {
            for (const tab of space.tabs) tab.active = tab.id === args.id;
          }
        }
        if (command === "pane.focus") {
          const pane = state.panes.find((p) => args.pane ? p.pane === args.pane : p.terminal === args.terminal);
          state.focus = { pane: pane.pane, terminal: pane.terminal };
        }
        if (command === "pane.focus" || command === "tab.select") state.panelFocused = false;
      },
    },
  };
  const mod = new SourceTextModule(source);
  await mod.link((name) => new SyntheticModule(Object.keys(modules[name]), function () {
    for (const [key, value] of Object.entries(modules[name])) this.setExport(key, value);
  }));
  await mod.evaluate();
  const view = new mod.namespace.default();
  view.init({}, { focus_handle: () => ({ focus() {} }) });
  const panelMod = new SourceTextModule(panelSource);
  await panelMod.link((name) => new SyntheticModule(Object.keys(modules[name]), function () {
    for (const [key, value] of Object.entries(modules[name])) this.setExport(key, value);
  }));
  await panelMod.evaluate();
  const panel = new panelMod.namespace.default();
  panel.init({}, { focus_handle: () => ({ focus() { state.panelFocused = true; }, is_focused: () => state.panelFocused }) });
  panel.agentsBy = new Map();
  panel.panesBy = new Map(state.panes.map((pane) => [pane.terminal, pane]));
  panel.liveTerminals = new Set(state.panes.map((pane) => pane.terminal));
  const cx = { notify() {}, stop_propagation() {} };
  const switchSpace = (id) => {
    for (const space of state.spaces) space.active = space.id === id;
    const tab = state.spaces.find((s) => s.active).tabs.find((t) => t.active);
    const pane = state.panes.find((p) => p.tab === tab.id);
    state.focus = { pane: pane.pane, terminal: pane.terminal };
    view.sync();
  };
  const follow = () => {
    const loc = panel.location();
    panel.context = { ...loc, key: JSON.stringify(loc) };
    panel.follow(cx);
    return view.render();
  };
  return { view, panel, follow, state, cx, switchSpace };
}

test("the fixed entry needs no repository or discovery, steals no selection, and has no close or drag handlers", async () => {
  const { view, state, cx } = await setup();
  const tree = view.render();
  assert.equal(state.layout.active, "work-body");
  const strip = find(tree, "tab-scroll");
  assert.equal(strip.nodes[0].elementId, "trk-fixed-tab");
  assert.equal(strip.nodes.filter((node) => node.elementId === "trk-fixed-tab").length, 1);
  const fixed = strip.nodes[0];
  assert.equal(fixed.handlers["up-left"], undefined);
  assert.equal(fixed.handlers["down-right"], undefined);
  assert.equal(find(fixed, "close-dashboard"), undefined);
  fixed.handlers.click({}, cx);
  assert.equal(state.layout.active, "trk-dashboard");
  assert.equal(state.shared.get("trk-tabs.project").cwd, "/a");
  assert.equal(state.spaces[0].tabs[0].active, true);
  assert.ok(!state.commands.some(({ command }) => ["tab.new", "tab.move", "tab.close", "pane.close"].includes(command)));
});

test("virtual next/previous/index selection includes the fixed tab without changing native ordering", async () => {
  const { view, state } = await setup();
  view.dispatch("tab.select", { index: 1 });
  assert.equal(state.layout.active, "trk-dashboard");
  view.dispatch("tab.next");
  assert.equal(state.spaces[0].tabs.find((t) => t.active).id, "a1");
  assert.equal(state.layout.active, "work-body");
  view.dispatch("tab.prev");
  assert.equal(state.layout.active, "trk-dashboard");
  view.dispatch("tab.prev");
  assert.equal(state.spaces[0].tabs.find((t) => t.active).id, "a2");
  view.dispatch("tab.next");
  assert.equal(state.layout.active, "trk-dashboard");
  view.dispatch("tab.select", { index: "2" });
  assert.equal(state.spaces[0].tabs.find((t) => t.active).id, "a1");
  assert.deepEqual(state.spaces[0].tabs.map((t) => t.id), ["a1", "a2"]);
});

test("the dashboard stays selected when the checkout changes and follows the space's machine", async () => {
  const { view, state, switchSpace } = await setup();
  view.dashboard();
  switchSpace("b");
  assert.equal(state.shared.get("trk-tabs.project"), null);
  assert.equal(state.layout.active, "work-body");
  view.dashboard();
  assert.equal(state.shared.get("trk-tabs.project").on, "remote");
  switchSpace("a");
  assert.equal(state.layout.active, "trk-dashboard");
  assert.equal(state.shared.get("trk-tabs.project").cwd, "/a");
  state.panes[0].cwd = "/different";
  view.sync();
  assert.equal(state.layout.active, "trk-dashboard");
  assert.equal(state.shared.get("trk-tabs.project").cwd, "/different");
  assert.deepEqual(state.executions, []);
});

test("Peek, unrelated focus transfers, prompts and background activity preserve the fixed selection", async () => {
  const { view, panel, follow, state, cx } = await setup();
  view.dashboard();
  follow();
  const pin = state.shared.get("trk-tabs.project");
  const assertDashboard = () => {
    follow();
    assert.equal(state.layout.active, "trk-dashboard");
    assert.equal(view.selected, "dashboard");
    assert.deepEqual(state.shared.get("trk-tabs.project"), pin);
  };
  // Exercise the real dashboard action, not a Peek-specific selection workaround.
  panel.data = { issues: [] };
  const issue = { id: "session", session: { terminal: "ta2" } };
  find(panel.actions({}, issue), "peek-session").handlers.click({}, cx);
  assert.equal(state.overlays.at(-1).mod, "peek");
  assertDashboard();
  state.overlays.pop();
  state.focus = { pane: "pa1", terminal: "ta1" };
  assertDashboard();
  state.panelFocused = false;
  state.focus = { pane: "pa2", terminal: "ta2" };
  assertDashboard();
  // A different layout terminal or sidebar can take focus without selecting a tab.
  state.panelFocused = false;
  state.focus = { pane: null, terminal: "unrelated", shown: null, agent: null };
  assertDashboard();
  assert.equal(state.panelFocused, false, "sync must not steal the keyboard back");
  state.focus = null;
  assertDashboard();
  panel.ask({ kind: "create" });
  assertDashboard();
  panel.prompt = null;
  find(view.render(), "tab-new").handlers.click({}, cx);
  assert.equal(state.overlays.at(-1).mod, "new-menu");
  assertDashboard();
  state.overlays.pop();
  assertDashboard();
  view.dispatch("tab.rename", { id: "a1" });
  assertDashboard();
  view.dispatch("tab.new", { focus: false });
  state.spaces[0].tabs.push({ id: "background", active: false, status: "working" });
  state.panes[0].status = "blocked";
  assertDashboard();
});

test("deliberate same-tab clicks, Go to session, keyboard and direct native tab navigation reveal work", async () => {
  const { view, panel, follow, state, cx } = await setup();
  view.dashboard();
  follow();
  find(view.render(), "tab-a1").handlers["up-left"]({}, cx);
  assert.equal(state.layout.active, "work-body");
  assert.equal(state.commands.at(-1).command, "pane.focus");
  view.dashboard();
  follow();
  panel.go({ id: "session", session: { terminal: "ta1" } });
  view.render();
  assert.equal(state.layout.active, "work-body", "Go to session must reveal the already-active underlying tab");
  const oldReveal = state.shared.get("trk-tabs.reveal");
  view.dashboard();
  follow();
  state.shared.set("trk-tabs.reveal", oldReveal);
  view.sync();
  assert.equal(state.layout.active, "trk-dashboard", "old navigation cannot cancel a new selection");
  view.dispatch("agent.next");
  assert.equal(state.layout.active, "work-body");
  assert.equal(state.commands.at(-1).command, "agent.next");
  view.dashboard();
  view.dispatch("tab.next");
  assert.equal(state.layout.active, "work-body");
  view.dashboard();
  state.spaces[0].tabs[0].active = false;
  state.spaces[0].tabs[1].active = true;
  view.sync();
  assert.equal(state.layout.active, "work-body", "direct native tab changes remain navigation");
  view.dashboard();
  follow();
  panel.liveTerminals.add("hidden");
  panel.go({ id: "hidden-session", session: { terminal: "hidden" } });
  assert.equal(state.commands.at(-1).command, "terminal.peek");
  assert.equal(state.layout.active, "trk-dashboard");
  view.dashboard();
  follow();
  find(panel.actions({}, { id: "edit-session" }), "edit-edit-session").handlers.click({}, cx);
  view.sync();
  assert.equal(state.layout.active, "trk-dashboard", "The tag editor stays in the dashboard");
  find(panel.promptBox({}), "prompt-editor").handlers.click({}, cx);
  view.sync();
  assert.equal(state.layout.active, "work-body", "Open full editor reveals its native split");
  view.dashboard();
  follow();
  panel.data = { queue: {} };
  panel.context.dir = "/a/.trk";
  find(panel.queueControls({}), "queue-log").handlers.click({}, cx);
  view.sync();
  assert.equal(state.layout.active, "work-body", "Queue Log reveals its native split");
});

test("cross-space Go reveals its destination once and preserves per-space restore and stale-event protection", async () => {
  const { view, panel, follow, state, switchSpace } = await setup();
  view.dashboard();
  follow();
  const oldPin = state.shared.get("trk-tabs.project");
  switchSpace("b");
  view.dashboard();
  switchSpace("a");
  follow();
  assert.notEqual(state.shared.get("trk-tabs.project").epoch, oldPin.epoch);
  state.shared.set("trk-tabs.reveal", { ...oldPin, target: "a" });
  view.sync();
  assert.equal(state.layout.active, "trk-dashboard");
  panel.go({ id: "remote-session", session: { terminal: "tb1" } });
  view.sync();
  assert.equal(state.layout.active, "work-body", "intentional navigation overrides destination's saved dashboard");
  view.dashboard();
  view.sync();
  assert.equal(state.layout.active, "trk-dashboard", "a consumed navigation event cannot replay");
  switchSpace("a");
  assert.equal(state.layout.active, "trk-dashboard", "the source space retains its selection");
  switchSpace("b");
  assert.equal(state.layout.active, "trk-dashboard");
});

test("all layout close paths are harmless on dashboard, and forward normally on native work", async () => {
  const { view, state } = await setup();
  view.dashboard();
  const before = state.commands.length;
  for (const command of ["tab.close", "pane.close", "space.close"]) view.dispatch(command);
  assert.equal(state.commands.length, before);
  assert.equal(state.layout.active, "trk-dashboard");
  view.ordinary("a1");
  for (const command of ["tab.close", "pane.close", "space.close"]) view.dispatch(command);
  assert.deepEqual(state.commands.slice(-3).map((c) => c.command), ["tab.close", "pane.close", "space.close"]);
});

test("even a remote space without a terminal folder has a dashboard, never a local fallback", async () => {
  const { view, panel, state, switchSpace } = await setup();
  state.spaces[1].folder = "";
  state.panes[2].cwd = null;
  switchSpace("b");
  view.dashboard();
  assert.equal(state.layout.active, "trk-dashboard");
  assert.equal(panel.location().on, "remote");
  assert.equal(panel.location().cwd, null);
});
