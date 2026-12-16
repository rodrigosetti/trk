import type { Detail, Snapshot } from './model';

// Credentials exist only in this page. Never follow an API redirect or send cookies.
const local = { credentials: 'omit', redirect: 'error', mode: 'same-origin' } as const;

export async function pair(code: string): Promise<string> {
  const response = await fetch('/api/v1/session', {
    ...local, method: 'POST', headers: { 'Content-Type': 'application/json' },
    // WebKit sends Origin: null on this POST if it inherits the page's no-referrer policy.
    referrerPolicy: 'same-origin',
    body: JSON.stringify({ code: code.trim() }),
  });
  if (!response.ok) throw new Error('Pairing failed');
  return (await response.json()).token;
}

async function read(path: string, token: string, signal: AbortSignal) {
  const response = await fetch('/api/v1/' + path, {
    ...local, headers: { Authorization: `Bearer ${token}` }, signal,
  });
  if (!response.ok) throw response.status;
  return response;
}

export async function detail(id: string, token: string, signal: AbortSignal): Promise<Detail> {
  const response = await read('issues/' + encodeURIComponent(id), token, signal);
  return response.json();
}

// Every data frame means refetch, including the initial resync. Preserve incomplete
// lines across reads, ignore keep-alive comments and coalesce frames in one chunk.
export async function follow(token: string, signal: AbortSignal, publish: (snapshot: Snapshot) => void) {
  const events = await read('events', token, signal);
  const reader = events.body!.pipeThrough(new TextDecoderStream()).getReader();
  let pending = '';
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) return;
      const lines = (pending + value).split('\n');
      pending = lines.pop()!;
      if (lines.some(line => line.startsWith('data:'))) {
        const response = await read('dashboard', token, signal);
        const snapshot = await response.json();
        if (!signal.aborted) publish(snapshot);
      }
    }
  } finally {
    await reader.cancel();
  }
}
