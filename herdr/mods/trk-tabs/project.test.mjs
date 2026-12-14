import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

const source = await readFile(new URL("./project.js", import.meta.url), "utf8");
const { projectLocation } = await import(`data:text/javascript;base64,${Buffer.from(source).toString("base64")}`);

test("projectLocation follows space tab order and ignores nonterminals and foreign panes", () => {
  const space = Object.freeze({
    folder: "/fallback",
    machine: "remote",
    tabs: Object.freeze([{ id: "dashboard" }, { id: "first" }, { id: "second" }]),
  });
  const panes = Object.freeze([
    { tab: "foreign", terminal: "other", cwd: "/other" },
    { tab: "second", terminal: "second-terminal", cwd: "/second" },
    { tab: "dashboard", terminal: null, cwd: "/not-a-terminal" },
    { tab: "first", terminal: "first-terminal", cwd: "/first" },
  ]);
  assert.deepEqual(projectLocation(space, panes), { cwd: "/first", on: "remote" });
});

test("projectLocation falls back only to the space folder and never needs focus", () => {
  assert.deepEqual(projectLocation({ folder: "/own", tabs: [{ id: "one" }] }, [
    { tab: "one", terminal: "terminal", cwd: null },
    { tab: "foreign", terminal: "other", cwd: "/foreign" },
  ]), { cwd: "/own", on: null });
  assert.deepEqual(projectLocation({ folder: "", machine: "remote", tabs: [] }, []), { cwd: null, on: "remote" });
  assert.deepEqual(projectLocation(null, []), { cwd: null, on: null });
});
