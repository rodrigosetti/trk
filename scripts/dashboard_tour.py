#!/usr/bin/env python3
"""Record real trk CLI/TUI output in a private fixture. See docs/dashboard-tour.md."""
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

import pyte
from tour_terminal import TourScreen

REPO = Path(__file__).resolve().parents[1]
DEMO = REPO / 'target/dashboard-tour'
ROOT = DEMO / 'harbor'
HOME = DEMO / 'home'
TRACKER = HOME / '.trk'
MEDIA = DEMO / 'capture'
BINARY = REPO / 'target/debug/trk'
COLS, ROWS = 110, 38


def environment():
    # No live config, credentials, launcher sockets or managed-run authority.
    return dict(HOME=str(HOME), TRK_HOME=str(TRACKER), TMPDIR=str(DEMO / 'tmp'),
                TRK_ACTOR='agent:tour:harbor', GIT_CEILING_DIRECTORIES=str(DEMO),
                GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL='/dev/null',
                TERM='xterm-256color', LC_ALL='en_US.UTF-8',
                PATH=f'{BINARY.parent}:/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin',
                PS1='harbor $ ', HISTFILE='/dev/null')


def run(*args):
    result = subprocess.run(args, cwd=ROOT, env=environment(), capture_output=True, text=True)
    if result.returncode:
        raise RuntimeError(f'{args}: {result.stdout}\n{result.stderr}')
    return result.stdout


def trk(*args):
    return json.loads(run(str(BINARY), *args, '--json'))['data']


def prepare():
    DEMO.mkdir(mode=0o700)  # never reuse an existing home or checkout
    for directory in (HOME, ROOT, MEDIA, DEMO / 'tmp'):
        directory.mkdir()
    run('git', 'init', '-q', '-b', 'main')
    run('git', 'config', 'user.name', 'Harbor Demo')
    run('git', 'config', 'user.email', 'demo@example.invalid')
    (ROOT / 'harbor.txt').write_text('Harbor departures\n')
    (ROOT / '.gitignore').write_text('.trk/\n')
    (ROOT / '.trk').mkdir()
    (ROOT / '.trk/config.toml').write_text('''schema = 2
[run]
base = "main"
verify = "grep -q 'Local tide times' harbor.txt"
''')
    trk('install', '--minimal')
    with (TRACKER / 'config.toml').open('a') as config:
        config.write('''
[imports]
std = "builtin:standard@1"
[tags]
docs = "Use concise passenger-facing language."
[workers.passenger]
query = "tag=docs"
slots = 2
''')
    # A minimal installation has no active composition; select it at the root.
    manifest = TRACKER / 'config.toml'
    manifest.write_text('use = "std.compositions.local"\n' + manifest.read_text())
    trk('fields', '--repo', '.')
    print(f'Commit .gitignore and harbor.txt in {ROOT} before recording.')


class Capture:
    def __init__(self, append=False):
        self.screen = TourScreen(COLS, ROWS)
        self.stream = pyte.Stream(self.screen)
        self.decode = codecs.getincrementaldecoder('utf-8')('replace')
        self.events = []
        self.chapters = []
        self.start = time.monotonic()
        if append:
            self.events = [json.loads(line) for line in (MEDIA / 'tour.cast').read_text().splitlines()[1:]]
            self.chapters = json.loads((MEDIA / 'chapters.json').read_text())
            self.start -= self.events[-1][0] + 1
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.chdir(ROOT)
            os.execve('/bin/bash', ['bash', '--noprofile', '--norc', '-i'], environment())
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack('HHHH', ROWS, COLS, 0, 0))
        self.screen.respond = lambda data: os.write(self.fd, data.encode())
        self.pump(0.4)

    def clock(self):
        return round(time.monotonic() - self.start, 3)

    def pump(self, seconds):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            ready, _, _ = select.select([self.fd], [], [], max(0, end - time.monotonic()))
            if not ready:
                break
            try:
                data = os.read(self.fd, 65536)
            except OSError:
                break
            if not data:
                break
            text = self.decode.decode(data)
            self.events.append([self.clock(), 'o', text])
            self.stream.feed(text)

    def key(self, keys, hold=2, wait=0.3):
        self.events.append([self.clock(), 'i', keys])
        os.write(self.fd, keys.encode())
        self.pump(wait)
        self.start -= hold  # leave the real frame on screen for reading

    def command(self, command, hold=3, wait=0.65):
        self.key(command + '\r', hold, wait)

    def expect(self, text):
        screen = '\n'.join(self.screen.display)
        if text.lower() not in screen.lower():
            raise RuntimeError(f'Missing {text!r}:\n{screen}')

    def chapter(self, title):
        self.chapters.append([self.clock(), title])
        self.command("printf '\\033[2J\\033[H%s\\n' " + shlex.quote(title), 2)

    def dashboard(self):
        self.command('trk dashboard --terminal')
        self.expect('All repositories')

    def find(self, term):
        self.key('/' + term + '\r')
        self.expect(term)

    def save(self):
        self.command('exit', 0)
        os.close(self.fd)
        os.waitpid(self.pid, 0)
        header = {'version': 2, 'width': COLS, 'height': ROWS,
                  'title': 'trk dashboard — one Harbor tracker', 'env': {'TERM': 'xterm-256color'}}
        # Preserve terminal cell positions when hiding the local source path.
        private = str(REPO)
        label = '[demo path]'.ljust(len(private), '.')
        with (MEDIA / 'tour.cast').open('w') as out:
            out.write(json.dumps(header, ensure_ascii=False) + '\n')
            for when, kind, text in self.events:
                text = text.replace(private, label)
                out.write(json.dumps([when, kind, text], ensure_ascii=False) + '\n')
        (MEDIA / 'chapters.json').write_text(json.dumps(self.chapters, indent=2) + '\n')
        print(f'Saved {MEDIA} ({self.events[-1][0]:.1f}s)')


def record():
    run('git', 'rev-parse', '--verify', 'main')
    if (MEDIA / 'tour.cast').exists() or trk('list'):
        raise SystemExit('Refusing to reuse an existing recording or populated fixture.')
    c = Capture()
    c.chapter('Filing / One installation. No repository unless selected, even here inside Git.')
    c.command("trk create 'Check tide source' --field 'question=Which board is current?' --field 'scope=Dock A'")
    research = trk('list')[0]['id']
    c.command("trk create 'Publish local tide times' --repo . --field 'scope=Add tide times to harbor.txt' "
              "--field 'acceptance_criteria=The note names the dock board.'")
    story = trk('list', 'title="Publish local tide times"')[0]['id']
    c.command(f'trk dep add {research} --blocks {story}')
    c.command(f"trk note {story} 'See #{research} for the source.'")
    c.command("trk list 'repo=none'")
    c.command('trk list --repo .')
    c.chapter('Filters / B filters the view. The independent research still blocks the change.')
    c.dashboard()
    c.expect('Blocked')
    c.key('B')
    c.expect('No repository')
    c.key('j\r')
    c.expect('Check tide source')
    c.key('B')
    c.key('j\r')
    c.expect('Publish local tide times')
    c.key('c')
    c.expect('Create issue')
    c.expect('No repository')
    c.key('\x1b', 1)
    c.find('Publish')
    c.key('\r', 3)
    c.expect('The note names')
    c.key('#')
    c.expect('Follow mention')
    c.key('\r', 3)
    c.expect('Which board')
    c.key('\x1b')
    c.key('\x1b', 1)
    c.key('q', 1)
    c.chapter('Readiness / Record the finding, close the owned research and inspect the unblocked change.')
    c.command(f"trk claim {research} --json | jq '.data | {{id,state}}'")
    c.command(f"trk close {research} -m 'Dock A displays current local times.'")
    c.command('trk ready --repo .')
    c.dashboard()
    c.find('Publish')
    c.key('p')
    c.key('1')
    c.key('t')
    c.expect('docs')
    c.key(' \r')
    c.key('mUse local time on the passenger notice.\r')
    c.key('r')
    c.expect('Start an agent session')
    c.key('n')
    c.key('q', 1)
    c.chapter('Worktree / A manual claim on the issue branch. No harness or launcher.')
    c.command(f'git worktree add -q -b trk/{story} ../tide')
    c.command(f"trk claim {story} --worktree ../tide --json | jq '.data | {{id,state}}'")
    if trk('show', story)['state'] != 'claimed':
        raise RuntimeError('Worktree claim failed')
    (DEMO / 'tide/harbor.txt').write_text('Harbor departures\nLocal tide times: consult the dock board.\n')
    c.command('git -C ../tide diff -- harbor.txt')
    c.save()
    (DEMO / 'story').write_text(story)
    print(f'Commit harbor.txt in {DEMO / "tide"} before finishing.')


def finish():
    story = (DEMO / 'story').read_text()
    if trk('show', story)['state'] != 'claimed' or run('git', '-C', '../tide', 'status', '--porcelain'):
        raise SystemExit('Expected the claimed issue and a clean, committed tide worktree.')
    c = Capture(append=True)
    c.chapter('Waiting / Accept the checkout landing. Worker admission and waiting checks are separate.')
    c.command("git -C ../tide log -1 --format='%h %s'")
    c.command(f"trk wait {story} --gate local-merged --reason 'Land the verified tide note'")
    c.dashboard()
    c.expect('Waiting')
    c.key('w', 3)
    c.expect('Workers')
    c.key('\t', 2)
    c.key('\t', 3)
    c.expect('checks')
    c.key('\x1b')
    c.key('q', 1)
    c.chapter('Landing / One explicit check in the demo. No watcher or worker starts.')
    c.command(f"trk queue run {story} --no-gc --json | jq '.data.results[] | {{issue,result}}'", 3, 2)
    c.command('cat harbor.txt')
    c.expect('Local tide times: consult')
    query = ('.data | .gate_result.attestations["branch:land"] as $land | '
             '{id,state,close_reason,stage:$land.operation.stage,verification_exit:$land.operation.verification_result,'
             'verified:$land.evidence.verified_oid,published:$land.evidence.published_oid}')
    c.command(f'trk show {story} --json | jq {shlex.quote(query)}', 4)
    c.expect('published')
    if trk('show', story)['close_reason'] != 'done':
        raise RuntimeError('Demo did not land')
    c.save()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    actions = {'prepare': prepare, 'record': record, 'finish': finish}
    parser.add_argument('action', choices=actions)
    actions[parser.parse_args().action]()
