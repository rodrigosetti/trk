"""Offline consumer scenarios for an extracted release binary, not a prior API.

Resolver/answer matrices live in scoped Rust tests; this checks their integration
with the shipped binary. Only Git and trk execute; fake discovery tools cannot
launch a harness or contact GitHub.
"""

import json
from pathlib import Path
import shutil
import subprocess


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def snapshot(root):
    return {str(p.relative_to(root)): p.read_bytes()
            for p in root.rglob("*") if p.is_file()}


def exercise(binary, root, environment, sources):
    tools = root / "offline-tools"
    tools.mkdir()
    for name in ("gh", "omp", "codex", "claude", "pi", "opencode"):
        tool = tools / name
        # Only GitHub authentication is expected during installation.
        tool.write_text('#!/bin/sh\n[ "$1 $2" = "auth status" ] && exit 0\nexit 1\n')
        tool.chmod(0o755)
    env = dict(environment, PATH=f"{tools}:{environment['PATH']}",
               TRK_ACTOR="agent:release:packaged-bundle")

    def tracker(repo):
        return root / "trackers" / repo.name

    def project(name, *install):
        repo = root / name
        repo.mkdir()
        subprocess.run(["git", "init", "-q", "-b", "main", str(repo)],
                       env=env, check=True)
        for args in (("config", "user.name", "Release Trial"),
                     ("config", "user.email", "release@example.invalid"),
                     ("remote", "add", "origin", "https://github.com/example/offline.git"),
                     ("commit", "-q", "--allow-empty", "-m", "Trial")):
            subprocess.run(["git", "-C", str(repo), *args], env=env, check=True)
        cli(repo, "install", *install)
        return repo

    def envelope(repo, *args):
        result = subprocess.run([str(binary), "--json", *args], cwd=repo,
                                env=dict(env, TRK_HOME=str(tracker(repo))), text=True, capture_output=True)
        require(result.returncode == 0, f"{args}: {result.stdout}\n{result.stderr}")
        value = json.loads(result.stdout)
        require(value["ok"], f"{args}: {value}")
        return value

    def cli(repo, *args):
        return envelope(repo, *args)["data"]

    def create(repo, title, kind=None, **answers):
        args = ["create", title, "--repo", "."]
        if kind:
            args += ["--type", kind]
        for name, text in answers.items():
            args += ["--field", f"{name}={text}"]
        return cli(repo, *args)["id"]

    def plan(repo, issue, *overrides):
        return cli(repo, "run", issue, "--dry-run", "--full", *overrides)

    def config(repo, text):
        (tracker(repo) / "config.toml").write_text(text)

    def standard(composition="local", imported="builtin:standard@1"):
        return f'schema = 2\nuse = "std.compositions.{composition}"\n[imports]\nstd = "{imported}"\n'

    def identity(spec, resource):
        return spec[resource]["reference"]["identity"]["name"]

    literal = "Reported {{ not_a_template }}\nsecond=value @literal"
    for composition in ("local", "github"):
        repo = project(composition, "--bundle", composition)
        issue = create(repo, "Packaged title", scope=literal,
                       acceptance_criteria="Verify the packaged workflow")
        spec = plan(repo, issue)
        require(identity(spec, "agent") == "implementer", spec)
        require(identity(spec, "harness") == "omp" and
                spec["model"] == "openai-codex/gpt-6.2-sol" and spec["reasoning"] == "medium", spec)
        require(spec["landing_kind"] == ("local_merge" if composition == "local" else "github_pr"), spec)
        require(literal in spec["briefing"], "answers were evaluated or lost")
        require(cli(repo, "show", issue)["title"] == "Packaged title", spec)
        require(len(cli(repo, "list")) == 1, "packaged issue not listed")
        instructions = spec["instructions"].lower()
        if composition == "github":
            require("the gate observes only" in instructions and
                    "grants no merge, approval" in instructions,
                    "PR tracking must not grant merge authority")
        else:
            require("serialized queue" in instructions and "not a commit alone" in instructions,
                    "local completion must require queued landing")
        require("trk wait" in spec["instructions"], "branch completion must wait for landing")
        for name in ("agents", "types", "prompts"):
            require(not (tracker(repo) / name).exists(), "standard resources were copied")
        # Review remains an explicit notes route, never a branch approval gate.
        config(repo, standard(composition) + '''
[routes.review]
type = "std.types.review"
agent = "std.agents.reviewer"
workflow = "std.workflows.notes"
''')
        review = create(repo, "Independent findings", "review", revision="HEAD", scope="Read only")
        reviewed = plan(repo, review)
        require(identity(reviewed, "agent") == "reviewer", reviewed)
        review_rules = reviewed["instructions"].lower()
        require("do not edit repository" in review_rules and "no mandatory review gate" in review_rules,
                "review must remain independent findings, not implementation or approval")
        require(reviewed["landing_kind"] is None and reviewed["workspace"]["worktree"] is None, reviewed)

    # Copy exact current sources, then consume them only through explicit paths.
    vendor = root / "vendor"
    shutil.copytree(sources / "bundles/standard", vendor)
    exact = snapshot(vendor)
    repo = project("path-import", "--from", str(vendor / "bundle.toml"))
    issue = create(repo, "Path imported", scope="Explicit manifest", acceptance_criteria="Use vendored files")
    spec = plan(repo, issue)
    require(spec["landing_kind"] == "local_merge", spec)
    config(repo, standard(imported="../../vendor/bundle.toml"))
    require(plan(repo, issue)["landing_kind"] == "local_merge", "relative import used process cwd")
    require(snapshot(vendor) == exact, "vendored source bytes changed")

    # No use and no implicit standard import: all resources belong to the user.
    repo = project("fully-custom", "--minimal")
    config(repo, (sources / "examples/config-v2/custom.toml").read_text())
    issue = create(repo, "Custom question", question="Why?", scope=literal)
    spec = plan(repo, issue)
    require(identity(spec, "agent") == "researcher" and spec["landing_kind"] is None, spec)
    require(spec["compute"]["reference"]["identity"]["bundle"].get("File"), spec)

    # Inherit bug fields/evidence; override role and hard compute, not delivery.
    repo = project("incident", "--bundle", "github")
    config(repo, standard("github") + '''
[types.incident]
extends = "std.types.bug"
append_guidance = ["prompts.incident"]
[prompts.incident]
source = "inline"
text = "INCIDENT-EVIDENCE: record the incident timeline."
[agents.specialist]
extends = "std.agents.implementer"
[compute.profiles.incident]
extends = "std.compute.deep"
model = "openai-codex/gpt-6.1-sol"
reasoning = "high"
[compute.by_difficulty]
hard = "compute.incident"
[routes.incident]
agent = "agents.specialist"
workflow = "std.workflows.repository_change"
''')
    require(cli(repo, "fields", "--type", "incident")["fields"] ==
            ["how_to_reproduce", "testing_criteria"], "bug fields not inherited")
    issue = create(repo, "Hard incident", "incident", how_to_reproduce=literal,
                   testing_criteria="Regression and incident evidence")
    cli(repo, "edit", issue, "--difficulty", "hard")
    spec = plan(repo, issue)
    require(identity(spec, "agent") == "specialist" and identity(spec, "compute") == "incident", spec)
    require(spec["model"] == "openai-codex/gpt-6.1-sol" and spec["reasoning"] == "high", spec)
    require(spec["difficulty"] == "hard" and spec["landing_kind"] == "github_pr", spec)
    override = plan(repo, issue, "--agent", "std.agents.implementer")
    require(identity(override, "agent") == "implementer", override)
    require("INCIDENT-EVIDENCE" in override["instructions"] and
            "root cause" in override["instructions"].lower(), "agent override lost type evidence")
    require(override["landing_kind"] == "github_pr", "agent override changed delivery")

    print("PASS packaged bundle: local/github, path/vendor, custom/no-use, review, hard incident/override")
