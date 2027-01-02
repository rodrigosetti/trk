"""Exercise the attended installer with private Git, Cargo and tracker homes."""

from contextlib import closing, redirect_stdout
import fcntl
import hashlib
import io
import json
import os
from pathlib import Path
import select
import shutil
import sqlite3
import subprocess
import sys
import tarfile
import tempfile
import time
import unittest
from contextlib import redirect_stderr
from unittest.mock import patch

import install_source as installer


RUN = subprocess.run
REAL_BINARY = os.environ.get('TRK_TEST_BINARY')
REAL_PREVIOUS = os.environ.get('TRK_TEST_PREVIOUS')
REAL_MIGRATION = REAL_BINARY and REAL_PREVIOUS
MIGRATION_BUILDS = 'set TRK_TEST_BINARY and TRK_TEST_PREVIOUS to disposable SQLite 32 and 30 builds'
LOCAL = 'build'
REPO = 'repo:projects:build'
DISABLED = 'repo:projects:other'

# Exact retired #ekpnp hook, installed only in independent Git fixtures.
LEGACY = '''#!/bin/sh
# Reinstall trk whenever main advances by a merge in the primary checkout
# (trk check landings, manual merges, pulls). Hooks are shared by every
# worktree, so issue worktrees and other branches are skipped.
# A failed install never fails the merge: git ignores this hook's exit status.
# TRK_HOOK_DRY=1 prints what would run instead of installing.

[ \"$(git rev-parse --absolute-git-dir)\" = \"$(git rev-parse --path-format=absolute --git-common-dir)\" ] || exit 0
[ \"$(git branch --show-current)\" = main ] || exit 0

root=$(git rev-parse --show-toplevel) || exit 0
[ -x \"$root/install.sh\" ] || exit 0

if [ -n \"$TRK_HOOK_DRY\" ]; then
  echo \"post-merge: would run $root/install.sh\"
  exit 0
fi

# Git exports these to hooks; they must not leak into the build.
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_PREFIX

echo \"post-merge: main advanced, reinstalling trk\"
\"$root/install.sh\" || echo \"post-merge: install.sh failed; run ./install.sh by hand\" >&2
exit 0
'''


class SourceInstall(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(dir=Path.cwd())
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.addCleanup(os.umask, os.umask(0o077))
        self.home = self.root / 'user home'
        self.tracker = self.home / 'private tracker'
        self.cargo = self.home / 'cargo'
        self.binary = self.cargo / 'bin/trk'
        self.binary.parent.mkdir(parents=True)
        self.pending = self.binary.with_name('.trk-upgrade-pending')
        self.repo = self.root / 'checkout'
        self.repo.mkdir()
        self.hook = self.repo / '.git/hooks/post-merge'
        self.tools = self.home / 'tools'
        self.tools.mkdir()
        self.env = dict(HOME=str(self.home), TRK_HOME=os.path.relpath(self.tracker),
                        CARGO_HOME=os.path.relpath(self.cargo), TMPDIR=str(self.root),
                        PATH=f'{self.tools}:{self.binary.parent}:/usr/bin:/bin',
                        GIT_CONFIG_NOSYSTEM='1', GIT_CEILING_DIRECTORIES=str(self.root))
        (self.tools / 'python3').symlink_to(sys.executable)
        self.env_patch = patch.dict(os.environ, self.env, clear=True)
        self.env_patch.start()
        self.addCleanup(self.env_patch.stop)
        self.git('init', '-q', '-b', 'main')
        self.tool(self.tools / 'cargo', '''
[ "$1 $2 $3 $4 $5" = "install --locked --path crates/trk-cli --root" ]
[ "$6" != "$CARGO_HOME" ]
case ":$PATH:" in
    *":$6/bin:"*) ;;
    *) echo "warning: be sure to add $6/bin to your PATH" >&2 ;;
esac
echo "Installing trk" >&2
echo "warning: unrelated Cargo warning" >&2
mkdir -p "$6/bin"
cp "$HOME/candidate" "$6/bin/trk"
''')
        self.tool(self.home / 'candidate', 'echo trk new')
        self.server = True
        self.queue = True
        self.auto_resume = True
        self.activity = dict(claimed=0, sessions=0, worker_attempts=0, queue_locked=False, queue_active=False)
        self.workers = {LOCAL: True, REPO: True, DISABLED: False}
        self.sessions = []
        self.attempts = []
        self.running = []
        self.commands = []
        self.failure = None
        self.database = 'current'
        self.blockers = []
        self.storage = 31
        self.snapshot = True
        self.changes = []
        self.diagnostics = []
        self.risks = []
        self.output = io.StringIO()
        self.error_bytes = io.BytesIO()
        self.errors = io.TextIOWrapper(self.error_bytes, encoding='utf-8', write_through=True)
        self.addCleanup(self.errors.close)
        self.cargo_output = self.root / 'cargo-output'

    def git(self, *args):
        subprocess.run(['git', '-C', self.repo, *args], check=True)

    def tool(self, path, body):
        path.write_text('#!/bin/sh\nset -eu\n' + body + '\n')
        path.chmod(0o755)

    def existing(self):
        self.tool(self.binary, 'echo trk old')
        self.tracker.mkdir()
        for name in ['home-version', 'trk.db', 'config.toml', 'worktree contents']:
            (self.tracker / name).write_text('original')

    def run_command(self, argv, **kwargs):
        # Keep real file replacement, backup and version invocations;
        # model only the service protocol. Never issue a real lifecycle action.
        if argv[0] == 'cargo':
            with self.cargo_output.open('w') as output:
                return RUN(argv, stderr=output, **kwargs)
        if Path(argv[0]).name != 'trk' or '--json' not in argv:
            return RUN(argv, **kwargs)
        self.assertEqual(os.environ['TRK_HOME'], str(self.tracker))
        binary = Path(argv[0])
        owner = 'old' if 'trk old' in binary.read_text() else 'new'
        args = [str(arg) for arg in argv[1:-1]]
        command = f"{owner} {' '.join(args)}"
        self.commands.append(command)
        if command == self.failure:
            return subprocess.CompletedProcess(argv, 4, b'{"ok":false,"error":"incompatible"}\n')
        data = self.response(args, owner)
        return subprocess.CompletedProcess(argv, 0, json.dumps(dict(ok=True, data=data)).encode())

    def response(self, args, owner):
        op = ' '.join(args[:2])
        if op == 'server status':
            live = self.server and (owner == 'old' or self.auto_resume)
            status = ('running' if live else 'down') if self.queue else 'stopped'
            return dict(running=self.server, socket=str(self.tracker / 'server/api.sock'),
                        storage=self.storage, protocol=3, binary=owner, installation='1',
                        automation=dict(queue=dict(enabled=self.queue, status=status),
                                        workers_enabled=sum(self.workers.values())))
        if not self.server:
            self.assertIn(args[0], ('server', 'backup', 'upgrade', 'install'),
                          'ordinary reads can restart automation')
        if op == 'queue status':
            live = self.queue and self.server
            status = ('running' if live else 'down') if self.queue else 'stopped'
            watcher = dict(pid=101, host='test', busy=False) if live else None
            return dict(enabled=self.queue, status=status, runner=watcher, supervisor=watcher)
        if op == 'worker list':
            workers = []
            for name, enabled in self.workers.items():
                if ('--repo' in args and name == LOCAL) or ('--repo' not in args and name == DISABLED):
                    continue
                workers.append(dict(name=name, worker=name, configured=True, enabled=enabled,
                                    status='running' if enabled else 'disabled', selection=dict(error=None),
                                    occupied=len(self.attempts), attempts=self.attempts))
            return dict(workers=workers)
        if args[0] == 'whoami':
            return dict(home=str(self.tracker), db=str(self.tracker / 'trk.db'), actor='human:test',
                        version=owner, issues={}, queue_running=None, skill='custom', default_type='change')
        if op == 'sessions':
            return self.sessions
        if op == 'queue schedule':
            return dict(running=self.running)
        if op == 'server stop':
            self.server = False
            return dict(running=False)
        if args[0] == 'backup':
            self.assertFalse(self.server)
            shutil.copyfile(self.tracker / 'trk.db', args[1])
            return {}
        if op == 'upgrade':
            self.assertFalse(self.server)
            for name in ('server', 'tailscale'):
                fd = os.open(self.tracker / name, os.O_RDONLY)
                try:
                    with self.assertRaises(BlockingIOError):
                        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                finally:
                    os.close(fd)
            status = 'current' if owner == 'old' else self.database
            target = self.storage if owner == 'old' else 31
            return dict(home=str(self.tracker), read_only=True,
                        database=dict(status=status, current_version=self.storage, target_version=target,
                                      minimum_supported_version=30, pending_migrations=target - self.storage,
                                      admission_error=None, backup_required=status == 'pending',
                                      backup_directory=str(self.tracker / 'backups')),
                        activity=None if status == 'pending' else self.activity, offline_blockers=self.blockers,
                        resources=dict(status='available'), apply=dict(supported=True),
                        semantic_migration=dict(status='review_required',
                            candidate=dict(diagnostics=self.diagnostics, config_toml='original', input=None, mappings=[]),
                            default_type=dict(old='change', new='change'),
                            default_type_without_repository=dict(old='research', new='research'),
                            identities=dict(artifact_sha256='reviewed', files={}, issues_sha256='issues'),
                            types=[dict(old=dict(status='available'), new=dict(status='available'),
                                        changes=self.changes, risks=self.risks)]))
        if op == 'install':
            self.assertFalse(self.server)
            if self.database == 'pending':
                if self.snapshot:
                    backups = self.tracker / 'backups'
                    backups.mkdir(exist_ok=True)
                    shutil.copyfile(self.tracker / 'trk.db', backups / f'trk.db.migration-{1:020}-{2:016x}.db')
                self.migrate(self.tracker / 'trk.db')
                self.database = 'current'
                self.storage = 31
            return dict(home=str(self.tracker), db=str(self.tracker / 'trk.db'), db_created=False,
                        warnings=[], skill=dict(state='custom'))
        if op == 'server start':
            self.server = True
        else:
            self.fail(f'unexpected {args}')
        return {}

    def migrate(self, path):
        with closing(sqlite3.connect(path)) as db:
            db.execute('PRAGMA user_version=31')

    def install(self, *options, answers=('upgrade', 'restart')):
        with patch.object(installer, 'ROOT', self.repo), patch.object(sys, 'argv', ['install.sh', *options]), \
                patch.object(sys.stdin, 'isatty', return_value=True), patch('builtins.input', side_effect=answers), \
                patch.object(subprocess, 'run', self.run_command), redirect_stdout(self.output), \
                redirect_stderr(self.errors):
            installer.main()

    def assert_cargo_path_advice_suppressed(self):
        output = self.cargo_output.read_text()
        self.assertNotIn('be sure to add', output)
        self.assertIn('Installing trk', output)
        self.assertIn('warning: unrelated Cargo warning', output)
        self.assertEqual(os.environ['PATH'], self.env['PATH'])

    def test_new_binary_does_not_initialize_a_tracker(self):
        os.environ['CARGO_INSTALL_ROOT'] = str(self.root / 'bin root')
        self.install()
        self.assertTrue((self.root / 'bin root/bin/trk').is_file())
        self.assertFalse(self.tracker.exists())
        self.assertIn('trk install', self.output.getvalue())
        self.assert_cargo_path_advice_suppressed()
        self.assertIn(f'Warning: put {self.root / "bin root/bin"} first on PATH'.encode(),
                      self.error_bytes.getvalue())

    def test_cargo_failure_preserves_diagnostic_and_does_not_install(self):
        self.tool(self.tools / 'cargo', 'echo "error: build failed" >&2; exit 42')
        with self.assertRaises(subprocess.CalledProcessError) as failure:
            self.install()
        self.assertEqual(failure.exception.returncode, 42)
        self.assertIn('error: build failed', self.cargo_output.read_text())
        self.assertFalse(self.binary.exists())

    def test_cutover_order_backup_and_exact_restoration(self):
        self.existing()
        worktree = self.tracker / 'worktrees/project/issue'
        worktree.parent.mkdir(parents=True)
        (self.repo / 'tracked').write_text('committed')
        self.git('add', 'tracked')
        self.git('-c', 'user.name=Test', '-c', 'user.email=test@example.org', 'commit', '-qm', 'init')
        self.git('worktree', 'add', '-q', str(worktree))
        (worktree / 'tracked').write_text('uncommitted')
        build = worktree / 'target/output'
        build.parent.mkdir()
        build.write_text('build output')
        kept = ['worktree contents', 'worktrees-old/data', 'sessions/private tracker/worktrees/data']
        for name in kept:
            path = self.tracker / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(name)

        # Entering this directory during backup would fail for an unprivileged installer.
        blocked = build.parent / 'unreadable'
        blocked.mkdir(mode=0)
        try:
            self.install()
        finally:
            blocked.chmod(0o700)
        archive, = self.home.glob('trk-before-upgrade.*')
        self.assertIn(f'leaving {self.tracker / "worktrees"} in place (not backed up)',
                      self.output.getvalue())
        before = json.loads((archive / 'intent.json').read_text())
        self.assertTrue(before['running'])
        self.assertEqual(before['automation']['workers_enabled'], 2)
        self.assertIn('trk old', (archive / 'trk').read_text())
        self.assertIn('trk new', self.binary.read_text())
        self.assertFalse(self.pending.exists())
        artifacts = ['trk', 'intent.json', 'tracker.sqlite', 'home.tar.gz']
        self.assertEqual((archive / 'SHA256SUMS').read_text().splitlines(),
                         [f'{hashlib.sha256((archive / name).read_bytes()).hexdigest()}  {name}'
                          for name in artifacts])
        database = (archive / 'tracker.sqlite').read_bytes()
        self.assertEqual(database, (self.tracker / 'trk.db').read_bytes())
        tar_path = archive / 'home.tar.gz'
        with tarfile.open(tar_path) as tar:
            names = [Path(name).parts for name in tar.getnames()]
            self.assertFalse(any(parts[:2] == (self.tracker.name, 'worktrees') for parts in names))
            for name in ['home-version', 'config.toml', 'trk.db', *kept]:
                self.assertEqual(tar.extractfile(f'{self.tracker.name}/{name}').read(),
                                 (self.tracker / name).read_bytes())
        self.assertEqual((worktree / 'tracked').read_text(), 'uncommitted')
        self.assertEqual(build.read_text(), 'build output')

        # Rehearse offline source rollback without overlaying the current home.
        preserved = self.tracker.with_suffix('.after-upgrade')
        self.tracker.rename(preserved)
        RUN(['tar', '-xzf', tar_path, '-C', self.tracker.parent], check=True)
        (preserved / 'worktrees').rename(self.tracker / 'worktrees')
        self.assertEqual((self.tracker / 'trk.db').read_bytes(), database)
        self.assertEqual((worktree / 'tracked').read_text(), 'uncommitted')
        self.assertEqual(build.read_text(), 'build output')
        status = subprocess.check_output(['git', '-C', worktree, 'status', '--porcelain'], text=True)
        self.assertEqual(status.splitlines(), [' M tracked', '?? target/'])
        expected = ['old worker list', 'old server stop', 'new upgrade', 'new install', 'new server start',
                    'new worker list']
        self.assertEqual(self.commands.count('new server start'), 1)
        indices = [self.commands.index(command) for command in expected]
        self.assertEqual(indices, sorted(indices))
        self.assertEqual(self.workers, {LOCAL: True, REPO: True, DISABLED: False})

    def test_stopped_and_disabled_stay_off(self):
        self.existing()
        self.queue = self.server = False
        self.workers = dict.fromkeys(self.workers, False)
        self.install(answers=['upgrade'])
        self.assertFalse((self.tracker / 'worktrees').exists())
        archive, = self.home.glob('trk-before-upgrade.*')
        with tarfile.open(archive / 'home.tar.gz') as tar:
            self.assertEqual(tar.extractfile(f'{self.tracker.name}/config.toml').read(), b'original')
        self.assertFalse(any(' start' in c or ' stop' in c for c in self.commands))

    def test_stopped_server_with_enabled_work_stays_offline(self):
        self.existing()
        self.server = False
        self.install()
        self.assert_cargo_path_advice_suppressed()
        self.assertNotIn(b'first on PATH', self.error_bytes.getvalue())
        self.assertFalse(self.server)
        self.assertTrue(self.queue and self.workers[REPO])
        self.assertFalse(any(' start' in c or ' stop' in c for c in self.commands))

    def test_stopped_home_with_uncertain_launch_is_not_replaced(self):
        self.existing()
        self.server = False
        self.activity['worker_attempts'] = 1
        with self.assertRaisesRegex(RuntimeError, 'uncertain'):
            self.install()
        self.assertIn('trk old', self.binary.read_text())
        self.assertFalse(self.server)

    def test_restart_keeps_disabled_automation_off(self):
        self.existing()
        self.queue = False
        self.workers = dict.fromkeys(self.workers, False)
        self.install()
        self.assertTrue(self.server)
        self.assertFalse(self.queue or any(self.workers.values()))

    def test_no_auto_resume_is_not_repaired_by_installer(self):
        self.existing()
        self.auto_resume = False
        with patch.object(installer, 'time') as clock:
            clock.monotonic.side_effect = [0, 6]
            with self.assertRaisesRegex(RuntimeError, 'did not resume'):
                self.install()
        self.assertTrue(self.server and self.queue)
        self.check_pending()

    def test_managed_legacy_and_git_environments_refused(self):
        for key in ['TRK_RUN_ID', 'TRK_DIR', 'TRK_ACTOR', 'GIT_PREFIX']:
            with patch.dict(os.environ, {key: 'agent:fixture'}), self.assertRaisesRegex(RuntimeError, 'human terminal'):
                self.install()
        self.assertFalse(self.binary.exists())

    def test_build_and_ownership_failures_do_not_stop_anything(self):
        self.existing()
        self.failure = 'old server status'
        with self.assertRaisesRegex(RuntimeError, 'exited 4'):
            self.install()
        (self.home / 'candidate').unlink()
        with self.assertRaises(subprocess.CalledProcessError):
            self.install()
        self.assertEqual(self.commands, ['old server status'])
        self.assertIn('trk old', self.binary.read_text())
        self.binary.unlink()
        with self.assertRaisesRegex(RuntimeError, 'matching old executable'):
            self.install()
        (self.tracker / 'home-version').unlink()
        with self.assertRaisesRegex(RuntimeError, 'Partial'):
            self.install()

    def test_active_and_uncertain_work_prevents_cutover(self):
        self.existing()
        for attribute, value in [('sessions', ['waiting']), ('attempts', ['launching']),
                                 ('running', {'issue': 'a'}), ('running', [{'issue_id': 'a'}])]:
            with patch.object(self, attribute, value), self.assertRaisesRegex(RuntimeError, 'uncertain'):
                self.install()
        self.assertFalse(any(' stop' in c for c in self.commands))

    def test_stop_error_preserves_owner_and_recovery_intent(self):
        self.existing()
        self.failure = 'old server stop'
        with self.assertRaisesRegex(RuntimeError, 'exited 4'):
            self.install()
        self.assertIn('trk old', self.binary.read_text())
        self.assertNotIn('new upgrade', self.commands)
        self.check_pending()

    def check_pending(self):
        archive = Path(self.pending.read_text())
        before = json.loads((archive / 'intent.json').read_text())
        self.assertTrue(before['automation']['queue']['enabled'])
        self.assertEqual(before['automation']['workers_enabled'], 2)
        with self.assertRaisesRegex(RuntimeError, 'Unfinished'):
            self.install()

    def test_unsupported_database_and_semantic_changes_need_manual_review(self):
        self.existing()
        for field, value in [('database', 'blocked'), ('database', 'newer'), ('database', 'unsupported'),
                             ('diagnostics', ['bad config']), ('changes', ['new plan'])]:
            with self.subTest(field=field, value=value), patch.object(self, field, value):
                with self.assertRaisesRegex(RuntimeError, 'no migration'):
                    self.install()
                self.assertIn('trk old', self.binary.read_text())
                self.check_pending()
                self.pending.unlink()

    def pending_storage(self):
        self.existing()
        self.database = 'pending'
        self.storage = 30
        path = self.tracker / 'trk.db'
        path.unlink()
        with closing(sqlite3.connect(path)) as db:
            db.executescript("PRAGMA user_version=30; CREATE TABLE history(title); INSERT INTO history VALUES('keep');")

    def test_pending_without_proven_drain_never_publishes(self):
        self.pending_storage()
        self.server = False
        for blockers in (None, ['live claim'], ['queue lock'], ['pending delivery'], ['active worker attempt']):
            self.blockers = blockers
            with self.assertRaisesRegex(RuntimeError, 'Offline blockers'):
                self.install()
        self.assertIn('trk old', self.binary.read_text())
        self.assertFalse(self.server)

    def test_cancel_then_retry_preserves_stopped_state_and_evidence(self):
        self.pending_storage()
        with self.assertRaisesRegex(RuntimeError, 'Cancelled'):
            self.install(answers=['no'])
        old = Path(self.pending.read_text())
        evidence = {p: p.read_bytes() for p in old.iterdir()}
        self.install(answers=['upgrade'])
        self.assertFalse(self.server)
        self.assertFalse(self.pending.exists())
        self.assertEqual(evidence, {p: p.read_bytes() for p in old.iterdir()})
        new, = set(self.home.glob('trk-before-upgrade.*')) - {old}
        self.assertEqual((new / 'previous-pending').read_text(), str(old))
        self.assertTrue((new / 'after.json').exists())
        self.assertTrue(self.queue and self.workers[REPO])

    def test_status_creates_sidecars_before_migration_verification(self):
        self.pending_storage()
        response = self.response
        wal = self.tracker / 'trk.db-wal'
        shm = self.tracker / 'trk.db-shm'

        def status_with_sidecars(args, owner):
            if args == ['server', 'status'] and owner == 'new' and not self.server:
                # Model the first stopped status initializing an empty WAL
                # and its index, without changing any committed data.
                wal.touch(exist_ok=False)
                shm.write_bytes(bytes(32768))
            return response(args, owner)

        with patch.object(self, 'response', side_effect=status_with_sidecars):
            self.install()
        self.assertTrue(wal.exists() and shm.exists())
        self.assertTrue(self.server)
        self.assertFalse(self.pending.exists())

    def test_unsafe_migration_sidecar_is_rejected_before_status(self):
        self.pending_storage()
        migrate = self.migrate
        unrelated = self.root / 'unrelated'
        unrelated.write_bytes(b'keep')

        def migrate_with_unsafe_shm(path):
            migrate(path)
            os.link(unrelated, path.with_name(path.name + '-shm'))

        with patch.object(self, 'migrate', side_effect=migrate_with_unsafe_shm), \
                self.assertRaisesRegex(RuntimeError, 'unsafe SQLite file .*trk.db-shm'):
            self.install(answers=['upgrade'])
        self.assertNotIn('new server status', self.commands)
        self.assertFalse(self.server)
        self.assertEqual(unrelated.read_bytes(), b'keep')
        self.check_pending()

    def test_missing_automatic_snapshot_prevents_restart(self):
        self.pending_storage()
        self.snapshot = False
        with self.assertRaisesRegex(RuntimeError, 'automatic migration backup'):
            self.install()
        self.assertFalse(self.server)
        self.check_pending()

    def wal_migration(self, divergent=False):
        self.pending_storage()
        source_files = {}

        def migrate(path):
            # Capture the stopped main/WAL pair without letting the final
            # SQLite close checkpoint it. Keep the WAL index out of the pair.
            staged = self.root / path.name
            shutil.copyfile(path, staged)
            with closing(sqlite3.connect(staged)) as db:
                db.executescript("""
                    PRAGMA journal_mode=WAL;
                    PRAGMA wal_autocheckpoint=0;
                    PRAGMA journal_size_limit=-1;
                    UPDATE history SET title=hex(zeroblob(65536));
                    UPDATE history SET title='keep';
                """)
                self.assertEqual(db.execute('PRAGMA wal_checkpoint(RESTART)').fetchone()[0], 0)
                wal = staged.with_name(staged.name + '-wal')
                size = wal.stat().st_size
                db.executescript("""
                    BEGIN;
                    PRAGMA user_version=31;
                    CREATE TABLE queue_execution(id);
                    COMMIT;
                """)
                if divergent:
                    db.executescript("UPDATE history SET title='WAL only';")
                self.assertEqual(db.execute('PRAGMA user_version').fetchone(), (31,))
                self.assertEqual(db.execute('SELECT title FROM history').fetchone(),
                                 ('WAL only' if divergent else 'keep',))
                self.assertEqual(wal.stat().st_size, size)  # A previous WAL cycle's stale tail remains.
                for suffix in ('', '-wal'):
                    copied = path.with_name(path.name + suffix)
                    shutil.copyfile(staged.with_name(staged.name + suffix), copied)
                with closing(sqlite3.connect(path.as_uri() + '?immutable=1', uri=True)) as main:
                    self.assertEqual(main.execute('PRAGMA user_version').fetchone(), (30,))
                    self.assertEqual(main.execute('SELECT title FROM history').fetchone(), ('keep',))
                source_files.update(self.sqlite_files())

        mock = patch.object(self, 'migrate', side_effect=migrate)
        mock.start()
        self.addCleanup(mock.stop)
        return source_files

    def sqlite_files(self):
        return {p.name: (p.read_bytes(), p.stat().st_mtime_ns, p.stat().st_ctime_ns)
                for p in self.tracker.glob('trk.db*')}

    def test_committed_wal_with_stale_tail_verified_before_restart(self):
        source_files = self.wal_migration()

        def answer(prompt):
            if prompt.startswith('Type upgrade'):
                return 'upgrade'
            self.assertIn('Verified automatic pre-migration backup', self.output.getvalue())
            self.assertEqual(self.sqlite_files(), source_files)
            self.assertFalse(self.server)
            return 'restart'

        self.install(answers=answer)
        self.assertTrue(self.server)
        self.assertIn('new server start', self.commands)
        self.assertFalse(self.pending.exists())
        self.assertEqual(self.sqlite_files(), source_files)

    def test_wal_only_row_mismatch_preserves_published_evidence(self):
        source_files = self.wal_migration(divergent=True)
        with self.assertRaisesRegex(RuntimeError, 'inconsistent automatic migration backup or data'):
            self.install(answers=['upgrade'])
        self.assertEqual(self.sqlite_files(), source_files)
        self.assertFalse(self.server)
        self.assertNotIn('new server start', self.commands)
        archive = Path(self.pending.read_text())
        self.assertIn('trk new', self.binary.read_text())
        self.assertIn('trk old', (archive / 'trk').read_text())
        self.assertTrue({'publishing', 'install.json', 'after.json', 'tracker.sqlite',
                         'home.tar.gz', 'review.json', 'intent.json'} <= {p.name for p in archive.iterdir()})
        self.assertEqual(len(installer.snapshots(self.tracker)), 1)
        self.check_pending()

    def test_wal_changed_while_waiting_for_restart_consent(self):
        self.wal_migration()

        def answer(prompt):
            if prompt.startswith('Type upgrade'):
                return 'upgrade'
            with closing(sqlite3.connect(self.tracker / 'trk.db')) as db:
                db.executescript("UPDATE history SET title='changed after verification';")
            return 'restart'

        with self.assertRaisesRegex(RuntimeError, 'SQLite files changed'):
            self.install(answers=answer)
        self.assertFalse(self.server)
        self.assertNotIn('new server start', self.commands)
        self.check_pending()

    def migration_fixture(self):
        self.pending_storage()
        archive = self.root / 'recovery'
        archive.mkdir()
        self.server = False
        self.response(['backup', str(archive / 'tracker.sqlite')], 'old')
        self.response(['install'], 'new')
        return archive

    def test_migration_rejects_disagreeing_backup(self):
        archive = self.migration_fixture()
        automatic, = installer.snapshots(self.tracker)
        with closing(sqlite3.connect(automatic)) as db:
            db.executescript("UPDATE history SET title='different automatic backup';")
        with self.assertRaisesRegex(RuntimeError, 'inconsistent automatic migration backup or data'):
            installer.verify_migration(self.tracker, archive, set(), dict(current_version=30, target_version=31))

    def test_migration_rejects_unsafe_sidecars_and_rollback_journal(self):
        archive = self.migration_fixture()
        path = self.tracker / 'trk.db'
        plan = dict(current_version=30, target_version=31)
        for suffix in ('-wal', '-shm', '-journal'):
            sidecar = path.with_name(path.name + suffix)
            with self.subTest(suffix=suffix):
                sidecar.symlink_to(self.root / 'missing')
                with self.assertRaisesRegex(RuntimeError, 'unsafe SQLite file'):
                    installer.verify_migration(self.tracker, archive, set(), plan)
                sidecar.unlink()
        wal = path.with_name(path.name + '-wal')
        os.link(path, wal)
        with self.assertRaisesRegex(RuntimeError, 'unsafe SQLite file'):
            installer.verify_migration(self.tracker, archive, set(), plan)
        wal.unlink()

        # Give SQLite a valid rollback header without depending on when a
        # particular build spills or syncs its page cache before process exit.
        RUN([sys.executable, '-c', """
import os, sqlite3, sys
db = sqlite3.connect(sys.argv[1])
db.executescript('''
    PRAGMA synchronous=OFF;
    BEGIN;
    UPDATE history SET title='uncommitted';
''')
os._exit(0)
""", path], check=True)
        journal = path.with_name(path.name + '-journal')
        before = journal.read_bytes()
        self.assertEqual(before[:8], bytes.fromhex('d9d505f920a163d7'))
        with self.assertRaisesRegex(RuntimeError, 'Nonempty SQLite rollback journal'):
            installer.verify_migration(self.tracker, archive, set(), plan)
        self.assertEqual(journal.read_bytes(), before)

    def test_migration_rejects_snapshot_changed_during_copy(self):
        archive = self.migration_fixture()
        copyfileobj = shutil.copyfileobj

        def change_after_copy(reader, writer):
            copyfileobj(reader, writer)
            if Path(writer.name).name == 'trk.db':
                # The copied pages still verify; the set is no longer the
                # source's because a sidecar appeared during the copy.
                (self.tracker / 'trk.db-wal').touch()

        with patch.object(shutil, 'copyfileobj', side_effect=change_after_copy), \
                self.assertRaisesRegex(RuntimeError, 'SQLite files changed'):
            installer.verify_migration(self.tracker, archive, set(), dict(current_version=30, target_version=31))

    def test_concurrent_installer_and_changed_config_refused(self):
        self.pending_storage()
        with installer.exclusive(self.binary.parent), self.assertRaisesRegex(RuntimeError, 'Another installer'):
            self.install()
        self.assertTrue(self.server)

        def change(prompt):
            (self.tracker / 'config.toml').write_text('changed')
            return 'upgrade'
        with self.assertRaisesRegex(RuntimeError, 'inputs changed'):
            self.install(answers=change)
        self.assertFalse(self.server)
        self.check_pending()
        self.assertIn('trk old', self.binary.read_text())

    def test_ambiguous_marker_never_stops_owner(self):
        self.pending_storage()
        with self.assertRaisesRegex(RuntimeError, 'Cancelled'):
            self.install(answers=['no'])
        old = Path(self.pending.read_text())
        self.server = True
        for name in ('install.json', 'publishing'):
            (old / name).touch()
            self.check_pending()
            (old / name).unlink()
        (old / 'trk').write_text('mismatched')
        self.check_pending()
        self.assertTrue(self.server)

    def test_declining_restart_retains_published_evidence(self):
        self.existing()
        with self.assertRaisesRegex(RuntimeError, 'left stopped'):
            self.install(answers=['upgrade', 'no'])
        self.assertFalse(self.server)
        self.check_pending()

    def test_authority_risk_never_auto_accepted(self):
        self.existing()
        self.risks = ['authority changed']
        with self.assertRaisesRegex(RuntimeError, 'no migration'):
            self.install()
        self.assertNotIn('new install', self.commands)

    def test_post_publish_failure_leaves_automation_paused(self):
        self.existing()
        self.failure = 'new install'
        with self.assertRaisesRegex(RuntimeError, 'exited 4'):
            self.install()
        self.assertFalse(self.server)
        self.assertTrue(self.queue and self.workers[REPO])
        self.check_pending()

    def test_partial_restart_keeps_both_binaries_and_original_intent(self):
        self.existing()
        self.failure = 'new server start'
        with self.assertRaisesRegex(RuntimeError, 'exited 4'):
            self.install()
        self.assertIn('trk new', self.binary.read_text())
        self.assertIn('trk old', (Path(self.pending.read_text()) / 'trk').read_text())
        self.assertFalse(self.server)
        self.assertTrue(self.queue and self.workers[LOCAL] and self.workers[REPO])
        self.check_pending()

    def test_hook_exact_match_only_in_shared_git_dir(self):
        self.git('-c', 'user.name=Test', '-c', 'user.email=test@example.org', 'commit', '-qm', 'init', '--allow-empty')
        linked = self.root / 'linked'
        self.git('worktree', 'add', '-q', str(linked))
        self.repo = linked
        self.tool(self.hook, './install.sh')
        disabled = self.hook.with_suffix('.disabled')
        disabled.write_text(LEGACY)
        self.install('--remove-legacy-hook')
        self.assertTrue(self.hook.exists())
        self.hook.unlink()
        self.hook.symlink_to(disabled)
        self.install('--remove-legacy-hook')
        self.assertTrue(self.hook.is_symlink())
        self.hook.unlink()
        self.hook.write_text(LEGACY)
        self.assertEqual(hashlib.sha256(self.hook.read_bytes()).hexdigest(), installer.LEGACY_HOOK)
        self.install('--remove-legacy-hook')
        self.assertFalse(self.hook.exists())
        self.assertEqual(disabled.read_text(), LEGACY)
        self.assertFalse(self.binary.exists())

    def test_git_hook_cannot_upgrade(self):
        self.copy_installer()
        self.git('-c', 'user.name=Test', '-c', 'user.email=test@example.org', 'commit', '-qm', 'init', '--allow-empty')
        self.hook.write_text(LEGACY)
        self.hook.chmod(0o755)
        result = RUN(['git', 'hook', 'run', 'post-merge'], cwd=self.repo, capture_output=True, check=True)
        self.assertIn(b'human terminal', result.stderr)
        self.assertTrue(self.hook.exists())
        self.assertFalse(self.binary.exists())

    def copy_installer(self):
        (self.repo / 'scripts').mkdir()
        shutil.copy2(installer.ROOT / 'install.sh', self.repo)
        shutil.copy2(installer.__file__, self.repo / 'scripts')

    def real_interrupted_upgrade(self):
        self.copy_installer()
        shutil.copy2(REAL_PREVIOUS, self.binary)
        shutil.copy2(REAL_BINARY, self.home / 'candidate')
        os.environ['TRK_HOME'] = str(self.tracker)
        os.environ['CARGO_HOME'] = str(self.cargo)
        self.git('config', '--global', 'user.email', 'fixture@example.org')

        def old(*args):
            return installer.cli(self.binary, *args)

        old('install')
        self.addCleanup(old, 'server', 'stop')
        issue = old('create', 'preserve me', '--type', 'research', '--field', 'question=what?',
                    '--field', 'scope=fixture')['id']
        old('server', 'start')
        before = old('server', 'status')
        self.assertTrue(before['running'])
        self.assertEqual(before['storage'], 30)
        old('server', 'stop')

        # Recreate the previous installer's exact boundary: complete backup,
        # pending preview without activity or inventory, no install receipt.
        archive = self.home / 'trk-before-upgrade.interrupted'
        archive.mkdir(mode=0o700)
        shutil.copy2(self.binary, archive / 'trk')
        (archive / 'intent.json').write_text(json.dumps(before))
        self.pending.write_text(str(archive))
        with installer.offline(self.tracker):
            installer.backup(self.binary, self.tracker, archive)
            report = archive / 'review.json'
            preview = installer.cli(self.home / 'candidate', 'upgrade', save=report)
            self.assertIsNone(preview['activity'])
            self.assertEqual(preview['database']['status'], 'pending')
            legacy = json.loads(report.read_bytes())
            del legacy['data']['offline_blockers']
            report.write_text(json.dumps(legacy))
        old('note', issue, 'after first backup')
        old('server', 'start')
        return issue, archive, before

    def consent_at_restart(self, before_restart):
        master, slave = os.openpty()
        self.addCleanup(os.close, master)
        self.addCleanup(os.close, slave)
        with subprocess.Popen([self.repo / 'install.sh'], cwd=self.repo, stdin=slave,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as child:
            deadline = time.monotonic() + 120
            output = bytearray()
            try:
                os.write(master, b'upgrade\n')
                while b'Type restart to start the server: ' not in output:
                    ready, _, _ = select.select([child.stdout], [], [], max(0, deadline - time.monotonic()))
                    self.assertTrue(ready, output.decode(errors='replace'))
                    chunk = os.read(child.stdout.fileno(), 65536)
                    self.assertTrue(chunk, output.decode(errors='replace'))
                    output.extend(chunk)
                self.assertIn(b'Verified automatic pre-migration backup:', output)
                before_restart()
                os.write(master, b'restart\n')
                rest, _ = child.communicate(timeout=max(0, deadline - time.monotonic()))
                return child.returncode, (output + rest).decode(errors='replace')
            finally:
                if child.returncode is None:
                    child.kill()

    @unittest.skipUnless(REAL_MIGRATION, MIGRATION_BUILDS)
    def test_real_interrupted_30_to_32_upgrade(self):
        issue, archive, before = self.real_interrupted_upgrade()
        evidence = {p: installer.digest(p) for p in archive.iterdir()}
        config = (self.tracker / 'config.toml').read_bytes()
        work = self.tracker / 'worktrees/keep'
        work.parent.mkdir(exist_ok=True)
        work.write_text('uncommitted')

        def stopped():
            # Calling server status here would open SQLite and could itself
            # mutate the sidecars whose stability the installer is checking.
            self.assertFalse((self.tracker / 'server/api.sock').exists())
            self.assertTrue(self.pending.exists())

        code, output = self.consent_at_restart(stopped)
        self.assertEqual(code, 0, output)
        state = installer.cli(self.binary, 'server', 'status')
        self.assertTrue(state['running'])
        self.assertEqual(state['storage'], 32)
        installer.verify_intent(state, before)
        self.assertEqual(installer.cli(self.binary, 'show', issue)['title'], 'preserve me')
        self.assertIn('after first backup', json.dumps(installer.cli(self.binary, 'show', issue, '--with', 'notes')))
        self.assertFalse(self.pending.exists())
        self.assertEqual(config, (self.tracker / 'config.toml').read_bytes())
        self.assertEqual(work.read_text(), 'uncommitted')
        self.assertEqual(evidence, {p: installer.digest(p) for p in archive.iterdir()})
        fresh, = set(self.home.glob('trk-before-upgrade.*')) - {archive}
        self.assertNotEqual(installer.digest(fresh / 'tracker.sqlite'), evidence[archive / 'tracker.sqlite'])
        self.assertEqual(json.loads((fresh / 'review.json').read_bytes())['data']['offline_blockers'], [])
        self.assertEqual(json.loads((fresh / 'after.json').read_bytes())['data']['database']['status'], 'current')
        automatic, = installer.snapshots(self.tracker)
        for backup in (fresh / 'tracker.sqlite', automatic):
            with closing(sqlite3.connect(backup)) as db:
                self.assertEqual(db.execute('PRAGMA user_version').fetchone(), (30,))
                self.assertEqual(db.execute('SELECT title FROM issue').fetchone(), ('preserve me',))
        installer.cli(self.binary, 'server', 'stop')
        self.assertEqual(installer.cli(archive / 'trk', 'upgrade')['database']['status'], 'newer')

    @unittest.skipUnless(REAL_MIGRATION, MIGRATION_BUILDS)
    def test_real_interrupted_30_to_32_upgrade_refuses_post_review_drift(self):
        _, archive, before = self.real_interrupted_upgrade()
        evidence = {p: installer.digest(p) for p in archive.iterdir()}

        def change_backup():
            automatic, = installer.snapshots(self.tracker)
            # A genuine committed change to a verified image, invisible to
            # the live tracker's repeated semantic review.
            with closing(sqlite3.connect(automatic)) as db:
                db.executescript("UPDATE issue SET title='changed after verification';")

        code, output = self.consent_at_restart(change_backup)
        self.assertEqual(code, 1, output)
        self.assertIn('SQLite files changed during migration verification', output)
        state = installer.cli(self.binary, 'server', 'status')
        self.assertFalse(state['running'])
        self.assertEqual(state['storage'], 32)
        installer.verify_intent(state, before)
        self.assertEqual(evidence, {p: installer.digest(p) for p in archive.iterdir()})
        fresh = Path(self.pending.read_text())
        self.assertEqual((fresh / 'previous-pending').read_text(), str(archive))
        self.assertEqual((fresh / 'SHA256SUMS').read_text(), installer.checksums(fresh))
        self.assertTrue(all((fresh / name).is_file() for name in ('publishing', 'install.json', 'after.json')))
        automatic, = installer.snapshots(self.tracker)
        with closing(sqlite3.connect(automatic)) as db:
            self.assertEqual(db.execute('SELECT title FROM issue').fetchone(), ('changed after verification',))

    @unittest.skipUnless(os.environ.get('TRK_TEST_BINARY'), 'set TRK_TEST_BINARY to a disposable build')
    def test_real_stopped_and_running_homes_with_custom_guidance(self):
        self.copy_installer()
        shutil.copyfile(REAL_BINARY, self.home / 'candidate')
        os.environ['TRK_HOME'] = str(self.tracker)
        os.environ['CARGO_HOME'] = str(self.cargo)
        self.git('config', '--global', 'user.email', 'fixture@example.org')
        master, slave = os.openpty()
        self.addCleanup(os.close, master)
        self.addCleanup(os.close, slave)

        def attended():
            # CI upgrades an unstripped debug binary. Backup and repeated digest/review
            # checks can take 30s just to reach replacement, before install and restart.
            RUN([self.repo / 'install.sh'], cwd=self.repo, stdin=slave, check=True, timeout=120)

        attended()
        RUN([self.binary, 'install', '--json'], cwd=self.repo, check=True, stdout=subprocess.DEVNULL)
        config = (self.tracker / 'config.toml').read_bytes()
        skill = self.home / '.agents/skills/trk/SKILL.md'
        skill.write_text('custom')

        def upgrade(running):
            before = set(self.home.glob('trk-before-upgrade.*'))
            os.write(master, b'upgrade\nrestart\n' if running else b'upgrade\n')
            attended()
            archive, = set(self.home.glob('trk-before-upgrade.*')) - before
            self.assertEqual(json.loads((archive / 'intent.json').read_bytes())['running'], running)
            self.assertEqual((archive / 'SHA256SUMS').read_text(), installer.checksums(archive))
            self.assertEqual(config, (self.tracker / 'config.toml').read_bytes())
            self.assertEqual(skill.read_text(), 'custom')
            self.assertFalse(self.pending.exists())

        upgrade(running=False)

        def server(action):
            result = RUN([self.binary, 'server', action, '--json'], cwd=self.repo,
                         stdout=subprocess.PIPE, check=True, timeout=15)
            return json.loads(result.stdout)['data']

        self.assertFalse(server('status')['running'])
        self.addCleanup(server, 'stop')
        server('start')
        upgrade(running=True)
        state = server('status')
        self.assertTrue(state['running'])
        self.assertFalse(state['automation']['queue']['enabled'])
        self.assertEqual(state['automation']['workers_enabled'], 0)
