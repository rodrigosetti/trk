"""Rehearse offline upgrades from pinned native predecessors to a release archive."""

import argparse
from contextlib import chdir
import json
from pathlib import Path
import selectors
import shutil
import signal
import socket
import subprocess
import tarfile
import tempfile

from build_predecessors import OUTPUT, REVISIONS
from exercise_upgrade import exercise, require, schema
from release import DIST, read_plan


def dogfood_owner(old, new, repo, env):
    # Console 1 has no detached lifecycle. Only interrupt our own foreground child.
    with subprocess.Popen([old, 'dashboard', '--no-open'], cwd=repo, env=env,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as owner:
        try:
            with selectors.DefaultSelector() as ready:
                ready.register(owner.stdout, selectors.EVENT_READ)
                require(ready.select(10) and owner.stdout.readline().startswith(b'http://127.0.0.1:'),
                        'old foreground dashboard did not start')
            refused = subprocess.run([new, 'server', 'start', '--json'], cwd=repo, env=env,
                                     capture_output=True, timeout=15)
            require(refused.returncode and not json.loads(refused.stdout)['ok'] and owner.poll() is None,
                    'candidate took over the incompatible owner')
        finally:
            if owner.poll() is None:
                owner.send_signal(signal.SIGINT)
                owner.wait(timeout=10)


def migrate(root, old, new, dashboard):
    root.mkdir()
    repo = root / 'project'
    tracker = root / '.trk'
    tools = root / 'tools'
    tools.mkdir()
    for tool in ('git', 'env', 'sh'):
        (tools / tool).symlink_to(shutil.which(tool))
    env = dict(HOME=str(root), TRK_HOME=str(tracker), TMPDIR=str(root), PATH=str(tools),
               GIT_CONFIG_NOSYSTEM='1', GIT_CEILING_DIRECTORIES=str(root), NO_COLOR='1')
    (root / '.gitconfig').write_text('[user]\nname = Release Trial\nemail = trial@example.invalid\n')
    subprocess.run(['git', 'init', '-q', '-b', 'main', repo], env=env, check=True)
    subprocess.run(['git', 'commit', '-qm', 'Base', '--allow-empty'], cwd=repo, env=env, check=True)

    def cli(binary, *args, error=None):
        result = subprocess.run([binary, '--json', *args], env=env, cwd=repo, text=True,
                                capture_output=True, timeout=15)
        require(bool(result.returncode) == bool(error), f'{args}: {result.stdout} {result.stderr}')
        response = json.loads(result.stdout)
        if error:
            require(not response['ok'] and response['error']['code'] == error, response)
            return
        require(response['ok'], response)
        return response['data']

    cli(old, 'install')
    config = tracker / 'config.toml'
    config.write_text(config.read_text() + '\n[workers.held]\nquery = "type=change"\nslots = 1\n')
    original = config.read_bytes()
    issue = cli(old, 'create', 'Retain this run', '--repo', '.', '--field', 'scope=Archive history',
                '--field', 'acceptance_criteria=Keep the worktree')['id']
    # Use the real foreground supervisor without discovering an installed harness.
    harness = tools / 'omp'
    harness.write_text('#!/bin/sh\nexec "$HOME/tools/trk" release "$TRK_ISSUE" -m "Drained" --json\n')
    harness.chmod(0o700)
    (tools / 'trk').symlink_to(old)
    subprocess.run([old, 'run', issue, '--foreground'], cwd=repo, env=env, check=True,
                   stdout=subprocess.DEVNULL, timeout=15)
    history = cli(old, 'show', issue, '--with', 'runs,claims,notes')
    require(history['state'] == 'open' and len(history['runs']) == 1 and history['runs'][0]['ended_at'], history)
    worktree = Path(history['runs'][0]['worktree'])
    require(worktree.is_relative_to(root), worktree)
    (worktree / 'handoff').write_text('Preserve uncommitted work')
    if dashboard:
        dogfood_owner(old, new, repo, env)
    cli(old, 'backup', root / 'backup.sqlite')
    snapshot = root / 'before'
    shutil.copytree(tracker, snapshot, symlinks=True)
    skill = root / '.agents/skills/trk'
    shutil.copytree(skill, root / 'before-skill')
    report = cli(new, 'upgrade')
    db = report['database']
    require(report['read_only'] and report['apply']['supported'] and db['status'] == 'pending'
            and (db['current_version'], db['target_version']) == (30, 31) and db['backup_required'], db)
    # Real failure before migration: the required automatic snapshot cannot be made.
    backups = tracker / 'backups'
    backups.write_text('occupied')
    refused = subprocess.run([new, 'install', '--json'], cwd=repo, env=env, capture_output=True, timeout=15)
    require(refused.returncode and not json.loads(refused.stdout)['ok'] and schema(tracker / 'trk.db') == 30
            and config.read_bytes() == original, 'failed upgrade changed storage or configuration')
    backups.unlink()
    require(cli(old, 'show', issue)['title'] == history['title'], 'failed upgrade lost old access')
    require(not cli(new, 'install')['db_created'], 'upgrade replaced existing database')
    require(cli(new, 'whoami')['skill'] == 'current', 'known predecessor guidance was not refreshed')
    require(schema(tracker / 'trk.db') == 31 and schema(root / 'backup.sqlite') == 30
            and any(schema(path) == 30 for path in backups.glob('trk.db.migration-*.db')), 'missing recovery copy')
    cli(old, 'note', issue, 'obsolete writer', error='newer_database')
    require(not cli(new, 'server', 'status')['running'], 'offline install started a server')
    directory = tracker / 'server'
    directory.mkdir(mode=0o700, exist_ok=True)
    with chdir(directory), socket.socket(socket.AF_UNIX) as stale:
        stale.bind('api.sock')
        Path('api.sock').chmod(0o600)
    try:
        state = cli(new, 'server', 'start')
        require(state['running'] and not state['automation']['queue']['enabled']
                and state['automation']['workers_enabled'] == 0, state)
        restored = cli(new, 'show', issue, '--with', 'runs,claims,notes')
        require(all(restored[k] == history[k] for k in ('runs', 'claims', 'content', 'repository', 'notes'))
                and (worktree / 'handoff').read_text() == 'Preserve uncommitted work'
                and config.read_bytes() == original, 'retained history, worktree or configuration changed')
        require(cli(new, 'worker', 'status', 'held')['status'] == 'disabled', 'worker started')
    finally:
        cli(new, 'server', 'stop')
    # No new work: restore the complete stopped home at its original absolute path.
    # Keep the migrated copy separately, never overlay a snapshot or its WAL.
    tracker.rename(root / 'upgraded')
    snapshot.rename(tracker)
    skill.rename(root / 'upgraded-skill')
    (root / 'before-skill').rename(skill)
    require(cli(old, 'show', issue, '--with', 'runs,claims,notes') == history, 'offline restore lost history')
    print(f'PASS {old.name}: failed snapshot, 30 -> 31, old writer fenced, stale socket, disabled intent, retained run and offline restore')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archive', type=Path)
    args = parser.parse_args()
    binaries = {}
    for name, commit in REVISIONS.items():
        binary = (OUTPUT / name).resolve(strict=True)
        version = subprocess.check_output([binary, '--version'], text=True).strip()
        require(version.endswith(f'({commit[:10]})'), f'unexpected {name} binary: {version}')
        binaries[name] = binary
    with tempfile.TemporaryDirectory(dir=DIST.resolve()) as temporary:
        root = Path(temporary)
        with tarfile.open(args.archive) as archive:
            archive.extractall(root, filter='data')
        new = root / args.archive.name.removesuffix('.tar.gz') / 'trk'
        plan = read_plan()
        require(subprocess.check_output([new, '--version'], text=True).strip() ==
                f"trk {plan['version']} ({plan['short']})", 'archive differs from release plan')
        exercise(binaries['project'], new)
        for name in ('per-user', 'dashboard'):
            migrate(root / name, binaries[name], new, name == 'dashboard')


if __name__ == '__main__':
    main()
