"""Build historical trk clients from local Git objects, never a live installation."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile


REVISIONS = {
    'project': '24086b7b67f8f481d34db4b52e878853892e69bf',  # v0.1.0
    'per-user': '928e9e0c5cdc83a6666a6c4d84258816e85628d1',  # before the read service
    'dashboard': '7ff71944f1ea0c997e5b3b018b107b77f332e0a4',  # first browser default
}
OUTPUT = Path('target/predecessors')


if __name__ == '__main__':
    OUTPUT.mkdir(parents=True, exist_ok=True)
    # Independent clone: no shared worktree registration, hooks or branch changes.
    with tempfile.TemporaryDirectory(dir=OUTPUT.resolve()) as scratch:
        checkout = Path(scratch) / 'source'
        subprocess.run(['git', 'clone', '-q', '--local', '--no-hardlinks', '--no-checkout', '.', checkout],
                       check=True)
        env = dict(os.environ, CARGO_TARGET_DIR=str(OUTPUT.resolve()), CARGO_PROFILE_DEV_DEBUG='0',
                   CARGO_INCREMENTAL='0', TMPDIR=scratch)
        for name, commit in REVISIONS.items():
            subprocess.run(['git', '-c', 'core.hooksPath=/dev/null', 'checkout', '-q', '--detach', commit],
                           cwd=checkout, check=True)
            subprocess.run(['cargo', 'build', '--locked', '-p', 'trk-cli', '--bin', 'trk'],
                           cwd=checkout, env=env, check=True)
            shutil.copy2(OUTPUT / 'debug/trk', OUTPUT / name)
