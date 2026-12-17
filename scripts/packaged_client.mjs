// Run from the release trial's disposable HOME, against the unpacked package.
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { pathToFileURL } from 'node:url';

const [modulePath, id] = process.argv.slice(2);
const { createClient, apiVersion } = await import(pathToFileURL(modulePath));
const api = createClient({ socketPath: '.trk/server/api.sock' });
const owner = await api.serverIdentity();
assert.equal((await api.openapi()).info.version, apiVersion);
const scheduler = await api.scheduler();
assert.equal(scheduler.global.used, 0);
assert.deepEqual(scheduler, (await api.dashboard()).queue.scheduler);
const headers = { 'If-Match': JSON.stringify(owner.instance) };
const grant = () => api.trackingSession({ ...headers, body: {
  actor: process.env.TRK_ACTOR, context: { cwd: process.cwd() },
} });
const { token } = await grant();
const read = () => api.trackingRead({ ...headers, token, body: { runtime: { sessions: {} } } });
assert.deepEqual((await read()).Ok.data, []);
await assert.rejects(read, { status: 401 });
const key = randomUUID();
const note = async body => api.trackingWrite({ ...headers, token: (await grant()).token,
  'Idempotency-Key': key, body: { change: { note: { id, body } }, dry_run: false },
});
const receipt = await note('Packaged client trial');
assert.ok(receipt.Ok.seq > 0);
assert.deepEqual(await note('Packaged client trial'), receipt);
assert.equal((await note('Different intent')).Err.code, 'invalid_state');
