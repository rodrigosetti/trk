#!/usr/bin/env python3
"""Process-level Rex rev31 fixture: real bootstrap, bounded replay, lost replies."""
import fcntl
import json
import os
from pathlib import Path
import subprocess
import sys
import time
import uuid

root = Path(os.environ['TRK_TEST_REX'])
mode = (root / 'mode').read_text() if (root / 'mode').exists() else ''
args = sys.argv[1:]

def emit(value):
    print(json.dumps(value))

def mutate(fn):
    with (root / 'lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        state = json.loads((root / 'state').read_text()) if (root / 'state').exists() else {'calls': [], 'sessions': [], 'windows': []}
        result = fn(state)
        (root / 'state').write_text(json.dumps(state))
        return result

def ident(kind):
    return kind + ':' + str(uuid.uuid4())

def bootstrap(window):
    options = window['payload']['layout']['block']['options']
    environment = os.environ.copy()
    for key, value in options['env'].items():
        if value is None or value is False:
            environment.pop(key, None)
        else:
            environment[key] = str(value)
    environment['REX_BLOCK'] = window['block_id']
    if mode == 'wrong-cwd':
        cwd = root
    else:
        cwd = options['cwd']
    with (root / 'bootstrap.log').open('ab') as output:
        child = subprocess.Popen(options['command'], cwd=cwd, env=environment,
                                 stdin=subprocess.DEVNULL, stdout=output, stderr=output,
                                 start_new_session=True)
    mutate(lambda state: state.setdefault('pids', []).append(child.pid))
    # Wait for this bootstrap, not another concurrent run's execution marker.
    child.wait(timeout=3)
    return child

if args[:1] == ['fixture-replay']:
    state = json.loads((root / 'state').read_text())
    prior = state['windows'][0]
    if args[1] == 'inside':
        # Same principal/key inside the server replay interval creates nothing.
        emit(prior['reply'])
    elif args[1] == 'same':
        bootstrap(prior).wait(timeout=3)
        emit(prior['reply'])
    else:
        # The cache expired: same intent can create a new block, but trk fences it.
        window = dict(prior, block_id=ident('block'))
        bootstrap(window).wait(timeout=3)
        emit({'block_ids': [window['block_id']], 'window_id': ident('window'), 'revision': 2})
    sys.exit(0)

mutate(lambda state: state['calls'].append(args))
assert '--server' in args and '--autostart=false' in args, args
endpoint = args[args.index('--server') + 1]
assert endpoint == 'unix:///fixture/rex.sock', endpoint
if 'whoami' in args:
    if mode == 'unavailable':
        sys.stderr.write('selected Rex endpoint unavailable\n')
        sys.exit(1)
    restarted = mode == 'server-restart' and sum('whoami' in call for call in json.loads((root / 'state').read_text())['calls']) > 1
    emit({'api_revision': 30 if mode == 'old-api' else 31,
          'endpoint': 'unix:///wrong.sock' if mode == 'wrong-server' else endpoint,
          'host_id': '11111111-1111-4111-8111-111111111111',
          'instance_id': '33333333-3333-4333-8333-333333333333' if restarted else '22222222-2222-4222-8222-222222222222',
          'principal': {'kind': 'peer', 'transport': 'unix', 'uid': os.getuid()}})
elif 'describe' in args:
    method = args[args.index('describe') + 1]
    properties = {key: {'type': kind} for key, kind in [
        ('idempotency_key', 'string'), ('focus', ['null', 'boolean']),
        ('session_id', 'string'), ('layout', ['null', 'object']),
        ('label', 'string'), ('initial_windows', ['null', 'array'])]}
    if mode == 'missing-capability':
        del properties['focus']
    emit({'name': method, 'invoke': {'method': method}, 'input_schema': {'properties': properties},
          'output_schema': {'required': ['window_id', 'block_ids', 'session_id'],
              'properties': {'session_id': {'type': 'string'},
              'window_id': {'type': ['string', 'null']},
              'block_ids': {'type': ['null', 'array'], 'items': {'type': ['string', 'null']}}}}})
elif 'block_creator.list' in args:
    emit({'creators': [{'host_id': '11111111-1111-4111-8111-111111111111', 'flavors': [{
        'flavor': 'com.superlogical.terminal.shell',
        'options_schema': {'properties': {
            'command': {'type': ['null', 'array'], 'items': {'type': 'string'}},
            'cwd': {'type': 'string'}, 'env': {'type': 'object'}, 'shell': {'type': 'string'}}}}]}]})
elif 'call' in args:
    method = args[args.index('call') + 1]
    raw = args[args.index('call') + 2]
    payload = json.load(sys.stdin) if raw == '-' else json.loads(raw)
    if method == 'session.create':
        session = ident('session')
        mutate(lambda state: state['sessions'].append({'id': session, 'payload': payload}))
        if mode == 'lost-session':
            sys.stderr.write('successful session creation reply dropped\n')
            sys.exit(1)
        time.sleep(.04)
        emit({'session_id': session})
    elif method == 'session.new_window':
        assert payload['focus'] is False
        options = payload['layout']['block']['options']
        assert options['shell'] == 'none'
        command = options['command']
        assert command[:5] == ['env', '-u', 'TRK_RUN_ID', '-u', 'TRK_AUTHORITY_GENERATION']
        assert command[5] == 'TRK_RUN_ID=' + options['env']['TRK_RUN_ID']
        assert command[7:9] == ['session', 'supervise']
        assert 'TRK_AUTHORITY_GENERATION' not in options['env']
        assert payload['idempotency_key'] == options['env']['TRK_RUN_ID']
        block = ident('block')
        reply = {'window_id': ident('window'), 'block_ids': [block], 'revision': 1}
        window = {'block_id': block, 'reply': reply, 'payload': payload}
        mutate(lambda state: state['windows'].append(window))
        if mode == 'reordered-reply':
            bootstrap(dict(window, block_id=ident('block')))
        elif mode not in ['before-registration', 'lost-before-registration', 'after-registration']:
            bootstrap(window)
        if mode in ['lost-reply', 'lost-before-registration']:
            sys.stderr.write('successful window creation reply dropped\n')
            sys.exit(1)
        emit(reply)
    else:
        raise AssertionError(method)
else:
    raise AssertionError(args)
