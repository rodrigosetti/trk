import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { SourceTextModule, SyntheticModule } from "node:vm";

const source = await readFile(new URL("./main.js", import.meta.url), "utf8");
class Element {
  constructor() {
    this.nodes = []; this.handlers = {}; this.styles = {};
    return new Proxy(this, { get: (target, key, receiver) => Reflect.get(target, key, receiver) ?? ((...args) => { target.styles[key] = args; return receiver; }) });
  }
  child(node) { this.nodes.push(node); return this; }
  children(nodes) { this.nodes.push(...nodes); return this; }
  when(condition, apply) { return condition ? apply(this) : this; }
  id(id) { this.elementId = id; return this; }
  tooltip(text) { this.tip = text; return this; }
  on_click(fn) { this.handlers.click = fn; return this; }
  on_mouse_down(button, fn) { this.handlers[`down-${button}`] = fn; return this; }
  on_mouse_up(button, fn) { this.handlers[`up-${button}`] = fn; return this; }
  on_mouse_move(fn) { this.handlers.move = fn; return this; }
}
const walk = (node) => typeof node === "object" && node ? [node, ...node.nodes.flatMap(walk)] : [];
const text = (node) => typeof node === "string" ? node : (node?.nodes ?? []).map(text).join(" ");
const counts = (attention, running = 0, ready = 0) => ({ attention, running, ready });
const key = (machine, root) => JSON.stringify([machine, root]);
async function setup() {
  const state = {
    spaces: [{ id: "a", name: "My unchanged name", folder: "/repo", tabs: [{ id: "first" }, { id: "second" }] },
      { id: "b", name: "Other", folder: "/other", tabs: [] }],
    panes: [{ tab: "second", terminal: "t2", cwd: "/wrong" }, { tab: "first", cwd: "/not-terminal" }, { tab: "first", terminal: "t1", cwd: "/repo/sub" }],
    shared: new Map(), commands: [], overlays: [], executions: [],
  };
  const cx = { notify() {}, timer: { every() { throw new Error("checking scheduled a timer"); } }, spawn() { throw new Error("checking spawned work"); } };
  const modules = {
    "gpui-kit": { View: class {}, div: () => new Element(), svg: () => new Element() },
    "gpui-base": { h_flex: () => new Element(), v_flex: () => new Element(), ScrollHandle: { new: () => ({ scroll_to_item() {} }) } },
    herdr: { spaces: () => state.spaces, panes: () => state.panes, machines: () => [],
      shared: k => state.shared.get(k), setShared: (k, v) => state.shared.set(k, v),
      run: (command, args) => state.commands.push({ command, args }), openOverlay: o => state.overlays.push(o),
      exec: async (_bin, args) => { state.executions.push(args); return { code: 0, stdout: args.includes("--show-toplevel") ? "/repo\n" : args.includes("--git-common-dir") ? "/repo/.git\n" : args.includes("symbolic-ref") ? "refs/heads/feature\n" : "2 3\n" }; },
      hc() {}, watchFolder() { throw new Error("unexpected folder watch"); }, theme: () => ({ blocked: "blocked-color" }),
      checking: () => true, window: () => null, layout: () => ({ id: "sidebar", size: { px: 250 } }) },
  };
  const mod = new SourceTextModule(source);
  await mod.link(name => new SyntheticModule(Object.keys(modules[name]), function () {
    for (const [k, v] of Object.entries(modules[name])) this.setExport(k, v);
  }));
  await mod.evaluate();
  const view = new mod.namespace.default(); view.init({}, cx);
  const publish = (machine, root, value) => {
    const registry = state.shared.get("trk.issueCounts") ?? {};
    registry[key(machine, root)] = { dashboard: value };
    state.shared.set("trk.issueCounts", registry);
  };
  return { state, view, cx, publish, row: (w = state.spaces[0], g = null) => view.row({ w, g, i: state.spaces.indexOf(w), tree: null }, { blocked: "blocked-color" }) };
}

test("counts follow tab-order terminal project and isolate spaces, roots, and machines", async () => {
  const { view, state, publish } = await setup();
  publish(null, "/wrong", counts(99)); publish(null, "/repo/sub", counts(1));
  publish("remote", "/repo/sub", counts(7)); publish(null, "/other", counts(4));
  assert.equal(view.issueCounts(state.spaces[0], null).attention, 1);
  assert.equal(view.issueCounts({ ...state.spaces[0], machine: "remote" }, null).attention, 7);
  assert.equal(view.issueCounts(state.spaces[1], null).attention, 4);
  assert.equal(view.issueCounts({ ...state.spaces[0], machine: "another" }, null), null);
  assert.equal(view.issueCounts({ folder: "/repo", tabs: [] }, null), null, "ordinary folders never inherit descendant counts");
});

test("resolved Git roots isolate worktrees and support primary checkouts with separate metadata", async () => {
  const { view, state, publish, cx } = await setup();
  publish("remote", "/repo", counts(6));
  const w = { ...state.spaces[0], machine: "remote" };
  const location = key("remote", "/repo/sub");
  await view.check(location, cx);
  const g = view.git[location];
  assert.equal(g.top, "/repo"); assert.equal(g.linked, false);
  assert.equal(view.issueCounts(w, g).attention, 6);
  assert.equal(view.issueCounts(w, { ...g, linked: true }).attention, 6,
    "stock's linked heuristic also marks primary checkouts with separate Git metadata");
  assert.equal(view.issueCounts(w, { ...g, top: "/linked", linked: true }), null);
  assert.deepEqual([...view.due(Date.now(), state.spaces, state.panes)], [key(null, "/repo/sub"), key(null, "/other")]);
});

test("unavailable counts hide, known zero renders, latest producer and live updates win", async () => {
  const { state, row, publish } = await setup();
  assert.ok(!text(row()).includes("!0"));
  publish(null, "/repo/sub", counts(0));
  assert.match(text(row()), /!0.*↻0.*○0/);
  const entry = state.shared.get("trk.issueCounts")[key(null, "/repo/sub")];
  entry.newer = counts(2, 3, 4);
  assert.match(text(row()), /!2.*↻3.*○4/);
  delete entry.dashboard; entry.dashboard = counts(5, 6, 7);
  assert.match(text(row()), /!5.*↻6.*○7/);
  delete state.shared.get("trk.issueCounts")[key(null, "/repo/sub")];
  assert.ok(!text(row()).includes("!5"));
});

test("Git arrows and issue counts coexist without modifying names and attention is highlighted", async () => {
  const { row, publish } = await setup();
  publish(null, "/repo", counts(2, 3, 4));
  const tree = row(undefined, { top: "/repo", name: "repo", branch: "feature", ahead: 12, behind: 34 });
  assert.match(text(tree), /My unchanged name/);
  assert.match(text(tree), /↑12.*↓34.*!2.*↻3.*○4/);
  for (const arrow of ["↑12", "↓34"]) {
    const node = walk(tree).find(n => n.nodes.includes(arrow));
    assert.ok("flex_none" in node.styles, `${arrow} must not shrink`);
  }
  const attention = walk(tree).find(n => n.nodes.includes("!2"));
  assert.deepEqual(attention.styles.text_color, ["blocked-color"]);
  assert.ok("font_semibold" in attention.styles);
  assert.ok(walk(tree).some(n => n.tip === "Needs you: 2 · In flight: 3 · Ready: 4"));
});

test("row click, context menu and same-machine drag reorder retain stock behavior", async () => {
  const { row, state, cx, publish } = await setup();
  publish(null, "/repo/sub", counts(2, 3, 4));
  const a = row(), b = row(state.spaces[1]);
  a.handlers["down-left"](); a.handlers["up-left"]({}, cx);
  assert.deepEqual(state.commands.pop(), { command: "space.select", args: { id: "a" } });
  a.handlers["down-right"](); assert.deepEqual(state.overlays.at(-1).props.target, { id: "a" });
  a.handlers["down-left"](); b.handlers.move({}, cx); b.handlers["up-left"]({}, cx);
  assert.deepEqual(state.commands.pop(), { command: "space.move", args: { id: "a", index: 2 } });
  state.spaces[1].machine = "remote";
  a.handlers["down-left"](); b.handlers.move({}, cx); b.handlers["up-left"]({}, cx);
  assert.equal(state.commands.length, 0);
});

test("narrow rail retains selection and exposes every count in its tooltip", async () => {
  const { view, state, publish } = await setup();
  publish(null, "/repo/sub", counts(8, 9, 10));
  const rail = view.compact({ w: state.spaces[0], i: 0, g: null }, {});
  const cell = walk(rail).find(n => n.elementId === "space-a");
  assert.equal(cell.tip, "My unchanged name\nNeeds you: 8 · In flight: 9 · Ready: 10");
  cell.handlers.click();
  assert.deepEqual(state.commands.at(-1), { command: "space.select", args: { id: "a" } });
});
