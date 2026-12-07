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
        state = json.loads((root / 'state').read_text()) if (root / 'state').exists() else {'calls': [], 'sessions': [], 'windows': [], 'blocks': [], 'requests': [], 'closed_blocks': []}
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
    # Production supervisors remain alive to own the Node host and restore it.
    # Waiting for exit here would turn a successful launch into a Rex timeout.
    return child

if args[:1] == ['fixture-replay']:
    state = json.loads((root / 'state').read_text())
    prior = state['windows'][0]
    if args[1] == 'inside':
        # Same principal/key inside the server replay interval creates nothing.
        emit(prior['reply'])
    elif args[1] == 'same':
        bootstrap(prior)
        emit(prior['reply'])
    else:
        # The cache expired: same intent can create a new block, but trk fences it.
        window = dict(prior, block_id=ident('block'))
        bootstrap(window)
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
    if mode == 'malformed-whoami':
        emit({'api_revision': 31})
        sys.exit(0)
    restarted = mode == 'server-restart' and sum('whoami' in call for call in json.loads((root / 'state').read_text())['calls']) > 1
    emit({'api_revision': 30 if mode == 'old-api' else 31,
          'endpoint': 'unix:///wrong.sock' if mode == 'wrong-server' else endpoint,
          'host_id': '99999999-9999-4999-8999-999999999999' if mode == 'wrong-host' else '11111111-1111-4111-8111-111111111111',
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
elif 'focus' in args:
    block = args[args.index('focus') + 1]
    assert any(item['block_id'] == block for item in json.loads((root / 'state').read_text())['blocks']), block
    mutate(lambda state: state.update(focused_block=block))
    emit({'block_id': block})
elif 'send' in args or 'send-key' in args:
    operation = 'send-key' if 'send-key' in args else 'send'
    session = args[args.index('-s') + 1]
    block = args[args.index('-b') + 1]
    state = json.loads((root / 'state').read_text())
    assert any(item['block_id'] == block and item['session_id'] == session
               for item in state['blocks']), (session, block)
    event = {'operation': operation, 'session_id': session, 'block_id': block}
    if operation == 'send':
        assert args[args.index('-b') + 2] == '--', args
        assert len(args[args.index('--') + 1:]) == 1, args
        event['text'] = args[args.index('--') + 1]
    else:
        assert args[-1] == 'enter', args
        event['key'] = 'enter'
    mutate(lambda state: state.setdefault('terminal_inputs', []).append(event))
    if mode == 'lost-' + operation:
        sys.stderr.write('terminal input accepted but reply dropped\n')
        sys.exit(1)
    # These are ordinary CLI operations, not JSON-RPC response envelopes.
    sys.stdout.write('sent\n')
elif 'call' in args:
    method = args[args.index('call') + 1]
    raw = args[args.index('call') + 2]
    payload = json.load(sys.stdin) if raw == '-' else json.loads(raw)
    mutate(lambda state: state['requests'].append({'method': method, 'payload': payload}))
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
        def create_window(state):
            state['windows'].append(window)
            state['blocks'].append({'kind': 'block', 'block_id': block,
                                    'session_id': payload['session_id'],
                                    'window_id': reply['window_id'],
                                    'label': payload.get('label', '')})
        mutate(create_window)
        if mode == 'reordered-reply':
            bootstrap(dict(window, block_id=ident('block')))
        elif mode not in ['before-registration', 'lost-before-registration', 'after-registration']:
            bootstrap(window)
        if mode in ['lost-reply', 'lost-before-registration']:
            sys.stderr.write('successful window creation reply dropped\n')
            sys.exit(1)
        emit(reply)
    elif method == 'target.resolve':
        if mode == 'missing-resolve-rpc':
            sys.stderr.write('target.resolve RPC unavailable\n')
            sys.exit(1)
        # Full block identity is global: never scope by an old session or context.
        assert set(payload) == {'kinds', 'queries'}, payload
        assert payload['kinds'] == ['block'], payload
        assert len(payload['queries']) == 1, payload
        query = payload['queries'][0]
        assert query.startswith('block:') and str(uuid.UUID(query[6:])) == query[6:], query
        if mode == 'malformed-resolve':
            emit({'results': None})
        elif mode == 'ambiguous-resolve':
            emit({'results': [{'query': query, 'status': 'ambiguous', 'candidates': []}]})
        else:
            state = json.loads((root / 'state').read_text())
            matches = [block for block in state['blocks'] if block['block_id'] == query]
            if not matches:
                emit({'results': [{'query': query, 'status': 'not_found'}]})
            else:
                assert len(matches) == 1
                target = dict(matches[0])
                if mode == 'wrong-kind':
                    target['kind'] = 'window'
                elif mode == 'wrong-block':
                    target['block_id'] = ident('block')
                elif mode == 'missing-session':
                    target.pop('session_id')
                emit({'results': [{'query': 'different' if mode == 'wrong-query' else query,
                                   'status': 'resolved', 'target': target}]})
    elif method == 'block.close':
        assert set(payload) == {'session_id', 'block_id'}, payload
        def close_block(state):
            matches = [block for block in state['blocks']
                       if block['block_id'] == payload['block_id']
                       and block['session_id'] == payload['session_id']]
            assert len(matches) == 1, payload
            state['blocks'].remove(matches[0])
            state['closed_blocks'].append(payload)
        mutate(close_block)
        emit({'block_id': payload['block_id'], 'revision': 2})
    else:
        raise AssertionError(method)
else:
    raise AssertionError(args)
