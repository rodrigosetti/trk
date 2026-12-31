import type { Automation, Catalog, Destination, Detail, Gates, Navigation, Preview, Receipt, RunPreview, Runs, SessionReceipt, Snapshot } from './model';

// Never follow an API redirect or send cookies.
const local = { credentials: 'omit', redirect: 'error', mode: 'same-origin' } as const;
// WebKit sends Origin: null on POST if it inherits the page's no-referrer policy.
const localPost = { ...local, method: 'POST', referrerPolicy: 'same-origin' } as const;

export async function pair(code: string): Promise<string> {
  const response = await fetch('/api/v1/session', {
    ...localPost, headers: { 'Content-Type': 'application/json' },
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

export async function identify(token: string): Promise<{ kind: 'reader' } | { kind: 'human'; actor: string }> {
  const response = await read('session', token, AbortSignal.timeout(15000));
  return response.json();
}

export async function recordActivity(token: string) {
  const response = await fetch('/api/v1/session/activity', {
    ...localPost, headers: { Authorization: `Bearer ${token}` },
    signal: AbortSignal.timeout(15000),
  });
  if (!response.ok) throw response.status;
}

export class Rejection extends Error {
  readonly status: number;
  constructor(status: number, code: string) {
    super(code);
    this.status = status;
  }
}

async function post<T>(path: string, token: string, body: string, key?: string): Promise<T> {
  const headers = new Headers({ Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' });
  if (key) headers.set('Idempotency-Key', key);
  const response = await fetch('/api/v1/' + path, {
    ...localPost, headers, body, signal: AbortSignal.timeout(15000),
  });
  if (!response.ok) {
    // Request-size and JSON rejections can precede the API error envelope.
    const data = await response.json().catch(() => null);
    throw new Rejection(response.status, data?.error?.code ?? `HTTP ${response.status}`);
  }
  return response.json();
}

export function catalog(token: string, checkout: string) {
  return post<Catalog>('catalog', token, JSON.stringify(checkout ? { checkout } : {}));
}

export function preview(token: string, body: string) {
  return post<Preview>('preview', token, body);
}

export function submit(token: string, request: { body: string; key: string }) {
  return post<Receipt>('operations', token, request.body, request.key);
}

export async function detail(id: string, token: string, signal: AbortSignal): Promise<Detail> {
  const response = await read('issues/' + encodeURIComponent(id), token, signal);
  return response.json();
}

export async function navigation(token: string, signal: AbortSignal): Promise<Navigation> {
  return (await read('navigation', token, signal)).json();
}

export async function savedView(name: string, token: string, signal: AbortSignal): Promise<string[]> {
  return (await read('navigation/views/' + encodeURIComponent(name), token, signal)).json();
}

export async function runs(id: string, token: string, signal: AbortSignal): Promise<Runs> {
  const response = await read(`issues/${encodeURIComponent(id)}/runs`, token, signal);
  return response.json();
}

export function terminalAvailability(token: string, issue: string, run_id: string, generation: number) {
  return post<{ available: boolean }>('terminal/availability', token, JSON.stringify({ issue, run_id, generation }));
}

export async function gates(id: string, token: string): Promise<Gates> {
  const response = await read(`issues/${encodeURIComponent(id)}/gates`, token, AbortSignal.timeout(15000));
  return response.json();
}

export function runPreview(token: string, issue: string, destination?: Destination, note?: string) {
  return post<RunPreview>('run-preview', token, JSON.stringify({ issue, destination, note }));
}

export async function automation(token: string, signal: AbortSignal): Promise<Automation> {
  return (await read('automation', token, signal)).json();
}

export async function supervisorLog(token: string): Promise<string> {
  const response = await read('automation/log', token, AbortSignal.timeout(15000));
  return (await response.json()).text;
}

export function control(token: string, body: string, key: string) {
  return post<{ outcome: string; remote?: unknown[] }>('automation/actions', token, body, key);
}

export function sessionAction(token: string, request: { body: string; key: string }) {
  return post<SessionReceipt>('session-actions', token, request.body, request.key);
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
