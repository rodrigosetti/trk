// Pinned API: oh-my-pi v19.4.4 docs/extensions.md and extensions/types.ts.
// generate() substitutes this one literal with the immutable per-run JSON path.
import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import { chmodSync, mkdtempSync, readFileSync, realpathSync, rmSync, rmdirSync } from "node:fs";
import { createServer, type Server, type Socket } from "node:net";
import { isAbsolute, join } from "node:path";
import type { ExtensionAPI, ExtensionContext } from "@oh-my-pi/pi-coding-agent";

const contextPath = "__TRK_OMP_CONTEXT__";
const instructions = "Use the dedicated trk tool in the original main conversation with an argv array, for example {\"argv\":[\"whoami\",\"--json\"]}. It pins this project's actor, run, and live omp instance. Child conversations do not inherit managed authority. Managed mutations through default restored bash/plain eval are unsupported, including aliases or obfuscated subprocess calls. Never override --dir/--as/--omp-context/--omp-instance, remove managed identity, or fall back to a human actor. If admission fails, restore the original conversation in its original Rex block using its generated --extension asset; do not switch or fork it.";

type Manifest = {
    dir: string;
    actor: string;
    run_id: string;
    conversation_id: string;
    cwd: string;
    trk_binary: string;
    user_dir: string | null;
};
type Identity = { conversation: string; file: string; cwd: string; block: string; instance: string };
type Binding = Identity & { run_id: string; project: string; socket: string; server_instance: string };
type Registration = { binding: Binding; issue_id: string; heartbeat_ms: number };
type Result = { stdout: string; stderr: string; exit_code: number };
type AssignedIssue = {
    state: string;
    claim?: { actor: string; run_id?: string; lease_until: string | null };
};

// A routing aid for recognizable shell/eval invocations, not a shell parser or
// sandbox. Only execution tools are inspected; source edits mentioning trk are not.
function invokesTracker(value: unknown): boolean {
    if (typeof value === "string") return /(?:^|[\s"'`/])trk(?=$|[\s"'`,;|&()[\]])/m.test(value);
    if (Array.isArray(value)) return value.some(invokesTracker);
    return value !== null && typeof value === "object" && Object.values(value).some(invokesTracker);
}

export default function (pi: ExtensionAPI) {
    // Factories also run for children. Never share authority through module globals
    // or process.env: each factory must attest its own real session manager.
    let manifest: Manifest | undefined;
    let context: ExtensionContext | undefined;
    let identity: Identity | undefined;
    let assignedIssue = "";
    let instance = "";
    let ready = false;
    let reason = "The managed omp conversation has not registered.";
    let epoch = 0;
    let server: Server | undefined;
    let socketPath = "";
    let socketDir = "";
    let timer: Timer | undefined;
    let lifetime = new AbortController();
    const clients = new Set<Socket>();

    function invalidate(message: string) {
        ready = false;
        reason = message;
        epoch++;
        if (timer) context?.clearTimer(timer);
        timer = undefined;
        lifetime.abort();
    }

    function actual(ctx: ExtensionContext): Identity {
        if (!manifest) throw new Error("The immutable omp context is unavailable.");
        const conversation = ctx.sessionManager.getSessionId();
        const file = ctx.sessionManager.getSessionFile();
        const cwd = realpathSync(ctx.sessionManager.getCwd());
        const block = process.env.REX_BLOCK;
        if (ctx.agent.kind !== "main" || conversation !== manifest.conversation_id
            || cwd !== manifest.cwd || realpathSync(ctx.cwd) !== manifest.cwd
            || !file || !isAbsolute(file) || !block) {
            throw new Error("The live conversation, cwd, session file, or Rex block does not match this managed launch.");
        }
        const current = { conversation, file: realpathSync(file), cwd, block, instance };
        if (identity && (current.file !== identity.file || current.block !== identity.block)) {
            throw new Error("The live conversation file or Rex block changed after registration.");
        }
        return current;
    }

    function requireReady(ctx: ExtensionContext) {
        if (!ready) throw new Error(`${reason} ${instructions}`);
        try { actual(ctx); }
        catch (error) {
            invalidate(String(error));
            throw new Error(`${reason} ${instructions}`);
        }
    }

    async function stopSocket() {
        const previous = server;
        const previousPath = socketPath;
        const previousDir = socketDir;
        server = undefined;
        socketPath = "";
        socketDir = "";
        for (const client of clients) client.destroy();
        clients.clear();
        if (previous?.listening) {
            const { promise, resolve } = Promise.withResolvers<void>();
            previous.close(() => resolve());
            await promise;
        }
        if (previousPath) rmSync(previousPath, { force: true });
        if (previousDir) rmdirSync(previousDir);
    }

    async function startSocket(ctx: ExtensionContext) {
        // /tmp is intentionally short: Darwin sockaddr_un paths have a 104-byte limit.
        socketDir = realpathSync(mkdtempSync("/tmp/trk-omp-"));
        chmodSync(socketDir, 0o700);
        socketPath = join(socketDir, "control.sock");
        server = createServer(client => {
            clients.add(client);
            client.on("close", () => clients.delete(client));
            client.on("error", () => client.destroy());
            client.setTimeout(2000, () => client.destroy());
            let input = "";
            client.setEncoding("utf8");
            client.on("data", chunk => {
                input += chunk;
                if (input.length > 1024) { client.destroy(); return; }
                const end = input.indexOf("\n");
                if (end < 0) return;
                client.removeAllListeners("data");
                try {
                    const request = JSON.parse(input.slice(0, end));
                    if (request.op !== "probe") { client.destroy(); return; }
                    // Actual session-manager values, never replayed registration JSON.
                    client.end(`${JSON.stringify({ ...actual(ctx), ready })}\n`);
                } catch (error) {
                    invalidate(String(error));
                    client.destroy();
                }
            });
        });
        const listener = server;
        const { promise, resolve, reject } = Promise.withResolvers<void>();
        listener.once("error", reject);
        listener.listen(socketPath, () => {
            listener.removeListener("error", reject);
            resolve();
        });
        await promise;
        listener.on("error", error => invalidate(`omp control socket failed: ${error.message}`));
        chmodSync(socketPath, 0o600);
        listener.unref();
    }

    function invoke(argv: string[], managed: boolean, signal?: AbortSignal): Promise<Result> {
        const pinned = manifest!;
        const env: NodeJS.ProcessEnv = { ...process.env, TRK_DIR: pinned.dir, TRK_ACTOR: pinned.actor,
            TRK_RUN_ID: pinned.run_id, TRK_OMP_INSTANCE: instance };
        delete env.TRK_AUTHORITY_GENERATION;
        if (pinned.user_dir) env.TRK_USER_DIR = pinned.user_dir;
        else delete env.TRK_USER_DIR;
        const fixed = ["--dir", pinned.dir, "--as", pinned.actor, "--json"];
        if (managed) fixed.push("--omp-context", contextPath, "--omp-instance", instance);
        const { promise, resolve, reject } = Promise.withResolvers<Result>();
        execFile(pinned.trk_binary, [...fixed, ...argv], {
            cwd: pinned.cwd, env, encoding: "utf8", maxBuffer: 1024 * 1024,
            timeout: managed ? 120_000 : 30_000,
            signal: signal ? AbortSignal.any([lifetime.signal, signal]) : lifetime.signal,
        }, (error, stdout, stderr) => {
            if (error && typeof error.code !== "number") { reject(error); return; }
            resolve({ stdout, stderr, exit_code: error ? Number(error.code) : 0 });
        });
        return promise;
    }

    function data<T>(result: Result): T {
        if (result.exit_code !== 0) throw new Error(result.stderr || result.stdout || `trk exited ${result.exit_code}`);
        const reply = JSON.parse(result.stdout);
        if (reply.ok !== true || !reply.data) throw new Error("trk did not acknowledge the managed command.");
        return reply.data as T;
    }

    function heartbeat(registration: Registration, admittedEpoch: number) {
        timer = context!.setTimeout(async () => {
            timer = undefined;
            if (!ready || epoch !== admittedEpoch || !context) return;
            try {
                requireReady(context);
                const issue = data<{ state: string; claim?: { actor: string; run_id?: string } }>(
                    await invoke(["show", registration.issue_id], true));
                // Waiting is not an active claim. Do not restore, reclaim, or renew it.
                if (issue.state === "claimed" && issue.claim?.actor === manifest!.actor
                    && issue.claim.run_id === manifest!.run_id && epoch === admittedEpoch) {
                    const renewed = await invoke(["renew", registration.issue_id], true);
                    // The claim may have entered waiting between show and renew. The
                    // CLI's normal guard owns that race; the next tick reads it again.
                    if (renewed.exit_code !== 0) context.ui.notify(renewed.stderr || renewed.stdout, "warning");
                }
                if (ready && epoch === admittedEpoch) heartbeat(registration, admittedEpoch);
            } catch (error) {
                if (epoch !== admittedEpoch) return;
                invalidate(`Managed heartbeat stopped: ${String(error)}`);
                context?.ui.notify(`${reason} ${instructions}`, "error");
            }
        }, registration.heartbeat_ms);
    }

    pi.on("session_start", async (_event, ctx) => {
        invalidate("Registering the managed omp conversation.");
        await stopSocket();
        lifetime = new AbortController();
        const admittedEpoch = epoch;
        context = ctx;
        identity = undefined;
        instance = randomUUID();
        try {
            manifest = JSON.parse(readFileSync(contextPath, "utf8")) as Manifest;
            // Force lazy sessions onto disk before advertising a restorable file.
            if (ctx.sessionManager.getSessionId() !== manifest.conversation_id) {
                throw new Error("This extension belongs to a different omp conversation; switching or forking cannot inherit its authority.");
            }
            await ctx.sessionManager.ensureOnDisk();
            identity = actual(ctx);
            await startSocket(ctx);
            const reply = data<Registration>(await invoke([
                "session", "omp-register", "--context", contextPath,
                "--conversation", identity.conversation, "--file", identity.file,
                "--cwd", identity.cwd, "--block", identity.block,
                "--instance", instance, "--socket", socketPath,
            ], false));
            const bound = reply.binding;
            if (epoch !== admittedEpoch || bound.run_id !== manifest.run_id || bound.project !== manifest.dir
                || bound.conversation !== identity.conversation || bound.file !== identity.file
                || bound.cwd !== identity.cwd || bound.block !== identity.block || bound.instance !== instance
                || bound.socket !== socketPath || !bound.server_instance || !reply.issue_id
                || !Number.isFinite(reply.heartbeat_ms) || reply.heartbeat_ms < 50 || reply.heartbeat_ms > 300_000) {
                throw new Error("trk returned a different or invalid omp binding.");
            }
            actual(ctx);
            assignedIssue = reply.issue_id;
            ready = true;
            reason = "";
            const active = pi.getActiveTools();
            if (!active.includes("trk")) await pi.setActiveTools([...active, "trk"]);
            pi.sendMessage({ customType: "trk-managed-context", content: instructions, display: true }, { triggerTurn: false });
            heartbeat(reply, admittedEpoch);
        } catch (error) {
            invalidate(`Managed omp admission failed: ${String(error)}`);
            await stopSocket();
            ctx.ui.notify(`${reason} ${instructions}`, "error");
        }
    });

    // Neither a new session nor a branch is a restore. Only session_start admits
    // the immutable original conversation; agent-attributed deliveries need no hook.
    pi.on("session_switch", () => { invalidate("Session switching invalidated managed omp authority."); });
    pi.on("session_branch", () => { invalidate("Branching invalidated managed omp authority."); });
    pi.on("session_shutdown", async () => {
        invalidate("The managed omp process shut down.");
        await stopSocket();
        // No run-end, release, or claim write: native Rex restore may resume it.
    });

    pi.on("tool_call", async (event, ctx) => {
        try {
            requireReady(ctx);
            const execution = event.toolName === "bash" ? event.input.command
                : event.toolName === "eval" ? event.input.code : undefined;
            if (invokesTracker(execution)) {
                return { block: true, reason: `Tracker commands in bash/plain eval are unsupported in this managed conversation. ${instructions}` };
            }
            // Waiting retains the gateway for maintenance and explicit resume, not
            // permission to perform assigned work through other tools.
            if (event.toolName !== "trk") {
                const issue = data<AssignedIssue>(await invoke(["show", assignedIssue], true));
                const claim = issue.claim;
                if (issue.state !== "claimed" || claim?.actor !== manifest!.actor
                    || claim.run_id !== manifest!.run_id || !claim.lease_until
                    || !(Date.parse(claim.lease_until) > Date.now())) {
                    return { block: true, reason: "Assigned work requires this run's current, unexpired claim. Use the verified trk tool for maintenance or an eligible resume; waiting does not authorize work." };
                }
                // A switch/branch may have occurred while the read was in flight.
                requireReady(ctx);
            }
        } catch (error) {
            invalidate(String(error));
            return { block: true, reason: `${reason} ${instructions}` };
        }
    });

    pi.registerTool({
        name: "trk",
        label: "Managed trk",
        description: `Run the fixed trk binary in this verified managed conversation. Pass CLI arguments, not a shell command. ${instructions}`,
        loadMode: "essential",
        parameters: pi.zod.object({ argv: pi.zod.array(pi.zod.string()).min(1) }),
        async execute(_id, params, signal, _update, ctx) {
            requireReady(ctx);
            for (const argument of params.argv) {
                if (argument === "--") break;
                const flag = argument.split("=", 1)[0];
                if (["--dir", "--as", "--omp-context", "--omp-instance"].includes(flag)) {
                    throw new Error(`The trk tool pins ${flag}; do not override managed context. ${instructions}`);
                }
            }
            const result = await invoke(params.argv, true, signal);
            return {
                content: [{ type: "text", text: result.stdout + (result.stderr ? `\nstderr:\n${result.stderr}` : "")
                    + (result.exit_code ? `\nexit code: ${result.exit_code}` : "") }],
                details: result,
            };
        },
    });
}
