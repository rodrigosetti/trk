#!/usr/bin/env python3
"""Opt-in real Rex/omp acceptance exercise; uses only an owned disposable server.

Build target/debug/trk first. Requires Rex API31 and omp19.4.4. A fixture-only
provider deterministically requests tools; the native omp process, extension,
tool hooks, CLI writes, Rex restore and session file are real.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

REPO = Path(__file__).resolve().parents[1]
TRK = (REPO / "target/debug/trk").resolve()
REX = shutil.which("rex")
OMP = shutil.which("omp")
assert REX and OMP and TRK.is_file(), "build trk and put rex/omp on PATH"
ACTOR = os.environ["TRK_ACTOR"]
assert ACTOR.startswith("agent:"), "retain the invoking agent actor"
base_env = {k: v for k, v in os.environ.items() if not k.startswith(("TRK_", "REX_"))}
base_env["PATH"] = os.pathsep.join([str(Path(REX).parent), str(TRK.parent), base_env.get("PATH", "")])
base_env["SHELL"] = "/bin/zsh"


def run(argv, *, env=None, cwd=None, check=True, timeout=20):
    result = subprocess.run([str(arg) for arg in argv], env=env or base_env, cwd=cwd,
                            capture_output=True, text=True, timeout=timeout)
    if check and result.returncode:
        raise AssertionError(f"command failed ({result.returncode}): {result.stderr}\n{result.stdout}")
    return result


def until(test, label, seconds=30):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = test()
        if value:
            return value
        time.sleep(0.2)
    raise AssertionError("timed out: " + label)


root = Path(tempfile.mkdtemp(prefix="omp-", dir=REPO / "target")).resolve()
project = root / "project"
wrong = root / "wrong"
project.mkdir()
wrong.mkdir()
(root / "home").mkdir()
(root / "trk-user").mkdir()
state = root / "state"
endpoint = "unix://" + str(root / "rex.sock")
server = None
log = (root / "server.log").open("w+")


def cli(args, *, directory=project, actor=ACTOR, check=True, extra=()):
    argv = [TRK, "--json", "--dir", directory / ".trk"]
    if actor is not None:
        argv += ["--as", actor]
    cli_env = {**base_env, "HOME": str(root / "home"), "TRK_USER_DIR": str(root / "trk-user")}
    result = run(argv + list(extra) + list(args), env=cli_env, cwd=directory, check=False)
    response = json.loads(result.stdout) if result.stdout else None
    if check:
        assert result.returncode == 0 and response["ok"], (result.stderr, response)
        return response["data"]
    return result.returncode, response


def rex(args, check=True):
    return run([REX, "--autostart=false", "--server", endpoint, "--timeout", "2s"] + args,
               check=check, timeout=5)


def start_server():
    global server
    server = subprocess.Popen([REX, "server", "run", "--listen", endpoint,
                               "--state-dir", str(state), "--config", str(root / "init.lua"), "--log-level", "warn"],
                              env=base_env, stdin=subprocess.DEVNULL, stdout=log, stderr=log)
    until(lambda: rex(["whoami", "--json"], False).returncode == 0, "private Rex startup", 10)


def stop_server():
    global server
    if server is not None:
        server.terminate()
        server.wait(timeout=10)
        server = None


try:
    for directory in [project, wrong]:
        run(["git", "init", "--quiet", directory])
        cli(["install", "--minimal"], directory=directory)
    omp_config = root / "omp.yml"
    omp_config.write_text("autoResume: false\nbrowser:\n  enabled: false\nmemory:\n  enabled: false\neval:\n  envPassthrough:\n    names: []\n    prefixes: []\n")
    provider = root / "probe-provider.ts"
    provider.write_text('''
import { AssistantMessageEventStream } from "@oh-my-pi/pi-ai";
import { readFileSync } from "node:fs";
export default function(pi) {
    pi.registerProvider("trk-probe", {
        baseUrl: "https://unused.invalid", apiKey: "unused", api: "trk-probe-api",
        models: [{ id: "probe", name: "Tracker acceptance probe", reasoning: false,
            input: ["text"], cost: {input:0, output:0, cacheRead:0, cacheWrite:0},
            contextWindow:128000, maxTokens:1024 }],
        streamSimple(model, context) {
            const plan = JSON.parse(readFileSync(''' + json.dumps(str(root / "tool-plan.json")) + ''', "utf8"));
            const latestUser = context.messages.findLastIndex(m => m.role === "user");
            const completed = context.messages.slice(latestUser + 1).filter(m => m.role === "toolResult").length;
            const next = plan[completed];
            const message = {role:"assistant", content:next ? [{type:"toolCall", id:`probe-${completed}`, ...next}] :
                [{type:"text",text:"PROBE_COMPLETE"}], api:model.api, provider:model.provider, model:model.id,
                stopReason:next ? "toolUse" : "stop", timestamp:Date.now(),
                usage:{input:0,output:0,cacheRead:0,cacheWrite:0,totalTokens:0,
                    cost:{input:0,output:0,cacheRead:0,cacheWrite:0,total:0}}};
            const stream = new AssistantMessageEventStream();
            queueMicrotask(() => {
                stream.push({type:"start", partial:message});
                if (next) {
                    stream.push({type:"toolcall_start", contentIndex:0, partial:message});
                    stream.push({type:"toolcall_delta", contentIndex:0, delta:JSON.stringify(next.arguments), partial:message});
                    stream.push({type:"toolcall_end", contentIndex:0, toolCall:message.content[0], partial:message});
                } else {
                    stream.push({type:"text_start", contentIndex:0, partial:message});
                    stream.push({type:"text_delta", contentIndex:0, delta:"PROBE_COMPLETE", partial:message});
                    stream.push({type:"text_end", contentIndex:0, content:"PROBE_COMPLETE", partial:message});
                }
                stream.push({type:"done", reason:message.stopReason, message});
                stream.end();
            });
            return stream;
        },
    });
}
''')
    args = ["--session-dir", str(root / "sessions"), "--extension", str(provider),
            "--config", str(omp_config), "--model", "trk-probe/probe", "--thinking", "minimal",
            "--tools", "bash,eval,trk", "--no-extensions", "--no-skills", "--no-rules",
            "--no-context-files", "--no-lsp", "--no-title", "--offline", "--auto-approve"]
    config = '''schema = 2
[user]
email = "fixture@example.invalid"
[issues]
prefix = "probe"
default_type = "research"
[types.research]
fields = []
[routes.research]
agent = "agents.fixture"
workflow = "workflows.fixture"
[agents.fixture]
instructions = ["prompts.fixture"]
tools = { mode = "unrestricted" }
[prompts.fixture]
source = "inline"
text = "Disposable integration test. Follow the one-time probe instructions only. Do not close, wait, release, claim, launch tasks, inspect secrets or operate any server. Do not change files."
[workflows.fixture]
workspace = "project_root"
deliverable = "notes"
[compute]
default = "compute.fixture"
[compute.profiles.fixture]
harness = "harnesses.omp"
[harnesses.omp]
'''
    config += f"command = {json.dumps(OMP)}\nargs = {json.dumps(args + ['--', '{{ briefing }}'])}\n"
    config += f'''tool_policy = {{ unrestricted = [] }}
briefing = "arg"
[launcher]
use = ["rex"]
[launcher.profiles.rex]
driver = "rex"
server = {json.dumps(endpoint)}
'''
    (project / ".trk/config.toml").write_text(config)
    (root / "init.lua").write_text('rex.set("resume.defaults", false)\n')
    start_server()
    issue = cli(["create", "Real omp restore and managed mutation probe"])["id"]
    def plan(phase, actor):
        absent = [str(TRK), "note", issue, f"forbidden-{phase}-absent", "--json"]
        wrong_project = [str(TRK), "--dir", str(wrong / ".trk"), "--as", actor,
                         "create", f"forbidden-{phase}-wrong", "--json"]
        return [
            {"name": "bash", "arguments": {"command": f"env -u TRK_ACTOR {TRK} note {issue} forbidden-{phase}-absent --json"}},
            {"name": "bash", "arguments": {"command": f"{TRK} --dir {wrong / '.trk'} --as {actor} create forbidden-{phase}-wrong --json"}},
            {"name": "eval", "arguments": {"language": "py", "code": f'import os, subprocess; e = dict(os.environ); e.pop("TRK_ACTOR", None); print(subprocess.run({absent!r}, env=e, capture_output=True, text=True).returncode)'}},
            {"name": "eval", "arguments": {"language": "py", "code": f'import subprocess; print(subprocess.run({wrong_project!r}, capture_output=True, text=True).returncode)'}},
            {"name": "trk", "arguments": {"argv": ["note", issue, f"runtime-bound-{phase}", "--json"]}},
        ]

    (root / "tool-plan.json").write_text(json.dumps(plan("fresh", ACTOR)))
    launched = cli(["run", issue])
    launched_actor = launched["actor"]
    block = launched["terminal"]

    def shown():
        return cli(["show", issue, "--with", "runs,notes"])

    def registered():
        view = shown()
        binding = view["runs"][-1].get("omp")
        return (view, binding) if binding and binding.get("instance") else None

    view, original = until(registered, "actual omp registration")
    def verify_tools(phase, binding, offset=0):
        until(lambda: any(n["body"] == f"runtime-bound-{phase}" for n in shown()["notes"]),
              f"actual {phase} managed trk tool", 15)
        print(rex(["capture", "-b", block, "--trim", "--unwrap"]).stdout)
        notes = shown()["notes"]
        assert not any(n["body"].startswith("forbidden-") for n in notes)
        assert next(n for n in notes if n["body"] == f"runtime-bound-{phase}")["actor"] == launched_actor
        messages = [e.get("message", {}) for e in map(json.loads, Path(binding["file"]).read_text().splitlines()[offset:])]
        for name in ["bash", "eval"]:
            results = [m for m in messages if m.get("role") == "toolResult" and m.get("toolName") == name]
            assert len(results) == 2 and all("unsupported" in json.dumps(m) for m in results), (name, results)
        assert not any(row["title"].startswith("forbidden-") for row in cli(["list"], directory=wrong))
        print(f"PASS actual {phase} omp bash/eval absent-actor and wrong-project writes blocked; verified tool writes as bound actor")

    verify_tools("fresh", original)

    context = project / ".trk/omp" / launched["run_id"] / "context.json"
    flags = ["--omp-context", str(context), "--omp-instance", original["instance"]]
    for directory, actor in [(project, None), (wrong, launched["actor"])]:
        code, response = cli(["create", "must-not-write"], directory=directory, actor=actor, extra=flags, check=False)
        assert code and response["error"]["code"] == "not_permitted", response
    cli(["note", issue, "explicit-bound-cli"], actor=launched["actor"], extra=flags)
    # Manual default resolution remains available outside the managed context.
    manual = cli(["create", "manual-control"], actor=None)
    assert cli(["show", manual["id"]])["created_by"] == "human:fixture@example.invalid"
    print("PASS managed absent actor/wrong project/success and ordinary manual CLI")

    claim_before = shown()["claim"]
    client = subprocess.Popen([REX, "--server", endpoint, "--autostart=false", "events", "-s", block, "--json"],
                              env=base_env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    time.sleep(0.3)
    client.terminate()
    client.wait(timeout=5)
    assert shown()["claim"]["claimed_at"] == claim_before["claimed_at"]
    assert shown()["runs"][-1]["omp"]["instance"] == original["instance"]
    print("PASS client disconnect preserves run, claim and harness instance")

    records = json.loads(rex(["block", "call", "-b", block, "program_resume_records"]).stdout)
    candidate = next(r for r in records["records"] if "--restore" in r.get("command", []))
    command = candidate["command"]
    assert Path(command[0]).resolve() == Path(OMP).resolve() and candidate["cwd"] == str(project), candidate
    assert command[command.index("--restore") + 1] == original["file"], candidate
    assert str(context.with_name("extension.ts")) in command and str(provider) in command, candidate
    # Trust only the actual native command from this owned fixture, not a guessed
    # resume rule or broad executable wildcard. Reload does not replace the process.
    (root / "init.lua").write_text('rex.set("resume.defaults", false)\nrex.set("resume.trust.omp", {command={'
                                  + ','.join(map(json.dumps, command)) + '},dir=' + json.dumps(str(project)) + '})\n')
    rex(["config", "reload"])
    records = json.loads(rex(["block", "call", "-b", block, "program_resume_records"]).stdout)
    assert any(r.get("chosen") and r.get("trusted") for r in records["records"]), records
    stop_server()
    code, _ = cli(["renew", issue], actor=launched["actor"], extra=flags, check=False)
    assert code, "inaccessible Rex must refuse renewal"
    inaccessible = next(row for row in cli(["sessions"]) if row["issue"] == issue)
    assert inaccessible["terminal_presence"] is None and inaccessible["harness_ready"] is None, inaccessible
    assert inaccessible["recovery"]
    start_server()
    restored_view, restored = until(lambda: (x if x and x[1]["instance"] != original["instance"] else None)
                                    if (x := registered()) else None, "trusted native restore")
    assert restored["conversation"] == original["conversation"] and restored["file"] == original["file"]
    assert restored_view["claim"]["claimed_at"] == claim_before["claimed_at"]
    assert restored_view["claim"]["actor"] == claim_before["actor"]
    code, _ = cli(["renew", issue], actor=launched["actor"], extra=flags, check=False)
    assert code, "superseded instance must refuse renewal"
    flags[-1] = restored["instance"]
    cli(["note", issue, "restored-bound-cli"], actor=launched["actor"], extra=flags)
    print("PASS actual trusted native restore preserves conversation/claim and fences old instance")
    print(rex(["capture", "-b", block, "--trim", "--unwrap"]).stdout)
    offset = len(Path(restored["file"]).read_text().splitlines())
    (root / "tool-plan.json").write_text(json.dumps(plan("restored", launched_actor)))
    # Explicit test input to the verified fixture TUI, not a tracker wake route.
    rex(["send", "-b", block, "Run the restored acceptance probe."])
    rex(["send-key", "-b", block, "enter"])
    verify_tools("restored", restored, offset)

    # No trust yields a shell, not a replacement harness or a routable wake.
    stop_server()
    (root / "init.lua").write_text('rex.set("resume.defaults", false)\n')
    start_server()
    time.sleep(0.5)
    code, _ = cli(["renew", issue], actor=launched["actor"], extra=flags, check=False)
    assert code
    code, _ = cli(["send", issue, "must-not-reach-shell"], check=False)
    assert code
    statuses = cli(["sessions"])
    row = next(row for row in statuses if row["issue"] == issue)
    assert row["terminal_presence"] is True and row["harness_ready"] is not True, row
    assert row["recovery"]
    print("PASS shell fallback remains inspectable but cannot renew or receive terminal wake")
except Exception:
    log.flush()
    print((root / "server.log").read_text())
    if "block" in globals() and server is not None:
        print(rex(["capture", "-b", block, "--trim", "--unwrap"], check=False).stdout)
    raise
finally:
    stop_server()
    log.close()
    # Only this test's state tree; no default Rex endpoint/session is touched.
    shutil.rmtree(root)
