#!/usr/bin/env python3
"""Record real trk CLI/TUI output. Never use this against an existing tracker.

Prepare, commit the fictional seed, then record. Recording pauses for a real
issue-branch commit; see docs/dashboard-tour.md. No database writes or screen
fixtures: all tracker changes go through trk, all frames come from the PTY.
"""
import argparse
import codecs
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import shlex
import struct
import subprocess
import termios
import time

REPO = Path(__file__).resolve().parents[1]
ROOT = REPO / "target/dashboard-tour/harbor"
MEDIA = REPO / "docs/media/dashboard"
BINARY = REPO / "target/debug/trk"
COLS, ROWS = 110, 38


def environment():
    # Only the explicitly disposable child tracker loses managed-run authority.
    # The parent shell's actor, TRK_DIR and run identity remain untouched.
    env = os.environ.copy()
    for name in list(env):
        if name.startswith("TRK_") or name in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"):
            del env[name]
    env.update(TRK_DIR=str(ROOT / ".trk"), TRK_USER_DIR=str(ROOT / ".user"),
               TRK_ACTOR=os.environ["TRK_ACTOR"], GIT_CONFIG_GLOBAL="/dev/null",
               GIT_CONFIG_NOSYSTEM="1", TERM="xterm-256color", LC_ALL="en_US.UTF-8",
               PATH=str(BINARY.parent) + os.pathsep + os.environ["PATH"],
               PS1="harbor $ ", PROMPT_COMMAND="", HISTFILE="/dev/null", EDITOR="vi", VISUAL="vi",
               TMPDIR=str(ROOT / ".trk/tmp"))
    return env


def run(*args):
    result = subprocess.run(args, cwd=ROOT, env=environment(), capture_output=True, text=True)
    if result.returncode:
        raise RuntimeError(f"{args}: {result.stdout}\n{result.stderr}")
    return result.stdout


def trk(*args):
    return json.loads(run(str(BINARY), *args, "--json"))["data"]


def create(title, **kwargs):
    args = ["create", title, "--type", "change", "--field", "scope=" + title,
            "--field", "acceptance_criteria=Verify the fictional harbor project offline."]
    for key, value in kwargs.items():
        args += ["--" + key.replace("_", "-"), value]
    return trk(*args)["id"]


def prepare():
    if ROOT.exists():
        raise SystemExit(f"Refusing to replace existing demo: {ROOT}")
    ROOT.mkdir(parents=True)
    run("git", "init", "-q", "-b", "main")
    run("git", "config", "user.name", "Harbor Demo")
    run("git", "config", "user.email", "demo@example.invalid")
    (ROOT / "harbor.txt").write_text("Harbor departures\n")
    (ROOT / ".gitignore").write_text(".trk/\n.user/\n.agents/\n")
    trk("install", "--minimal", "--prefix", "harbor")
    (ROOT / ".trk/tmp").mkdir()
    (ROOT / ".trk/config.toml").write_text('''schema = 2
use = "std.compositions.local"
[imports]
std = "builtin:standard@1"
[issues]
prefix = "harbor"
[skill]
path = ""
[run]
base = "main"
verify = "grep -q 'Local tide times' harbor.txt"
[tags]
accessibility = "Check readable labels and keyboard access."
docs = "Use concise passenger-facing language."
zz-passenger-information-and-accessibility-review-with-full-keyboard-navigation-and-high-contrast-boarding-instructions = "Review the full fictional boarding guide, including keyboard navigation, readable legends, high contrast, clear dock names, local tide instructions, and passenger-facing safety wording. Keep these instructions visible during the review."
[workers.passenger]
query = "tag=accessibility"
slots = 2
[workers.maintenance]
query = "priority=P1"
slots = 1
''')
    print("Prepared fictional seed. Commit target/dashboard-tour/harbor before recording.")


PRIVATE_LOG = str(ROOT / ".trk/queue.log")


def public_event(event):
    # One genuine UI row exposes an absolute path. Keep a visibly labeled,
    # same-cell-width privacy redaction; never replace dashboard state.
    if event[1] == "o" and PRIVATE_LOG in event[2]:
        label = "[local demo log path redacted]".ljust(len(PRIVATE_LOG))
        return [event[0], event[1], event[2].replace(PRIVATE_LOG, label)]
    return event


class Capture:
    def __init__(self, append=False):
        import pyte
        from tour_terminal import TourScreen
        self.screen = TourScreen(COLS, ROWS)
        self.stream = pyte.Stream(self.screen)
        self.decode = codecs.getincrementaldecoder("utf-8")("replace")
        self.start = time.monotonic()
        self.events = []
        self.chapters = []
        if append:
            previous = [json.loads(line) for line in (MEDIA / "tour.cast").read_text().splitlines()]
            self.events = previous[1:]
            self.chapters = json.loads((MEDIA / "chapters.json").read_text())
            self.start -= self.events[-1][0] + 1
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.chdir(ROOT)
            os.execve("/bin/bash", ["bash", "--noprofile", "--norc", "-i"], environment())
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
        self.screen.respond = lambda data: os.write(self.fd, data.encode())
        self.pump(0.8)

    def pump(self, seconds=1):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            ready, _, _ = select.select([self.fd], [], [], max(0, end - time.monotonic()))
            if ready:
                try:
                    data = os.read(self.fd, 65536)
                except OSError:
                    break
                if not data:
                    break
                text = self.decode.decode(data)
                self.events.append([round(time.monotonic() - self.start, 3), "o", text])
                self.stream.feed(text)

    def key(self, keys, hold=1.5):
        self.events.append([round(time.monotonic() - self.start, 3), "i", keys])
        os.write(self.fd, keys.encode())
        self.pump(hold)

    def command(self, command, hold=2):
        self.key(command + "\r", hold)

    def text(self):
        return "\n".join(self.screen.display)

    def expect(self, text):
        if text.lower() not in self.text().lower():
            raise RuntimeError(f"Missing {text!r}:\n{self.text()}")

    def chapter(self, title):
        self.chapters.append([round(time.monotonic() - self.start, 3), title])
        self.command("printf '\\033[?1049l\\033[2J\\033[H%s\\n' " + shlex.quote(title), 3)

    def dashboard(self):
        self.command("trk dashboard", 2)
        self.expect("Ready")

    def find(self, term):
        self.key("\x1b", 0.2)
        self.key("\x1b", 0.2)
        self.key("/" + term + "\r", 1)
        self.expect(term)

    def resize(self, rows):
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, COLS, 0, 0))
        self.screen.resize(lines=rows, columns=COLS)
        self.events.append([round(time.monotonic() - self.start, 3), "r", f"{COLS}x{rows}"])
        self.pump(1)

    def save(self):
        MEDIA.mkdir(parents=True, exist_ok=True)
        header = {"version": 2, "width": COLS, "height": ROWS,
                  "title": "trk dashboard — fictional Harbor project", "env": {"TERM": "xterm-256color"}}
        with (MEDIA / "tour.cast").open("w") as out:
            out.write(json.dumps(header, ensure_ascii=False) + "\n")
            for event in self.events:
                out.write(json.dumps(public_event(event), ensure_ascii=False) + "\n")
        (MEDIA / "chapters.json").write_text(json.dumps(self.chapters, indent=2) + "\n")


def record():
    if not (ROOT / ".git/refs/heads/main").exists():
        raise SystemExit("Commit the fictional seed first.")
    if (MEDIA / "tour.cast").exists():
        raise SystemExit("Refusing to overwrite a capture; move it aside explicitly first.")
    # The user explicitly requested fictional epics/grouping for this demo only.
    trk("epic", "list")
    trk("epic", "create", "passenger-info", "-d", "Fictional passenger information release")
    blocker = create("Approve dock labels", epic="passenger-info")
    blocked = create("Print dock signs", blocked_by=blocker, epic="passenger-info")
    active = create("Audit keyboard labels", priority="P1")
    trk("claim", active)
    decision = create("Choose the harbor map palette")
    trk("claim", decision)
    trk("wait", decision, "--reason", "Human design decision; no automatic check")
    spare = create("Retire the paper timetable")
    trk("edit", spare, "--add-tag", "docs")
    (ROOT / ".trk/tour-ids.json").write_text(json.dumps(dict(blocker=blocker, blocked=blocked,
                                                             active=active, decision=decision, spare=spare)))
    c = Capture()
    try:
        c.chapter("01 / Harbor: a fictional, isolated Git project. Real trk; no live agent harness.")
        c.command("trk create 'Publish local tide times' --type change --epic passenger-info --field 'scope=Add a local tide note for passengers.' --field 'acceptance_criteria=The tide note is present in harbor.txt.'", 3)
        story = trk("list", 'title="Publish local tide times"')[0]["id"]
        ids = json.loads((ROOT / ".trk/tour-ids.json").read_text())
        ids["story"] = story
        (ROOT / ".trk/tour-ids.json").write_text(json.dumps(ids))
        c.dashboard()
        c.resize(54)
        c.key("?", 5)
        c.expect("Tag picker")
        c.key("\x1b")
        c.resize(ROWS)
        c.key("g\r", 2)  # fold first section
        c.key("\r", 1)
        c.key("G", 2)
        c.key("g", 1)
        c.find("tide")
        c.key("\r", 3)
        c.expect("Add a local tide note")
        c.key("G", 2)
        c.key("g", 1)
        c.key("\x1b")
        c.key("p", 2)
        c.key("1", 2)
        c.key("mMeasured against the fictional harbor timetable.\r", 2)
        c.key("t", 2)
        c.expect("accessibility")
        c.key(" \r", 2)
        c.key("t", 1)
        c.key("c", 1)
        c.key("\x1b", 1)  # cancel draft
        c.key("q", 1)

        c.chapter("02 / Editing, links and blockers. The same tide issue stays in focus.")
        c.command(f"trk edit {story} --title 'Publish local tide times and safety note' --add-tag docs", 2)
        c.command(f"trk link {story} https://example.invalid/harbor/tides -l 'Fictional tide specification'", 2)
        c.command(f"trk dep add {blocker} --blocks {story}", 2)
        c.dashboard()
        c.find("tide")
        c.key("e", 3)
        c.expect("+++")
        c.key(":%s/safety note/safety notes/\r", 2)
        c.key(":wq\r", 3)
        c.key("r", 2)
        c.expect("blocked")
        c.key("\r", 3)
        c.key("J", 3)
        c.key("K", 2)
        c.key("\x1b", 1)
        c.key("\x1b", 1)
        c.key("T", 2)
        c.key("j\r", 2)
        c.find("tide")
        c.key("\x1b", 2)
        c.key("T\r", 2)  # unset tags
        c.key("Tc", 2)
        c.key("E", 2)
        c.key("E", 2)
        c.key("q", 1)
        from dashboard_tour_finish import finish
        finish(c, ids)
    finally:
        c.save()
        os.close(c.fd)
    print(f"Saved {MEDIA / 'tour.cast'} ({c.events[-1][0]:.1f}s)")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["prepare", "record", "resume"])
    args = parser.parse_args()
    if args.action == "prepare":
        prepare()
    elif args.action == "record":
        record()
    else:
        from dashboard_tour_finish import resume
        resume()
