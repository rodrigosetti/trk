"""Attended source install. Never run the candidate against a live old owner."""

from contextlib import ExitStack, contextmanager
import fcntl
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time


ROOT = Path(__file__).resolve().parents[1]
LEGACY_HOOK = '96255c4a80bb8747af999c51260271f0c31e22f8388ea21f5d4825fe5deeea34'
DRAIN = ('Finish active/waiting sessions and resolve uncertain launches, deliveries and gates '
         'with the old CLI when safe to run automation. Ordinary reads can start the server; '
         'stop remote/foreground watchers on their hosts. Do not kill processes or clear locks.')
OWNER = ('Recover the matching old executable at the original destination and check '
         'server status/logs with it. Do not replace an unknown owner or reseed the home.')


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def digest(path):
    result = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            result.update(block)
    return result.hexdigest()


def cargo_install_env(stage):
    # Cargo checks its install root; only the permanent destination matters to the caller.
    env = os.environ.copy()
    env['PATH'] = os.pathsep.join(filter(None, (env.get('PATH'), str(Path(stage) / 'bin'))))
    return env


def retire_hook():
    if not (ROOT / '.git').exists():
        return
    # Never follow core.hooksPath to a user's other repositories.
    common = subprocess.check_output(['git', 'rev-parse', '--git-common-dir'],
                                     cwd=ROOT, text=True).rstrip('\n')
    hooks = ROOT / common / 'hooks'
    hook = hooks / 'post-merge'
    if hooks.is_symlink() or hook.is_symlink():
        print(f'Keeping symlinked hook path: {hook}')
    elif hook.is_file():
        if digest(hook) == LEGACY_HOOK:
            hook.unlink()
            print(f'Removed legacy reinstall hook: {hook}')
        else:
            print(f'Keeping custom hook: {hook}')


def cli(binary, *args, save=None):
    result = subprocess.run([binary, *args, '--json'], stdout=subprocess.PIPE)
    if result.returncode:
        sys.stderr.buffer.write(result.stdout)
        raise RuntimeError(f'{binary} {args} exited {result.returncode}. {OWNER}')
    envelope = json.loads(result.stdout)
    require(envelope['ok'] is True, f'{binary} {args} failed; inspect the installation.')
    if save:
        save.write_bytes(result.stdout)
    return envelope['data']


def status(binary, home):
    state = cli(binary, 'server', 'status')
    require(state['socket'] == str(home / 'server/api.sock') and isinstance(state['running'], bool),
            f'Unexpected installation. {OWNER}')
    return state


def check_live(binary, home):
    # Only use ordinary queries against an already running, compatible owner.
    who = cli(binary, 'whoami')
    require(who['home'] == str(home) and (who['actor'] or '').startswith('human:'),
            'Check the tracker home and configured human identity.')
    queue = cli(binary, 'queue', 'status')
    workers = cli(binary, 'worker', 'list')['workers']
    require(not who['issues'].get('claimed', 0) and who['queue_running'] is None
            and cli(binary, 'sessions') == []
            # Schema 12 reported a single optional gate; 13+ lists every gate.
            and cli(binary, 'queue', 'schedule')['running'] in (None, [])
            and all(w['occupied'] == 0 and w['attempts'] == [] and w['status'] != 'conflict'
                    for w in workers)
            and queue['status'] in ('running', 'down', 'restarting', 'stopped')
            and (queue['runner'] is None or (queue['supervisor'] and not queue['runner']['busy']
                 and queue['runner']['pid'] == queue['supervisor']['pid']
                 and queue['runner']['host'] == queue['supervisor']['host'])), DRAIN)


@contextmanager
def offline(home):
    # Socket::bind takes an exclusive flock on each listener directory. Shared
    # locks fence both demand launch and foreground owners without faking a
    # running listener to `server status`, which probes with a shared lock.
    with ExitStack() as locks:
        for directory in (home / 'server', home / 'tailscale'):
            directory.mkdir(mode=0o700, exist_ok=True)
            fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
            locks.callback(os.close, fd)
            try:
                fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
            except BlockingIOError as error:
                raise RuntimeError(f'Close the active owner of {directory} before upgrading.') from error
        yield


def backup(binary, home, archive):
    database = archive / 'tracker.sqlite'
    cli(binary, 'backup', database)
    archive_path = archive / 'home.tar.gz'
    excluded = f'{home.name}/worktrees'
    print(f'Archiving stopped tracker home; leaving {home / "worktrees"} in place (not backed up).',
          flush=True)

    def exclude_worktrees(entry):
        # Reject the exact member before tarfile recurses into it.
        return None if entry.name == excluded else entry

    with tarfile.open(archive_path, 'w:gz', compresslevel=6) as tar:
        tar.add(home, arcname=home.name, filter=exclude_worktrees)
    subprocess.run(['tar', '-tzf', archive_path], stdout=subprocess.DEVNULL, check=True)
    files = [archive / 'trk', archive / 'intent.json', database, archive_path]
    hashes = ''.join(f'{digest(path)}  {path.name}\n' for path in files)
    (archive / 'SHA256SUMS').write_text(hashes)
    print(hashes)


def review(candidate, home, archive, save=True):
    report = archive / 'review.json'
    preview = cli(candidate, 'upgrade', save=report if save else None)
    if save:
        print(f'Review {report} (database, resources, effective plans and authority).')
    semantic = preview['semantic_migration']
    require(preview['read_only'] is True and preview['home'] == str(home)
            and preview['database']['status'] == 'current' and preview['apply']['supported'] is True
            and preview['resources']['status'] == 'available'
            and semantic['status'] == 'review_required' and semantic['candidate']['diagnostics'] == []
            and all(t['new']['status'] == 'available' and not t['changes'] and not t['risks']
                    for t in semantic['types']),
            'Incomplete or incompatible upgrade. Follow docs/install-upgrade.md; no migration accepted.')
    activity = preview['activity']
    require(activity['claimed'] == activity['sessions'] == activity['worker_attempts'] == 0
            and activity['queue_locked'] is False and activity['queue_active'] is False, DRAIN)
    return semantic['identities']['artifact_sha256']


def verify_intent(state, before):
    automation = state['automation']
    require(automation['queue']['enabled'] is before['automation']['queue']['enabled']
            and automation['workers_enabled'] == before['automation']['workers_enabled'],
            'Automation intent changed; inspect the saved server status before continuing.')


def restart(binary, home, before):
    cli(binary, 'server', 'start')
    # Startup can acknowledge before the first watch registration. Observe
    # readiness only; never change intent or try to repair the scheduler.
    deadline = time.monotonic() + 5
    while True:
        state = status(binary, home)
        require(state['running'], 'Server did not stay running. Inspect server logs.')
        verify_intent(state, before)
        queue = state['automation']['queue']
        if not queue['enabled'] or queue['status'] in ('running', 'working'):
            break
        require(time.monotonic() < deadline,
                'Enabled queue did not resume. Check server logs and queue status; older builds '
                'lack automatic resumption. Recovery remains unresolved; no settings were changed.')
        time.sleep(0.2)
    workers = cli(binary, 'worker', 'list')['workers']
    require(all(w['status'] == 'running' for w in workers if w['enabled']),
            'Enabled workers did not resume. Inspect worker list and server logs.')
    require(cli(binary, 'whoami')['home'] == str(home), 'Unexpected home after server restart.')


def verify_version(binary, version):
    require(subprocess.check_output([binary, '--version'], text=True).strip() == version,
            'Installed version differs from candidate.')


def upgrade(binary, candidate, home, pending, version):
    before = status(binary, home)
    if before['running']:
        check_live(binary, home)
    config = digest(home / 'config.toml')
    archive = Path(tempfile.mkdtemp(prefix='trk-before-upgrade.', dir=os.environ['HOME']))
    print(f'Private recovery directory: {archive}', flush=True)
    shutil.copy2(binary, archive / 'trk')
    (archive / 'intent.json').write_text(json.dumps(before, indent=2))
    # Remember whether to start the server even if the upgrade is interrupted.
    with pending.open('x') as marker:
        marker.write(str(archive))
    try:
        if before['running']:
            cli(binary, 'server', 'stop')
        with offline(home):
            require(not status(binary, home)['running'], OWNER)
            backup(binary, home, archive)
            reviewed = review(candidate, home, archive)
            require(input('Check compatibility. Type upgrade to replace trk: ') == 'upgrade',
                    'Cancelled; old binary retained.')
            require(digest(binary) == digest(archive / 'trk'), OWNER)
            require(digest(home / 'config.toml') == config
                    and review(candidate, home, archive, save=False) == reviewed,
                    'Reviewed inputs changed; keep the old binary and review again.')
            os.replace(candidate, binary)
            verify_version(binary, version)
            print(f'Replaced {binary}; refreshing shared guidance.', flush=True)
            result = cli(binary, 'install', save=archive / 'install.json')
            require(result['home'] == str(home) and result['db_created'] is False
                    and digest(home / 'config.toml') == config,
                    'Unexpected installation change; inspect backup before continuing.')
            for warning in result['warnings']:
                print(warning, file=sys.stderr)
            state = status(binary, home)
            require(not state['running'], 'Unexpected server during offline installation.')
            verify_intent(state, before)
            print(f"Shared skill: {result['skill']['state']}. Automation: {state['automation']}")
            if before['running']:
                require(input('Enabled work may run immediately. Type restart to start the server: ') == 'restart',
                        'Server left stopped.')
        if before['running']:
            restart(binary, home, before)
        else:
            print('Server left stopped. Ordinary reads may start enabled automation.')
        pending.unlink()
    finally:
        if pending.exists():
            print(f'Upgrade incomplete. Keep {archive} and {pending}. Compare intent.json with '
                  'server status using the compatible owner. Ordinary reads may restart automation. '
                  'Do not rerun blindly. See docs/install-upgrade.md (source recovery).', file=sys.stderr)


def main():
    require(not any(k in os.environ for k in ('GIT_DIR', 'GIT_PREFIX', 'GIT_EXEC_PATH', 'GIT_REFLOG_ACTION',
                                              'TRK_RUN_ID', 'TRK_DIR'))
            and os.environ.get('TRK_ACTOR', 'human:').startswith('human:') and sys.stdin.isatty(),
            'Run directly from a human terminal, never a Git hook, legacy tracker or managed session.')
    require(sys.argv[1:] in ([], ['--remove-legacy-hook']), 'Usage: ./install.sh [--remove-legacy-hook]')
    retire_hook()
    if sys.argv[1:]:
        return
    os.umask(0o077)
    user = Path(os.environ['HOME'])
    require(user.is_absolute() and os.environ.get('TRK_HOME', 'default'), 'Use an absolute HOME and nonempty TRK_HOME.')
    home = Path(os.environ.get('TRK_HOME', user / '.trk')).resolve()
    os.environ['TRK_HOME'] = str(home)
    cargo = Path(os.environ.get('CARGO_HOME', user / '.cargo')).resolve()
    os.environ['CARGO_HOME'] = str(cargo)
    binary = Path(os.environ.get('CARGO_INSTALL_ROOT', cargo)).resolve() / 'bin' / 'trk'
    pending = binary.with_name('.trk-upgrade-pending')
    print(f'TRK_HOME={home}\nDestination: {binary}', flush=True)
    require(not pending.exists(), f'Unfinished upgrade: see {pending} and docs/install-upgrade.md.')
    require(not binary.is_symlink() and not (binary.parent / '.trk-package').exists(),
            'Use the original channel for linked or packaged executables.')
    require(not user.resolve().is_relative_to(home) and not binary.is_relative_to(home),
            'Keep HOME and the Cargo destination outside the tracker.')
    existing = home.exists() and any(home.iterdir())
    if existing:
        require(all((home / name).is_file() and not (home / name).is_symlink()
                    for name in ('home-version', 'config.toml', 'trk.db')),
                'Partial or legacy home. Preserve it for offline recovery or import.')
        require(binary.is_file() and os.access(binary, os.X_OK), OWNER)
    else:
        require(not binary.exists(), 'Existing binary but empty tracker. Check TRK_HOME before replacing anything.')
    binary.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=binary.parent, prefix='.trk-stage.') as stage:
        subprocess.run(['cargo', 'install', '--locked', '--path', 'crates/trk-cli', '--root', stage],
                       cwd=ROOT, check=True, env=cargo_install_env(stage))
        candidate = Path(stage) / 'bin/trk'
        version = subprocess.check_output([candidate, '--version'], text=True).strip()
        print(f'Candidate: {version}', flush=True)
        if existing:
            upgrade(binary, candidate, home, pending, version)
        else:
            os.link(candidate, binary)
            verify_version(binary, version)
            print('Next: run `trk install` once to initialize the tracker, then `trk whoami --json`.')
    print(f'Installed {version} at {binary}')
    if shutil.which('trk') != str(binary):
        print(f'Warning: put {binary.parent} first on PATH and check command -v trk.', file=sys.stderr)


if __name__ == '__main__':
    try:
        main()
    except (OSError, RuntimeError, subprocess.CalledProcessError, KeyError, TypeError, ValueError,
            EOFError, KeyboardInterrupt) as error:
        sys.exit(f'Installation stopped: {error}')
