import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { stripTypeScriptTypes } from "node:module";
import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";

// Exercise the exact TypeScript file template shipped by the standard adapter.
const authority = { TRK_HOME: "/state/a 'tracker'", TRK_ACTOR: "agent:omp:managed", TRK_RUN_ID: "run" };
const command = "/tools with spaces/trk";
const source = execFileSync("python3", ["-c", `
import pathlib, tomllib
config = tomllib.loads(pathlib.Path("bundles/standard/compute.toml").read_text())
print(config["harnesses"]["omp"]["files"]["{{ session_dir }}/trk-issue.ts"], end="")
`], { encoding: "utf8", cwd: new URL("../..", import.meta.url) })
	.replace("{{ trk_authority | tojson }}", JSON.stringify(authority))
	.replace("{{ trk_command | tojson }}", JSON.stringify(command));
const { default: extension } = await import("data:text/javascript;base64," +
	Buffer.from(stripTypeScriptTypes(source)).toString("base64")) as { default: (pi: ExtensionAPI) => void };

type Rows = { render(width: number): readonly string[]; handleInput(data: string): void };
type Context = { cwd: string; hasUI: boolean; mode: string; ui: object };
type Handler = (event: object, ctx: Context) => Promise<void>;
type Command = { handler(args: string, ctx: Context): Promise<void> };
type Response = { ok: boolean; data?: { id: string | undefined; state: string; title: string; repository?: {primary_root: string} | null; description?: string; mentions?: object; waiting?: { pending_work: string }; links?: { url: string; label: string | null }[] }; error?: { code: string } };
const withoutLinks = (text: string) => text.replace(/\x1b\]8;;[^\x1b]*\x1b\\/g, "");

function setup(id: string | undefined = "01234", mode = "tui") {
	const old = process.env.TRK_ISSUE;
	if (id) process.env.TRK_ISSUE = id; else delete process.env.TRK_ISSUE;
	const events = new Map<string, Handler>();
	const commands = new Map<string, Command>();
	const calls: unknown[] = [];
	let widget: Pick<Rows, "render"> | undefined;
	let view: Rows | undefined;
	let closed = false;
	let response: Response = { ok: true, data: { id, state: "claimed", title: "The complete issue title" } };
	let code = 0;
	const ctx = { cwd: process.cwd(), hasUI: true, mode, ui: {
		setWidget(_key: string, content: () => Pick<Rows, "render">) { widget = content(); },
		async custom(factory: (ui: { size(): { rows: number }; requestRender(): void }, theme: object, keys: object, done: () => void) => Rows) {
			view = factory({ size: () => ({ rows: 40 }), requestRender() {} }, {}, {}, () => { closed = true; });
		},
	} };
	extension({
		on(name: string, handler: Handler) { events.set(name, handler); },
		registerCommand(name: string, command: Command) { commands.set(name, command); },
		async exec(...args: unknown[]) { calls.push(args); return { code, stdout: JSON.stringify(response), stderr: "" }; },
	// Only the extension's used host surface is implemented in this isolated test double.
	} as unknown as ExtensionAPI);
	if (old === undefined) delete process.env.TRK_ISSUE; else process.env.TRK_ISSUE = old;
	return {
		calls, events, commands, ctx,
		get widget() { return widget?.render(120).map(withoutLinks); }, get view() { return view; }, get closed() { return closed; },
		status(width: number) { return widget?.render(width).join("\n"); },
		set response(value: Response) { response = value; }, set code(value: number) { code = value; },
		async event(name: string) { await events.get(name)?.({}, ctx); },
		async details() { await commands.get("trk")!.handler("", ctx); return withoutLinks(view!.render(120).join("\n")); },
	};
}

function lookup(id: string, cwd: string) {
	return ["/usr/bin/env", ["-u", "TRK_AUTHORITY_GENERATION",
		`TRK_HOME=${authority.TRK_HOME}`, `TRK_ACTOR=${authority.TRK_ACTOR}`, `TRK_RUN_ID=${authority.TRK_RUN_ID}`,
		command, "show", id, "--json"], { cwd, timeout: 5000 }];
}

test("startup handles absent/empty links and calls only inherited-context trk show", async () => {
	const app = setup();
	await app.event("session_start");
	assert.deepEqual(app.widget, ["01234 · claimed · The complete issue title"]);
	assert.deepEqual(app.calls, [lookup("01234", process.cwd())]);
	app.ctx.cwd = "/another/checkout";
	await app.event("session_switch");
	assert.deepEqual(app.calls[1], lookup("01234", app.ctx.cwd));
	assert.match(await app.details(), /No links/);
	app.response = { ok: true, data: { id: "01234", state: "open", title: "Empty", links: [] } };
	await app.event("agent_end");
	assert.deepEqual(app.widget, ["01234 · open · Empty"]);
});

test("fresh command and turn refresh preserve link order, labels and generic URLs", async () => {
	const app = setup();
	await app.event("session_start");
	app.response = { ok: true, data: { id: "01234", state: "waiting", title: "Full title " + "long ".repeat(50),
		waiting: { pending_work: "Awaiting design decision" }, links: [
			{ url: "https://example.org/design", label: "Design document" },
			{ url: "https://example.net/build/42", label: null },
			{ url: "mailto:team@example.org", label: "Contact" },
		] } };
	const details = await app.details();
	assert.match(app.widget![0], /^01234 · waiting · Design document \+2 · Full title/);
	assert.ok(app.status(120)!.includes("\x1b]8;;https://example.org/design\x1b\\Design document\x1b]8;;\x1b\\"));
	for (const url of ["https://example.org/design", "https://example.net/build/42", "mailto:team@example.org"]) {
		assert.ok(app.view!.render(120).join("\n").includes(`\x1b]8;;${url}\x1b\\`));
	}
	assert.ok(details.replaceAll("\n", "").includes("Full title " + "long ".repeat(50)));
	for (const value of ["Awaiting design decision", "Design document", "https://example.org/design", "https://example.net/build/42", "Contact", "mailto:team@example.org"]) assert.ok(details.includes(value));
	app.response = { ok: true, data: { id: "01234", state: "waiting", title: "Updated", links: [{ url: "https://example.org/new", label: "" }, { url: "https://example.org/design", label: "Design document" }, { url: "https://example.net/build/42", label: null }, { url: "mailto:team@example.org", label: "Contact" }] } };
	await app.event("agent_end");
	assert.match(app.widget![0], /^01234 · waiting · https:\/\/example.org\/new \+3/);
	// The host clips widgets from the right, so narrow terminals retain ID before title.
	assert.equal(app.widget![0].slice(0, 5), "01234");
	app.view!.handleInput("\x1b[B");
	app.view!.render(20);
	app.view!.handleInput("\x1b");
	assert.equal(app.closed, true);
});
test("repository and read-only mention traversal use stored identities, not cwd", async () => {
	const app = setup();
	app.response = { ok: true, data: { id: "01234", title: "Origin", state: "claimed",
		repository: { primary_root: "/work/one/api" }, description: "See #00002 ../api:old-x",
		mentions: { description: [{ id: "00002", resolved: true },
			{ id: "old-x", text: "../api:old-x", resolved: false, error: "ambiguous source" }], answers: {}, notes: [] } } };
	assert.match(await app.details(), /\/work\/one\/api/);
	assert.match(app.widget![0], /claimed · api · Origin/);
	const view = app.view!;
	app.response = { ok: true, data: { id: "00002", title: "Elsewhere", state: "closed", repository: null } };
	await view.handleInput("#");
	await view.handleInput("\r");
	assert.match(view.render(120).join(" "), /Elsewhere No repository/);
	assert.match(app.widget![0], /01234 · claimed/);
	await view.handleInput("\x1b");
	assert.match(view.render(120).join(" "), /See #00002 \.\.\/api:old-x/);
	await view.handleInput("#");
	await view.handleInput("\r");
	assert.match(view.render(120).join(" "), /ambiguous source/);
	assert.equal(app.calls.length, 2);
});

test("lookup failure clears old state and links, including command details", async () => {
	const app = setup("Legacy-A7");
	await app.event("session_start");
	app.code = 1;
	await app.event("agent_end");
	assert.deepEqual(app.widget, ["Legacy-A7"]);
	assert.match(await app.details(), /Tracker lookup failed/);
	app.code = 0;
	app.response = { ok: false, error: { code: "not_found" } };
	await app.event("session_start");
	assert.deepEqual(app.widget, ["Legacy-A7"]);
	app.response = { ok: true, data: { id: "legacy-a7", state: "open", title: "Different issue" } };
	await app.event("session_start");
	assert.deepEqual(app.widget, ["Legacy-A7"]);
	assert.deepEqual(app.calls[0], lookup("Legacy-A7", process.cwd()));
});

test("missing context and noninteractive mode perform no lookup or UI writes", async () => {
	const absent = setup("");
	assert.equal(absent.events.size, 0);
	assert.equal(absent.commands.size, 0);
	assert.equal(absent.calls.length, 0);
	assert.equal(absent.widget, undefined);
	const print = setup("01234", "print");
	await print.event("session_start");
	await print.event("agent_end");
	await print.commands.get("trk")!.handler("", print.ctx);
	assert.equal(print.calls.length, 0);
	assert.equal(print.widget, undefined);
});

test("truncated PR labels retain exact stored OSC 8 targets and narrow widths retain ID", async () => {
	const app = setup();
	const url = "https://example.org/repo/pull/42?tab=files#diff-123";
	app.response = { ok: true, data: { id: "01234", state: "open", title: "Title", links: [
		{ url, label: "PR #42: " + "Long label ".repeat(10) },
	] } };
	await app.event("session_start");
	const narrow = app.status(40)!;
	assert.ok(narrow.includes(`\x1b]8;;${url}\x1b\\PR #42:`));
	assert.ok(narrow.endsWith("…\x1b]8;;\x1b\\"));
	assert.ok(withoutLinks(narrow).length <= 40);
	assert.equal(app.status(5), "01234 · open");
});

test("details close on terminal-protocol Escape and Enter, not key releases", async () => {
	for (const key of ["\x1b", "\x1b[27u", "\x1b[27;1u", "\x1b[27;1:1u", "\x1b[13u"]) {
		const app = setup();
		await app.details();
		app.view!.handleInput("\x1b[27;1:3u");
		assert.equal(app.closed, false);
		app.view!.handleInput(key);
		assert.equal(app.closed, true, JSON.stringify(key));
	}
});
