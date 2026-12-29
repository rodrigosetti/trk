"""Attended source install. Never run the candidate against a live old owner."""

from contextlib import ExitStack, closing, contextmanager
import fcntl
import hashlib
from itertools import zip_longest
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import stat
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
RECOVERY = ('Unfinished upgrade: keep the marker, binaries and recovery directories. '
            'Inspect intent.json, review.json, storage and the compatible server status; '
            'see docs/install-upgrade.md (source recovery).')
INCOMPATIBLE = ('Incomplete or incompatible upgrade. Follow docs/install-upgrade.md; '
                'no migration accepted.')
CHANGED = 'Reviewed inputs changed; keep the old binary and review again.'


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
def exclusive(path):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            raise RuntimeError(f'Another installer owns {path}. {RECOVERY}') from error
        yield
    finally:
        os.close(fd)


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
    hashes = checksums(archive)
    (archive / 'SHA256SUMS').write_text(hashes)
    print(hashes)
    return hashes


def checksums(archive):
    return ''.join(f'{digest(archive / name)}  {name}\n'
                   for name in ('trk', 'intent.json', 'tracker.sqlite', 'home.tar.gz'))


def validate(preview, home):
    db = preview['database']
    pending = db['status'] == 'pending'
    semantic = preview['semantic_migration']
    config = semantic['candidate']
    require(preview['read_only'] is True and preview['home'] == str(home)
            and preview['apply']['supported'] is True and db['admission_error'] is None
            and db['backup_required'] is pending
            and db['current_version'] >= db['minimum_supported_version']
            and ((pending and db['current_version'] < db['target_version']
                  and db['pending_migrations'] == db['target_version'] - db['current_version']
                  and db['backup_directory'] == str(home / 'backups'))
                 or (db['status'] == 'current' and db['current_version'] == db['target_version']
                     and db['pending_migrations'] == 0))
            and preview['resources']['status'] == 'available'
            and semantic['status'] == 'review_required' and config['diagnostics'] == []
            and config['input'] is None and config['mappings'] == []
            and isinstance(config['config_toml'], str)
            and config['config_toml'].encode() == (home / 'config.toml').read_bytes()
            and all(semantic[key]['old'] == semantic[key]['new']
                    for key in ('default_type', 'default_type_without_repository'))
            and all(t['old']['status'] == t['new']['status'] == 'available'
                    and t['changes'] == [] and t['risks'] == [] for t in semantic['types']),
            INCOMPATIBLE)


def previous_attempt(pending, home, binary):
    # Older installers stopped unconditionally on a pending database. A
    # current-schema legacy review, or missing install.json alone, proves nothing.
    if not os.path.lexists(pending):
        return None
    try:
        require(pending.is_file() and not pending.is_symlink(), RECOVERY)
        archive = Path(pending.read_text())
        require(archive.parent == Path(os.environ['HOME']) and archive.name.startswith('trk-before-upgrade.')
                and not archive.is_symlink() and archive.is_dir() and not archive.stat().st_mode & 0o077
                and all(p.is_file() and not p.is_symlink() for p in archive.iterdir())
                and not any((archive / name).exists() for name in ('publishing', 'install.json', 'after.json'))
                and checksums(archive) == (archive / 'SHA256SUMS').read_text()
                and digest(binary) == digest(archive / 'trk'), RECOVERY)
        saved = json.loads((archive / 'intent.json').read_bytes())
        envelope = json.loads((archive / 'review.json').read_bytes())
        preview = envelope['data']
        validate(preview, home)
        seal = archive / 'review.sha256'
        require(envelope['ok'] is True and saved['socket'] == str(home / 'server/api.sock')
                and isinstance(saved['running'], bool)
                and saved['storage'] == preview['database']['current_version']
                and (seal.read_text() == digest(archive / 'review.json') if seal.exists()
                     else preview['database']['status'] == 'pending' and preview['activity'] is None),
                RECOVERY)
        print(f'Pre-replacement evidence: {archive}. Keeping it; taking a fresh backup and review.')
        return archive, saved
    except (OSError, RuntimeError, KeyError, TypeError, ValueError) as error:
        raise RuntimeError(f'{RECOVERY} See {pending}.') from error


def review(candidate, home, save=None):
    preview = cli(candidate, 'upgrade', save=save)
    validate(preview, home)
    # Pending storage has no scheduler projection. The independent inventory
    # reads the unmigrated snapshot (also when the old CLI predates activity).
    blockers = preview.get('offline_blockers')
    require(blockers == [], f'Offline blockers: {blockers}. {DRAIN}')
    activity = preview['activity']
    if activity is not None or preview['database']['status'] == 'current':
        require(activity is not None and activity['claimed'] == activity['sessions']
                == activity['worker_attempts'] == 0 and activity['queue_locked'] is False
                and activity['queue_active'] is False, DRAIN)
    return preview


def snapshots(home):
    directory = home / 'backups'
    require(not directory.is_symlink(), 'Refusing linked migration backup directory.')
    return {p for p in directory.glob('trk.db.migration-*.db')
            if re.fullmatch(r'trk\.db\.migration-[0-9]{20}-[0-9a-f]{16}\.db', p.name)}


def sqlite_files(path):
    return {suffix: path.with_name(path.name + suffix) for suffix in ('', '-wal', '-shm', '-journal')}


def snapshot_stamp(path):
    try:
        info = path.lstat()
    except FileNotFoundError:
        return None
    require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1,
            f'Refusing unsafe SQLite file {path}; keep the server stopped.')
    return file_stamp(info)


def file_stamp(info):
    # Reading can change atime. Writes, truncation and replacement must not
    # pass even if the file has the same size and restored mtime.
    return (info.st_dev, info.st_ino, info.st_mode, info.st_nlink, info.st_size,
            info.st_mtime_ns, info.st_ctime_ns)


def require_no_rollback_journal(path, journal):
    require(journal is None or journal[4] == 0,
            f'Nonempty SQLite rollback journal for {path}; keep the server stopped.')


def preflight_migration_source(path):
    stamps = {suffix: snapshot_stamp(file) for suffix, file in sqlite_files(path).items()}
    require(stamps[''] is not None, f'Missing SQLite file {path}; keep the server stopped.')
    require_no_rollback_journal(path, stamps['-journal'])


def copy_snapshot_file(source, target, expected, message):
    fd = os.open(source, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, 'rb') as reader:
        require(file_stamp(os.fstat(reader.fileno())) == expected, message)
        with target.open('xb') as writer:
            shutil.copyfileobj(reader, writer)


def verify_migration(home, archive, previous, plan):
    added = snapshots(home) - previous
    message = 'Missing or inconsistent automatic migration backup or data. Keep the server stopped.'
    require(len(added) == 1, message)
    automatic = added.pop()
    # VACUUM INTO can change page layout and implicit rowids. Compare stored
    # values in table scan order, including history and per-worker settings.
    databases = (archive / 'tracker.sqlite', automatic, home / 'trk.db')
    files = {path: sqlite_files(path) for path in databases}
    changed = 'SQLite files changed during migration verification. Keep the server stopped.'

    # The caller fences the server. Check the complete set across the copy to
    # reject changes by stray SQLite clients, including new or removed sidecars.
    def stamps():
        require(snapshots(home) == previous | {automatic}, changed)
        return {path: snapshot_stamp(path) for companions in files.values()
                for path in companions.values()}

    before = stamps()

    def check_unchanged():
        require(stamps() == before, changed)

    with ExitStack() as stack:
        private = Path(stack.enter_context(tempfile.TemporaryDirectory(
            prefix='.verify-migration.', dir=archive)))
        copies = []
        for source, companions in files.items():
            require(before[source] is not None, message)
            require_no_rollback_journal(source, before[companions['-journal']])
            wal = before[companions['-wal']]
            require(source == databases[-1] or wal is None or wal[4] == 0,
                    f'Uncheckpointed backup {source}; keep the server stopped.')
            target = private / source.name
            copy_snapshot_file(source, target, before[source], changed)
            if wal is not None and wal[4]:
                copy_snapshot_file(companions['-wal'], private / (target.name + '-wal'), wal, changed)
            copies.append(target)
        check_unchanged()

        # Never copy the WAL index: SQLite rebuilds it and determines the last
        # valid commit on the private image, ignoring any stale WAL tail.
        manual, snapshot, installed = (
            stack.enter_context(closing(sqlite3.connect(path.as_uri() + '?mode=rw', uri=True)))
            for path in copies)
        for db in (manual, snapshot):
            require(db.execute('PRAGMA user_version').fetchone() == (plan['current_version'],), message)
        require(installed.execute('PRAGMA user_version').fetchone() == (plan['target_version'],), message)
        tables = "SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name"
        require(manual.execute(tables).fetchall() == snapshot.execute(tables).fetchall(), message)
        for name, in manual.execute(tables):
            sql = 'SELECT * FROM "' + name.replace('"', '""') + '" NOT INDEXED'
            require(all(a == b == c for a, b, c in zip_longest(
                manual.execute(sql), snapshot.execute(sql), installed.execute(sql))), message)
        require(installed.execute('PRAGMA integrity_check').fetchall() == [('ok',)]
                and installed.execute('PRAGMA foreign_key_check').fetchone() is None, message)
    check_unchanged()
    print(f'Verified automatic pre-migration backup: {automatic}')
    return check_unchanged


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
    prior = previous_attempt(pending, home, binary)
    original = digest(binary)
    staged = digest(candidate)
    before = status(binary, home)
    if prior:
        _, saved = prior
        require(all(before[key] == saved[key] for key in ('binary', 'protocol', 'storage', 'installation'))
                and (saved['running'] or not before['running']), RECOVERY)
        verify_intent(before, saved)
    if before['running']:
        check_live(binary, home)
    config = digest(home / 'config.toml')
    archive = Path(tempfile.mkdtemp(prefix='trk-before-upgrade.', dir=os.environ['HOME']))
    print(f'Private recovery directory: {archive}', flush=True)
    shutil.copy2(binary, archive / 'trk')
    (archive / 'intent.json').write_text(json.dumps(before, indent=2))
    # Keep an uninterrupted chain to the prior evidence, including on failure.
    if prior:
        (archive / 'previous-pending').write_text(str(prior[0]))
    else:
        with pending.open('x') as marker:
            marker.write(str(archive))
    try:
        if before['running']:
            cli(binary, 'server', 'stop')
        with offline(home):
            stopped = status(binary, home)
            require(not stopped['running'] and stopped['storage'] == before['storage'], OWNER)
            verify_intent(stopped, before)
            # `backup` opens the old writable store. Never let it migrate.
            old = cli(binary, 'upgrade')
            require(old['read_only'] is True and old['home'] == str(home)
                    and old['database']['status'] == 'current'
                    and old['database']['current_version'] == before['storage'], OWNER)
            hashes = backup(binary, home, archive)
            report = archive / 'review.json'
            reviewed = review(candidate, home, report)
            db = reviewed['database']
            require(db['current_version'] == before['storage'], OWNER)
            migrating = db['backup_required']
            previous = snapshots(home) if migrating else None
            report_hash = digest(report)
            (archive / 'review.sha256').write_text(report_hash)
            print(f"Review {report} (SQLite {db['current_version']} -> {db['target_version']}, "
                  "offline blockers, resources, effective plans and authority).")
            require(input('Type upgrade to replace trk and apply the reviewed storage plan: ') == 'upgrade',
                    'Cancelled; old binary retained.')
            require(digest(binary) == original == digest(archive / 'trk') and digest(candidate) == staged
                    and digest(home / 'config.toml') == config and digest(report) == report_hash
                    and checksums(archive) == hashes == (archive / 'SHA256SUMS').read_text()
                    and (not migrating or snapshots(home) == previous)
                    and review(candidate, home) == reviewed, CHANGED)
            require(not pending.is_symlink() and pending.read_text() == str(prior[0] if prior else archive),
                    RECOVERY)
            if prior:
                replacement = candidate.with_name('pending')
                replacement.write_text(str(archive))
                os.replace(replacement, pending)
            (archive / 'publishing').touch(exist_ok=False)
            os.replace(candidate, binary)
            verify_version(binary, version)
            print(f'Replaced {binary}; applying offline install.', flush=True)
            result = cli(binary, 'install', save=archive / 'install.json')
            require(result['home'] == str(home) and result['db'] == str(home / 'trk.db')
                    and result['db_created'] is False and digest(home / 'config.toml') == config,
                    'Unexpected installation change; inspect backup before continuing.')
            for warning in result['warnings']:
                print(warning, file=sys.stderr)
            after = review(binary, home, archive / 'after.json')
            identities = reviewed['semantic_migration']['identities']
            require(after['database']['status'] == 'current'
                    and after['database']['current_version'] == db['target_version']
                    and all(after['semantic_migration']['identities'][key] == identities[key]
                            for key in ('issues_sha256', 'files')), 'Storage, data or configuration changed.')
            # Even stopped status opens SQLite. Reject unsafe files before
            # that read, then stamp the WAL/SHM files it may have created.
            if migrating:
                preflight_migration_source(home / 'trk.db')
            state = status(binary, home)
            require(not state['running'], 'Unexpected server during offline installation.')
            verify_intent(state, before)
            if migrating:
                check_migration_unchanged = verify_migration(home, archive, previous, db)
            print(f"Shared skill: {result['skill']['state']}. Automation: {state['automation']}")
            if before['running']:
                require(input('Enabled work may run immediately. Type restart to start the server: ') == 'restart',
                        'Server left stopped.')
                require(digest(binary) == staged
                        and not pending.is_symlink() and pending.read_text() == str(archive)
                        and review(binary, home) == after,
                        'Installation changed before restart; server left stopped.')
            if migrating:
                check_migration_unchanged()
        if before['running']:
            restart(binary, home, before)
        else:
            print('Server left stopped. Ordinary reads may start enabled automation.')
        require(not pending.is_symlink() and pending.read_text() == str(archive), RECOVERY)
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
        require(not os.path.lexists(pending), RECOVERY)
        require(not binary.exists(), 'Existing binary but empty tracker. Check TRK_HOME before replacing anything.')
    binary.parent.mkdir(parents=True, exist_ok=True)
    with exclusive(binary.parent), tempfile.TemporaryDirectory(dir=binary.parent, prefix='.trk-stage.') as stage:
        subprocess.run(['cargo', 'install', '--locked', '--path', 'crates/trk-cli', '--root', stage],
                       cwd=ROOT, check=True, env=cargo_install_env(stage))
        candidate = Path(stage) / 'bin/trk'
        version = subprocess.check_output([candidate, '--version'], text=True).strip()
        print(f'Candidate: {version}', flush=True)
        if existing:
            # Serialize even two Cargo destinations targeting one tracker.
            # home-version is reserved for trk's shared maintenance lock.
            with exclusive(home / 'config.toml'):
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
            sqlite3.Error, EOFError, KeyboardInterrupt) as error:
        sys.exit(f'Installation stopped: {error}')
