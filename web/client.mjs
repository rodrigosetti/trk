import { routes, serverProtocol } from './routes.mjs';
export { apiVersion, serverProtocol } from './routes.mjs';

export class Rejection extends Error {
  constructor(status, code) {
    super(code);
    this.status = status;
  }
}

// Node's fetch does not support Unix sockets. Keep private grants off TCP,
// including redirects, proxies and any connection pooled for another home.
async function local(socketPath, path, { method, headers, signal, body }) {
  const [{ request }, { Readable }, { dirname }, { lstat, stat }] = await Promise.all([
    import('node:http'), import('node:stream'), import('node:path'), import('node:fs/promises'),
  ]);
  const dir = dirname(socketPath);
  const [socket, parent, home] = await Promise.all([lstat(socketPath), lstat(dir), stat(dirname(dir))]);
  const uid = process.geteuid();
  if (!socket.isSocket() || socket.uid !== uid || (socket.mode & 0o600) !== 0o600 ||
      !parent.isDirectory() || parent.uid !== uid || (parent.mode & 0o777) !== 0o700 ||
      home.uid !== uid || (home.mode & 0o022) !== 0) {
    throw new Error('Expected a private trk server socket owned by this user');
  }
  return new Promise((resolve, reject) => {
    const req = request({
      socketPath, path, method, signal, agent: false, headers: { ...headers, Host: 'localhost' },
    }, incoming => {
      const status = incoming.statusCode;
      const empty = status === 204 || status === 304;
      if (empty) incoming.resume();
      resolve(new Response(empty ? null : Readable.toWeb(incoming), { status, headers: incoming.headers }));
    });
    req.on('error', reject);
    req.end(body);
  });
}

function terminal(route, { token, issue, run_id, generation }) {
  const url = new URL(route.path, location.origin);
  url.protocol = location.protocol === 'https:' ? 'wss:' : 'ws:';
  const socket = new WebSocket(url, route.websocket);
  socket.binaryType = 'arraybuffer';
  socket.addEventListener('open', () => {
    socket.send(JSON.stringify({ token, issue, run_id, generation }));
  }, { once: true });
  return socket;
}

async function invoke(socketPath, name, route, args = {}) {
  let path = route.path.replace(/\{(\w+)\}/g, (_, key) => {
    const value = args[key];
    if (!value || value === '.' || value === '..') throw new TypeError(`Invalid path parameter: ${key}`);
    return encodeURIComponent(value);
  });
  if (route.query) {
    const query = new URLSearchParams();
    for (const key of route.query) if (args[key] !== undefined) query.set(key, args[key]);
    if (query.size) path += '?' + query;
  }
  const headers = {};
  for (const key of route.header ?? []) if (args[key] !== undefined) headers[key] = args[key];
  if (route.bearer && args.token !== undefined) headers.Authorization = `Bearer ${args.token}`;
  if (route.body) headers['Content-Type'] = 'application/json';
  const init = {
    method: route.method, headers, signal: args.signal,
    body: route.body ? JSON.stringify(args.body) : undefined,
  };
  const response = socketPath ? await local(socketPath, path, init) : await fetch(path, {
    ...init, credentials: 'omit', redirect: 'error', mode: 'same-origin', referrerPolicy: 'same-origin',
  });
  if (route.conditional && response.status === 304) return null;
  if (!response.ok) {
    const error = await response.json().catch(() => null);
    throw new Rejection(response.status, error?.error?.code ?? `HTTP ${response.status}`);
  }
  if (route.stream) return response;
  if (response.status === 204) return;
  const result = await response.json();
  if (name === 'serverIdentity' && result.protocol !== serverProtocol) {
    throw new Error(`Incompatible trk server protocol; expected ${serverProtocol}`);
  }
  return result;
}

// All credentials, owner preconditions and idempotency keys are per call.
// Never retry implicitly: the caller must inspect uncertain outcomes.
export function createClient(options) {
  const socketPath = options?.socketPath;
  if (options !== undefined && (typeof socketPath !== 'string' || !socketPath)) {
    throw new TypeError('Expected a private trk socket path');
  }
  const transport = socketPath ? 'socket' : 'browser';
  const client = {};
  for (const [name, route] of Object.entries(routes)) {
    if (route.transport && route.transport !== transport) continue;
    client[name] = route.websocket
      ? frame => terminal(route, frame)
      : args => invoke(socketPath, name, route, args);
  }
  return client;
}
