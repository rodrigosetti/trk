// Only the explicit create-in-checkout action uses this directory. Tabs and
// tracker access never depend on a Git checkout or a project database.
export function projectLocation(space, allPanes) {
  for (const tab of space?.tabs ?? []) {
    const pane = allPanes.find((pane) => pane.tab === tab.id && pane.terminal && pane.cwd);
    if (pane) return { cwd: pane.cwd, on: space.machine ?? null };
  }
  return { cwd: space?.folder || null, on: space?.machine ?? null };
}
