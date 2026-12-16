import { issueLink, type Snapshot } from './model';

const preference = 'trk.dashboard.attention';

export function attentionNotifications() {
  // Keep this across SSE reconnects. Only successful authorized snapshots move
  // the baseline; a connection error is not an empty attention list.
  let seen = new Map<string, Set<string>>();
  let started = false;

  function enabled(actor: string) {
    if (!actor || !('Notification' in window) || Notification.permission !== 'granted') return false;
    try { return sessionStorage.getItem(preference) === actor; } catch { return false; }
  }

  function disable() {
    try { sessionStorage.removeItem(preference); } catch {}
  }

  async function enable(actor: string, stillAuthorized: () => boolean) {
    if (!actor || !('Notification' in window)) return 'This browser does not support desktop notifications.';
    try {
      if (await Notification.requestPermission() !== 'granted') return 'Browser notification permission was not granted.';
      if (!stillAuthorized()) return '';
      sessionStorage.setItem(preference, actor);
      return 'Desktop notifications enabled for this tab.';
    } catch {
      return 'Desktop notifications are unavailable in this browser or tab.';
    }
  }

  function publish(actor: string, snapshot: Snapshot, currentSession: () => boolean) {
    const next = new Map<string, Set<string>>();
    const notify = started && enabled(actor);
    let failure = '';
    for (const row of snapshot.issues) {
      if (row.group !== 'attention') continue;
      const previous = seen.get(row.id);
      const reasons = new Set(row.attention.filter(reason => !reason.startsWith('Next action: ')));
      // A replaced manual wait is a new decision even when the wording is identical.
      const keys = new Set(Array.from(reasons, reason => JSON.stringify([row.waiting?.wait_id, reason])));
      next.set(row.id, keys);
      if (!notify || failure || !Array.from(keys).some(key => !previous?.has(key))) continue;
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
        disable();
        failure = 'This browser could not show desktop notifications. Notifications are off.';
      }
    }
    seen = next;
    started = true;
    return failure;
  }

  function reset() {
    disable();
    seen.clear();
    started = false;
  }

  return { enable, enabled, disable, publish, reset };
}
