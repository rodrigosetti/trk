import { issueLink, type Snapshot } from './model';

export function attentionNotifications() {
  // Keep this across SSE reconnects. Only successful authorized snapshots move
  // the baseline; a connection error is not an empty attention list.
  let seen: Set<string> | undefined;
  let requested = false;

  function requestPermission() {
    if (requested || typeof Notification === 'undefined' || Notification.permission !== 'default') return;
    // Call synchronously from the trusted gesture. Only the browser's live
    // permission matters; dismissal or rejection must not trigger another prompt.
    requested = true;
    try { void Notification.requestPermission()?.catch(() => {}); } catch {}
  }

  function publish(snapshot: Snapshot, currentSession: () => boolean) {
    const next = new Set<string>();
    const notify = seen !== undefined && typeof Notification !== 'undefined' && Notification.permission === 'granted';
    for (const row of snapshot.issues) {
      if (row.group !== 'attention') continue;
      next.add(row.id);
      if (!notify || seen?.has(row.id)) continue;
      try {
        const runId = row.session?.run_id;
        const link = issueLink(new URLSearchParams(), row.id, runId);
        const notification = new Notification(`trk · #${row.id} needs attention`, {
          body: row.title, tag: `trk-attention-${row.id}`,
        });
        notification.onclick = () => {
          notification.close();
          if (!currentSession()) return;
          window.focus();
          location.hash = link;
        };
      } catch {
        // A browser may expose the API without supporting desktop delivery.
      }
    }
    seen = next;
  }

  function reset() {
    seen = undefined;
  }

  return { requestPermission, publish, reset };
}
