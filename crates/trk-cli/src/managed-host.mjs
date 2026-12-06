import { createHash, randomUUID } from 'node:crypto';
import { readFile, mkdir, open, realpath, readdir } from 'node:fs/promises';
import { isAbsolute, join, dirname } from 'node:path';
import { pathToFileURL } from 'node:url';
import { spawn } from 'node:child_process';
import { findPackageJSON } from 'node:module';

export const VERSION = '1.5.2';
export const CAPABILITIES = Object.freeze({ admission_consumption: true, provenance: true,
  pending_revocation: true, cancellation_settlement: true, restore: true,
  provider_admission: true, tools: true, mutation_fencing: true });
// Pin executable source trees, including the actual native HTTP/API dependency,
// not merely the public entry points. Nested dependencies are qualified separately.
const packages = {
  'pi-agent-core': '84129819dc8de643d79fb69466c8ff6d410c58f61539d513afe4053e9171d6b6',
  'pi-ai': 'c29c90c0f64eca7d8b004071f240b5c2ffaf67076726b7e40a1b0d7c0e290967',
  'pi-coding-agent': 'e3080824dd6ac6f0a39f65859c1b0c2fd31231a33c2660f6c97eb57f20bb7ec3',
  'pi-schema': '2e163115eea153baa30df2cbd533b4e4b44a88d670b1080c64c75630d7e6661b',
  'pi-telemetry': '0d39436a71254b81d326824513d6b4685312abf0d86aefb40148e2ce75a3a65d',
};
const dependencies = {
  openai: ['7.19.0', '2dc4482194699a338d9754bcc64baaff626b498b2093dc284f8be79ca8064b4a'],
  'partial-json': ['0.1.7', 'fff577448e1ae1a6195c8c67b215a028cf178b955264eb1c74116ccb65cb7d19'],
};
const deny = reason => new Error(`pi-host denied: ${reason}`);
function absolute(value, name) {
  if (!value || !isAbsolute(value)) throw deny(`${name} must be an explicit absolute path`);
  return value;
}
async function qualifyPackage(directory, name, version, expected) {
  const manifest = JSON.parse(await readFile(join(directory, 'package.json')));
  if (manifest.name !== name || manifest.version !== version) throw deny(`unqualified package ${name}`);
  const files = [];
  const collect = async (relative = '') => {
    for (const entry of await readdir(join(directory, relative), { withFileTypes: true })) {
      if (entry.name === 'node_modules') {
        if (relative) throw deny(`unqualified nested dependency directory in ${name}`);
        continue;
      }
      const path = join(relative, entry.name);
      if (entry.isDirectory()) await collect(path);
      else if (entry.name.endsWith('.js') || entry.name.endsWith('.mjs') || entry.name === 'package.json') files.push(path);
    }
  };
  await collect();
  const digest = createHash('sha256');
  for (const path of files.sort()) digest.update(path).update('\0').update(await readFile(join(directory, path))).update('\0');
  if (digest.digest('hex') !== expected) throw deny(`unqualified implementation ${name}`);
}
export async function qualify(modules = process.env.TRK_PI_HOST_MODULES) {
  if (process.version !== 'v26.12.1') throw deny('only qualified Node v26.12.1 is supported');
  const root = join(absolute(modules, 'TRK_PI_HOST_MODULES'), '@earendil-works');
  for (const [name, digest] of Object.entries(packages)) {
    await qualifyPackage(join(root, name), `@earendil-works/${name}`, VERSION, digest);
  }
  for (const owner of ['pi-coding-agent', 'pi-agent-core', 'pi-ai']) {
    const base = pathToFileURL(join(root, owner, 'dist/index.js'));
    for (const dependency of ['pi-agent-core', 'pi-ai', 'pi-schema', 'pi-telemetry']) {
      if (await realpath(findPackageJSON(`@earendil-works/${dependency}`, base))
        !== await realpath(join(root, dependency, 'package.json'))) {
        throw deny(`${owner} resolves an unqualified ${dependency} dependency`);
      }
    }
  }
  const api = pathToFileURL(join(root, 'pi-ai/dist/api/openai-completions.js'));
  for (const [name, [version, digest]] of Object.entries(dependencies)) {
    await qualifyPackage(dirname(findPackageJSON(name, api)), name, version, digest);
  }
  return root;
}

// No shell, stdin prompts, socket ingress, extension callbacks, or native queues.
// Every invocation is a child of this host; the broker observes our kernel identity.
export function createBroker(executable, timeoutMs = 2000) {
  absolute(executable, 'broker executable');
  return request => new Promise((resolve, reject) => {
    const child = spawn(executable, ['__inbox', '--json'], { stdio: ['pipe', 'pipe', 'pipe'] });
    let settled = false;
    let stdout = '', stderr = '';
    const finish = (error, value) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (error) reject(error); else resolve(value);
    };
    const timer = setTimeout(() => {
      finish(deny('broker timeout; outcome uncertain'));
      child.kill('SIGKILL');
    }, timeoutMs);
    child.on('error', error => finish(error));
    child.stdin.on('error', error => finish(error));
    child.stdout.on('data', chunk => {
      stdout += chunk;
      if (stdout.length > 2 * 1024 * 1024) {
        finish(deny('oversized broker response')); child.kill('SIGKILL');
      }
    });
    child.stderr.on('data', chunk => { if (stderr.length < 8192) stderr += chunk; });
    child.on('close', code => {
      if (settled) return;
      try {
        const response = JSON.parse(stdout);
        if (code !== 0 || response.ok !== true) throw deny(response.error?.message ?? stderr ?? 'broker error');
        finish(null, response.data);
      } catch (error) { finish(error); }
    });
    child.stdin.end(JSON.stringify(request));
  });
}

const noResources = sdk => ({
  getExtensions: () => ({ extensions: [], errors: [], runtime: sdk.createExtensionRuntime() }),
  getSkills: () => ({ skills: [], diagnostics: [] }), getPrompts: () => ({ prompts: [], diagnostics: [] }),
  getThemes: () => ({ themes: [], diagnostics: [] }), getAgentsFiles: () => ({ agentsFiles: [] }),
  getSystemPrompt: () => 'Work only on explicit durable inbox requests. Use the supplied broker tools. Shell, arbitrary network, helper agents, extensions, condition commands, and native input are unsupported.',
  getSystemPromptSource: () => undefined, getAppendSystemPrompt: () => [], getAppendSystemPromptSources: () => [],
  extendResources: () => { throw deny('resource extension'); }, reload: async () => {},
});
const string = { type: 'string' };
const actions = {
  note: { text: string }, read: { path: string }, write: { path: string, text: string },
  wait: { reason: string }, release: { reason: string }, close: { message: string },
};

// The broker alone admits inputs; history never registers live authority.
// Remote inference can finish and incur charges after revocation. Only broker
// mutations have an execution-owner fence; AbortSignal is best-effort cleanup.
export async function createManagedSession({ sdk, runtime, model, manager, cwd, agentDir,
  broker, runId, instanceId, thinking = 'off', authorityTimeoutMs = 2000 }) {
  const trusted = new WeakSet();
  let active;
  let pending = [];
  let failed = false;
  let stopping = false;
  let cancelPromise;
  let terminalEffect = false;
  let interruptTurn;
  const bounded = (operation, signal) => new Promise((resolve, reject) => {
    let settled = false;
    const finish = (error, value) => {
      if (settled) return;
      settled = true; clearTimeout(timer); signal?.removeEventListener('abort', abort);
      if (error) reject(error); else resolve(value);
    };
    const abort = () => finish(deny('aborted authority request'));
    const timer = setTimeout(() => finish(deny('authority timeout')), authorityTimeoutMs);
    signal?.addEventListener('abort', abort, { once: true });
    if (signal?.aborted) abort();
    if (!settled) Promise.resolve().then(operation).then(value => finish(null, value), error => finish(error));
  });
  const check = async (stage, signal) => {
    const scope = active;
    if (failed || stopping || terminalEffect || !scope?.length) throw deny(`${stage}: no live execution scope`);
    try {
      for (const envelope of scope) {
        if (!trusted.has(envelope) || envelope.grant.run_id !== runId || envelope.grant.instance_id !== instanceId) {
          throw deny(`${stage}: untrusted attribution`);
        }
        const response = await bounded(() => broker({ op: 'authorize', grant: envelope.grant }), signal);
        // Monitoring never grants execution. Ignore settlement for a scope that
        // already completed or committed a terminal turn while this read waited.
        if (stage === 'monitor' && (active !== scope || terminalEffect)) return;
        if (response?.authorized !== true) throw deny(`${stage}: authority refused`);
        if (failed || stopping || active !== scope || signal?.aborted) throw deny(`${stage}: late authority result`);
      }
      return scope;
    } catch (error) {
      if (stage === 'monitor' && (active !== scope || terminalEffect)) return;
      failed = true;
      throw error;
    }
  };
  const tools = Object.entries(actions).map(([action, properties]) => ({
    name: `trk_${action}`, label: `Tracker ${action}`,
    description: action === 'read' || action === 'write' ? `Constrained worktree ${action}; no .git/.trk or symlink traversal.`
      : `Run-issue ${action}; wait is conditionless, close ends work, and arbitrary commands are unsupported.`,
    parameters: { type: 'object', properties, required: Object.keys(properties), additionalProperties: false },
    execute: async (_id, args, signal) => {
      try {
        const scope = await check('tool-entry', signal);
        // This check is NOT the effect fence: the core owner rechecks the immutable
        // grant inside the same Store.write transaction that commits the mutation.
        const result = await bounded(() => broker({ op: 'effect', grant: scope[0].grant, action: { action, ...args } }), signal);
        if (failed || stopping || active !== scope || signal?.aborted) throw deny('late effect result');
        if (['wait', 'release', 'close'].includes(action)) terminalEffect = action;
        return { content: [{ type: 'text', text: JSON.stringify(result) }], details: {}, terminate: Boolean(terminalEffect) };
      } catch (error) { failed = true; throw error; }
    },
  }));
  const { session } = await sdk.createAgentSession({ cwd, agentDir, model, thinkingLevel: thinking,
    modelRuntime: runtime, resourceLoader: noResources(sdk), sessionManager: manager,
    settingsManager: sdk.SettingsManager.inMemory({ compaction: { enabled: false }, cacheWarming: 'off',
      retry: { enabled: false, provider: { maxRetries: 0 } }, transport: 'sse' }),
    tools: tools.map(tool => tool.name), customTools: tools,
  });
  await session.bindExtensions({});
  const nativePrepare = session.agent.prepareRequest;
  const nativeStream = session.agent.streamFunction;
  // Core copies SDK system patches while reconciling tool declarations. Their
  // sections retain identity: register that private object, never serialized text.
  const systemContext = new WeakSet();
  const nativeLoadout = session._preparePromptAndToolLoadout.bind(session);
  session._preparePromptAndToolLoadout = (...args) => {
    const message = nativeLoadout(...args);
    if (message?.sections) systemContext.add(message.sections);
    return message;
  };
  const nativeProviderPrepare = runtime.prepareRequest.bind(runtime);
  runtime.prepareRequest = async (requestModel, options) => {
    const prepared = await nativeProviderPrepare(requestModel, options);
    await check('provider-dispatch', options?.signal);
    return prepared;
  };
  session.agent.toolExecution = 'sequential';
  session.agent.subscribe(event => {
    if (event.type === 'message_start' && event.message.role === 'system' && systemContext.has(event.message.sections)) return;
    if (event.type !== 'message_start' || ['assistant', 'toolResult'].includes(event.message.role)) return;
    const message = event.message;
    if (message.role !== 'custom' || message.customType !== 'trk-inbox' || !trusted.has(message.details)
      || !active?.includes(message.details) || message.content !== message.details.text) {
      failed = true; throw deny('unbound current ingress');
    }
    pending.push(message.details);
  });
  session.agent.prepareRequest = async (request, signal) => {
    if (pending.some(envelope => !active?.includes(envelope) || !trusted.has(envelope))) {
      failed = true; throw deny('untrusted pending attribution');
    }
    await check('consume', signal);
    pending = [];
    return nativePrepare ? nativePrepare(request, signal) : { context: request.context };
  };
  // Distinct from pre-tool: this runs for EVERY provider invocation, including a
  // subsequent assistant turn. No helper stream, cache warming or retries exist.
  session.agent.streamFunction = async (requestModel, context, options) => {
    await check('provider', options?.signal);
    if (requestModel.provider !== model.provider || requestModel.id !== model.id
      || requestModel.api !== model.api || requestModel.baseUrl !== model.baseUrl) throw deny('model redirection');
    return nativeStream(requestModel, context, { ...options, maxRetries: 0, transport: 'sse' });
  };
  session.agent.beforeToolCall = async () => {
    try { await check('pre-tool', session.agent.signal); }
    catch (error) { return { block: true, reason: error.message, terminate: true }; }
  };
  const unsupported = () => { failed = true; throw deny('native input/queues/helpers are unsupported'); };
  session.agent.steer = unsupported;
  session.agent.followUp = unsupported;
  session.steer = unsupported;
  session.followUp = unsupported;
  session.compact = unsupported;
  session.executeBash = unsupported;

  const cancel = reason => {
    if (cancelPromise) return cancelPromise;
    // Poison locally immediately, but fence the owner before touching cancellation
    // or pending queues. A failed revoke is not reported as completed cancellation.
    stopping = true;
    cancelPromise = (async () => {
      if (terminalEffect !== 'close' && terminalEffect !== 'release') {
        const receipt = await bounded(() => broker({ op: 'revoke', run_id: runId, instance_id: instanceId, reason }));
        if (!Number.isSafeInteger(receipt?.revoked) || receipt.revoked < 0) throw deny('mutation revocation unconfirmed');
      }
      active = undefined; pending = [];
      session.clearQueue();
      session.agent.abort();
      // Do not wait for remote inference, or claim that abort stopped billing.
      interruptTurn?.();
      return Object.freeze({ mutation_fenced: true, remote_inference_stopped: false });
    })().catch(error => {
      failed = true;
      interruptTurn?.(error);
      throw error;
    });
    return cancelPromise;
  };
  return {
    session, cancel,
    get terminal() { return terminalEffect === 'release' || terminalEffect === 'close'; },
    async next() {
      if (stopping || failed || active || ['release', 'close'].includes(terminalEffect)) throw deny('host cannot admit another request');
      try {
        const message = await bounded(() => broker({ op: 'next', run_id: runId, instance_id: instanceId }));
        if (stopping || failed) throw deny('late inbox delivery');
        if (!message) return false;
        if (message.state !== 'queued' || message.grant.run_id !== runId || message.grant.instance_id !== instanceId
          || !Number.isSafeInteger(message.grant.generation) || !message.grant.message_id
          || !message.source || !message.actor || typeof message.text !== 'string') throw deny('invalid durable envelope');
        const envelope = Object.freeze({ grant: Object.freeze({ ...message.grant }), source: message.source,
          actor: message.actor, text: message.text });
        trusted.add(envelope);
        active = Object.freeze([envelope]);
        terminalEffect = false;
        const acknowledged = await bounded(() => broker({ op: 'ack', grant: envelope.grant }));
        if (acknowledged?.acknowledged !== true) throw deny('acknowledgement refused');
        await check('admission');
        await Promise.race([
          (async () => {
            await session.sendCustomMessage({ customType: 'trk-inbox', content: envelope.text, display: true,
              details: envelope }, { triggerTurn: true });
            await session.waitForIdle();
          })(),
          new Promise((_, reject) => {
            interruptTurn = error => reject(error ?? deny('host stopped after mutation revocation'));
          }),
        ]);
        if (failed || stopping || session.agent.state.errorMessage) throw deny(session.agent.state.errorMessage ?? 'execution refused');
        if (!terminalEffect) {
          await check('completion');
          const completed = await bounded(() => broker({ op: 'complete', grant: envelope.grant }));
          if (completed?.completed !== true) throw deny('completion refused');
        }
        return true;
      } catch (error) {
        failed = true;
        await cancel(error.message);
        throw error;
      } finally { active = undefined; pending = []; interruptTurn = undefined; }
    },
    async monitor() { if (active && !terminalEffect && !stopping) await check('monitor'); },
    dispose() { session.dispose(); },
  };
}

function parseArgs(argv) {
  const values = {};
  for (let i = 0; i < argv.length; i += 2) {
    const key = argv[i];
    if (!['--broker', '--session-dir', '--model', '--thinking'].includes(key) || !argv[i + 1] || key in values) {
      throw deny(`unsupported or duplicated argument ${key}`);
    }
    values[key] = argv[i + 1];
  }
  return values;
}

async function productionRuntime(root, args, sessionDir) {
  let provider = process.env.TRK_PI_HOST_PROVIDER;
  let modelId = args['--model'] ?? process.env.TRK_PI_HOST_MODEL;
  if (modelId?.includes('/')) {
    const slash = modelId.indexOf('/');
    provider = modelId.slice(0, slash); modelId = modelId.slice(slash + 1);
  }
  if (!provider || !modelId) throw deny('explicit provider and model are required');
  if (provider !== 'openai' || !['gpt-4.1', 'gpt-4.1-mini', 'gpt-4.1-nano'].includes(modelId)) {
    throw deny('supported route is openai/gpt-4.1, gpt-4.1-mini or gpt-4.1-nano over openai-completions');
  }
  const thinking = args['--thinking'] ?? 'off';
  if (thinking !== 'off') throw deny('supported models require --thinking off');
  // Ordinary endpoint selection, used identically for remote services and local
  // HTTP integration fixtures. It does not replace fetch, the provider or the SDK.
  const endpoint = new URL(process.env.TRK_PI_HOST_BASE_URL ?? 'https://api.openai.com/v1');
  if (!['https:', 'http:'].includes(endpoint.protocol) || endpoint.username || endpoint.password
    || endpoint.search || endpoint.hash) throw deny('TRK_PI_HOST_BASE_URL must be an HTTP(S) endpoint without credentials, query or fragment');
  const baseUrl = endpoint.href.replace(/\/+$/, '');
  const authPath = process.env.TRK_PI_HOST_AUTH;
  if (authPath) absolute(authPath, 'TRK_PI_HOST_AUTH');
  const load = path => import(pathToFileURL(join(root, path)).href);
  const [sdk, ai, auth, config, api, authHelpers] = await Promise.all([
    load('pi-coding-agent/dist/index.js'), load('pi-ai/dist/index.js'),
    load('pi-coding-agent/dist/core/auth-storage.js'), load('pi-coding-agent/dist/core/resolve-config-value.js'),
    load('pi-ai/dist/api/openai-completions.lazy.js'), load('pi-ai/dist/auth/helpers.js'),
  ]);
  const stored = authPath || sessionDir ? new auth.ReadOnlyAuthStorage(authPath ?? join(sessionDir, 'auth.json')) : undefined;
  const credential = () => {
    let value;
    try { value = stored?.load().openai; }
    catch { throw deny('cannot read API-key credential store; check path, format and permissions'); }
    if (value && (value.type !== 'api_key' || (value.key && config.isCommandConfigValue(value.key)))) {
      throw deny('only read-only API-key credentials are supported; OAuth and credential shell commands are unsupported');
    }
    return value;
  };
  credential();
  // SDK/environment resolution is retained; no login, shell helper, token refresh
  // or credential write is granted authority by launching an inbox host.
  const credentials = {
    read: async (id, options) => { if (id !== 'openai') return undefined; credential(); return stored?.read(id, options); },
    list: async () => credential() ? [{ providerId: 'openai', type: 'api_key' }] : [],
    modify: async () => { throw deny('credential mutation'); },
    delete: async () => { throw deny('credential mutation'); },
  };
  const runtime = await sdk.ModelRuntime.create({ credentials,
    modelsPath: null, allowModelNetwork: false, refreshOnCreate: false });
  const catalogModel = runtime.getModel(provider, modelId);
  if (!catalogModel) throw deny('qualified model missing from installed catalog');
  runtime.registerNativeProvider(ai.createProvider({
    id: provider, baseUrl, auth: { apiKey: authHelpers.envApiKeyAuth('OpenAI API key', ['OPENAI_API_KEY']) },
    models: [{ ...catalogModel, api: 'openai-completions', baseUrl }],
    api: api.openAICompletionsApi(),
  }));
  if (!await runtime.checkAuth(provider)) throw deny('OpenAI API-key credentials are required');
  const model = runtime.getModel(provider, modelId);
  return { sdk, runtime, model, thinking };
}
export async function main(argv = process.argv.slice(2)) {
  if (process.env.NODE_OPTIONS || process.env.NODE_PATH) throw deny('Node preload and alternate module paths are unsupported');
  const root = await qualify();
  if (argv.length === 1 && argv[0] === '--qualify-runtime') return;
  if (argv[0] === '--qualify') {
    await productionRuntime(root, parseArgs(argv.slice(1)));
    return;
  }
  const args = parseArgs(argv);
  const runId = process.env.TRK_RUN_ID, actor = process.env.TRK_ACTOR;
  if (!runId || !actor?.startsWith('agent:')) throw deny('managed run and agent actor are required');
  absolute(process.env.TRK_DIR, 'TRK_DIR');
  const sessionDir = absolute(args['--session-dir'], '--session-dir');
  const broker = createBroker(args['--broker']);
  const { sdk, runtime, model, thinking } = await productionRuntime(root, args, sessionDir);
  await mkdir(sessionDir, { recursive: true, mode: 0o700 });
  const conversation = join(await realpath(sessionDir), 'conversation.jsonl');
  // An empty file is initialized by SessionManager itself, not synthetic history.
  try { await (await open(conversation, 'wx', 0o600)).close(); }
  catch (error) { if (error.code !== 'EEXIST') throw error; }
  const instanceId = randomUUID();
  const cwd = await realpath(process.cwd());
  await broker({ op: 'register', run_id: runId, instance_id: instanceId, conversation, cwd });
  const manager = sdk.SessionManager.open(conversation, sessionDir, cwd);
  let host;
  try {
    host = await createManagedSession({ sdk, runtime, model, manager, cwd, agentDir: sessionDir,
      broker, runId, instanceId, thinking });
  } catch (error) {
    await broker({ op: 'revoke', run_id: runId, instance_id: instanceId, reason: 'host initialization failed' });
    throw error;
  }
  let stopped = false, failure, restarting = false, stopPromise, mutationFenced = false;
  const stop = reason => {
    if (stopPromise) return stopPromise;
    stopped = true;
    stopPromise = host.cancel(reason).then(() => { mutationFenced = true; }, error => { failure = error; });
    return stopPromise;
  };
  const onSignal = () => { void stop('host interrupted'); };
  const onRestore = () => { restarting = true; void stop('explicit host restore'); };
  process.on('SIGUSR1', onRestore);
  process.on('SIGINT', onSignal); process.on('SIGTERM', onSignal);
  let checking = false;
  const monitor = setInterval(async () => {
    if (checking || stopped) return;
    checking = true;
    try { await host.monitor(); } catch (error) { failure = error; await stop(error.message); }
    finally { checking = false; }
  }, 250);
  try {
    while (!stopped && !host.terminal) {
      try {
        if (!await host.next()) await new Promise(resolve => setTimeout(resolve, 250));
      } catch (error) {
        if (!stopped) throw error;
      }
    }
    if (failure) throw failure;
  } finally {
    clearInterval(monitor);
    process.off('SIGUSR1', onRestore);
    process.off('SIGINT', onSignal); process.off('SIGTERM', onSignal);
    await stop('host exited');
    if (mutationFenced) host.dispose();
    if (failure) throw failure;
    if (restarting && !failure) process.exitCode = 75;
  }
}
if (['--qualify', '--qualify-runtime'].includes(process.argv[1])) {
  main(process.argv.slice(1)).catch(error => { console.error(error.message); process.exitCode = 1; });
} else if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch(error => { console.error(error.message); if (process.exitCode !== 75) process.exitCode = 1; });
}
