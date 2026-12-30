#!/usr/bin/env python3
"""Process-level Rex rev31 fixture: native harness bootstrap and lost replies."""
import fcntl
import json
import os
from pathlib import Path
import subprocess
import sys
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
        # Dashboard and test readers do not take the writer lock.
        pending = root / 'state.python.tmp'
        pending.write_text(json.dumps(state))
        pending.replace(root / 'state')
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
    cwd = options['cwd']
    command = options['command']
    if mode == 'delayed-registration':
        command = [sys.executable, '-c',
                   'import os, sys, time; time.sleep(.5); os.execvpe(sys.argv[1], sys.argv[1:], os.environ)',
                   *command]
    with (root / 'bootstrap.log').open('ab') as output:
        child = subprocess.Popen(command, cwd=cwd, env=environment,
                                 stdin=subprocess.DEVNULL, stdout=output, stderr=output,
                                 start_new_session=True)
    mutate(lambda state: state.setdefault('pids', []).append(child.pid))
    # Native interactive harnesses remain alive under the supervisor.
    # Waiting for exit here would turn a successful launch into a Rex timeout.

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
          'instance_id': '33333333-3333-4333-8333-333333333333' if restarted or mode == 'wrong-instance' else '22222222-2222-4222-8222-222222222222',
          'principal': {'kind': 'peer', 'transport': 'unix', 'uid': os.getuid()}})
elif 'describe' in args:
    method = args[args.index('describe') + 1]
    properties = {key: {'type': kind} for key, kind in [
        ('idempotency_key', 'string'), ('focus', ['null', 'boolean']),
        ('session_id', 'string'), ('layout', ['null', 'object']),
        ('label', 'string'), ('initial_windows', ['null', 'array'])]}
    if mode != 'unsupported-window-label':
        properties['window_label'] = {'type': ['null', 'string'], 'maxLength': 128}
    if mode == 'invalid-window-label':
        properties['window_label'] = {'type': 'integer'}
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
elif 'session.select' in args:
    if mode in ('remote-control-disabled', 'no-client') or (mode == 'multiple-clients' and '--client' not in args):
        sys.stderr.write({
            'remote-control-disabled': 'Remote Control is disabled; enable it in Rex settings\n',
            'no-client': 'no connected Rex app; open Rex.app\n',
            'multiple-clients': 'multiple Rex apps; select one with --client\n',
        }[mode])
        sys.exit(1)
    session = next(arg.split('=', 1)[1] for arg in args if arg.startswith('session_id='))
    window = next(arg.split('=', 1)[1] for arg in args if arg.startswith('window_id='))
    state = json.loads((root / 'state').read_text())
    assert any(block['session_id'] == session and block['window_id'] == window
               and block['block_id'] == state['focused_block'] for block in state['blocks'])
    mutate(lambda state: state.update(selected_session=session, selected_window=window))
    client = args[args.index('--client') + 1] if '--client' in args else 'sole-app'
    mutate(lambda state: state.setdefault('client_selections', {}).update({
        client: {'session': session, 'window': window, 'block': state['focused_block']}}))
    emit(None)
elif 'size' in args:
    block = args[args.index('--block') + 1]
    state = json.loads((root / 'state').read_text())
    assert block == state.get('caller_block'), block
    emit(state.get('caller_size', {'owner': None, 'desired': []}))
elif 'program_status' in args:
    block = args[args.index('--block') + 1]
    state = json.loads((root / 'state').read_text())
    target = next(item for item in state['blocks'] if item['block_id'] == block)
    if state.get('unsupported_program_status'):
        sys.exit(1)
    emit(target.get('program_status', {'records': []}))
elif 'send-key' in args:
    operation = 'send-key'
    session = args[args.index('-s') + 1]
    block = args[args.index('-b') + 1]
    state = json.loads((root / 'state').read_text())
    assert any(item['block_id'] == block and item['session_id'] == session
               for item in state['blocks']), (session, block)
    assert args[-1] == 'enter', args
    event = {'operation': operation, 'session_id': session, 'block_id': block,
             'key': 'enter'}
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
    if method == 'client.list':
        state = json.loads((root / 'state').read_text())
        clients = state.get('clients', [
            {'client_id': 'sole-app', 'info': {'kind': 'app'}}])
        if mode == 'multiple-clients' and 'clients' not in state:
            clients = [{'client_id': name, 'info': {'kind': 'app', 'label': name}}
                       for name in ['desktop', 'phone']]
        emit({'clients': clients})
    elif method == 'session.list':
        assert payload == {}
        state = json.loads((root / 'state').read_text())
        sessions = [{'session_id': entry['session_id'], 'label': entry['label']}
                    for entry in state.get('session_targets', [])]
        sessions.extend({'session_id': entry['id'], 'label': entry['payload']['label']}
                        for entry in state['sessions'])
        emit({'sessions': sessions or None})
    elif method == 'session.create':
        assert set(payload) == {'label', 'idempotency_key'}, payload
        def create_session(state):
            for session in state['sessions']:
                if session['payload']['idempotency_key'] == payload['idempotency_key']:
                    return session['id']
            session_id = ident('session')
            state['sessions'].append({'id': session_id, 'payload': payload})
            return session_id
        session_id = mutate(create_session)
        if mode == 'lost-session-reply':
            sys.stderr.write('successful empty session creation reply dropped\n')
            sys.exit(1)
        emit({'session_id': session_id, 'initial_windows': None})
    elif method == 'block.event':
        assert set(payload) == {'session_id', 'block_id', 'event'}, payload
        event = payload['event']
        assert event['type'] == 'paste', event
        assert set(event['payload']) == {'text'}, event
        state = json.loads((root / 'state').read_text())
        assert any(item['block_id'] == payload['block_id']
                   and item['session_id'] == payload['session_id']
                   for item in state['blocks']), payload
        mutate(lambda state: state.setdefault('terminal_inputs', []).append({
            'operation': 'paste', 'session_id': payload['session_id'],
            'block_id': payload['block_id'], 'text': event['payload']['text']}))
        if mode == 'lost-paste':
            sys.stderr.write('terminal paste accepted but reply dropped\n')
            sys.exit(1)
        emit({})
    elif method == 'session.new_window':
        state = json.loads((root / 'state').read_text())
        sessions = [target['session_id'] for target in state.get('session_targets', [])]
        sessions.extend(session['id'] for session in state['sessions'])
        assert payload['session_id'] in sessions, payload
        if mode == 'missing-target':
            sys.stderr.write('session not found\n')
            sys.exit(1)
        assert payload['focus'] is False
        if mode in ('unsupported-window-label', 'invalid-window-label'):
            assert 'window_label' not in payload, payload
        elif 'window_label' in payload:
            assert isinstance(payload['window_label'], str)
            assert len(payload['window_label']) <= 128
        options = payload['layout']['block']['options']
        assert options['shell'] == 'none'
        command = options['command']
        assert command[:9] == ['env', '-u', 'TRK_RUN_ID', '-u', 'TRK_AUTHORITY_GENERATION',
                               '-u', '_TRK_SERVER_CONTINUATION', '-u', '_TRK_SERVER_STOP_ANCESTRY']
        start = 10 if command[9].startswith('_TRK_SERVER_STOP_ANCESTRY=') else 9
        assert command[start] == 'TRK_RUN_ID=' + options['env']['TRK_RUN_ID']
        assert command[start+2:start+4] == ['session', 'supervise']
        assert 'TRK_AUTHORITY_GENERATION' not in options['env']
        assert '_TRK_SERVER_CONTINUATION' not in options['env']
        assert '_TRK_SERVER_STOP_ANCESTRY' not in options['env']
        assert payload['idempotency_key'] == options['env']['TRK_RUN_ID']
        block = ident('block')
        reply = {'window_id': ident('window'), 'block_ids': [block], 'revision': 1}
        window = {'block_id': block, 'reply': reply, 'payload': payload,
                  'label': payload.get('window_label', '')}
        def create_window(state):
            state['windows'].append(window)
            state['blocks'].append({'kind': 'block', 'block_id': block,
                                    'session_id': payload['session_id'],
                                    'window_id': reply['window_id'],
                                    'label': payload.get('label', '')})
        mutate(create_window)
        if mode != 'lost-before-registration':
            bootstrap(window)
        if mode in ['lost-reply', 'lost-before-registration']:
            sys.stderr.write('successful window creation reply dropped\n')
            sys.exit(1)
        emit(reply)
    elif method == 'target.resolve':
        if mode == 'missing-resolve-rpc':
            sys.stderr.write('target.resolve RPC unavailable\n')
            sys.exit(1)
        # Full stable identity is global: never scope by a caller or display name.
        assert set(payload) == {'kinds', 'queries'}, payload
        assert payload['kinds'] in (['block'], ['session']), payload
        assert len(payload['queries']) == 1, payload
        kind = payload['kinds'][0]
        query = payload['queries'][0]
        prefix = kind + ':'
        assert query.startswith(prefix) and str(uuid.UUID(query[len(prefix):])) == query[len(prefix):], query
        if mode == 'malformed-resolve':
            emit({'results': None})
        elif mode == 'ambiguous-resolve':
            emit({'results': [{'query': query, 'status': 'ambiguous', 'candidates': []}]})
        elif mode == 'duplicate-resolve':
            emit({'results': [{'query': query, 'status': 'resolved',
                               'target': {'kind': kind, 'session_id': query}}] * 2})
        else:
            state = json.loads((root / 'state').read_text())
            if kind == 'session':
                matches = [target for target in state.get('session_targets', [])
                           if target['session_id'] == query]
                matches.extend({'kind': 'session', 'session_id': session['id'],
                                'label': session['payload'].get('label', '')}
                               for session in state['sessions'] if session['id'] == query)
            else:
                matches = [block for block in state['blocks'] if block['block_id'] == query]
                caller = state.get('caller_target')
                if caller and caller['block_id'] == query:
                    matches.append(caller)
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
                elif mode == 'missing-window':
                    target.pop('window_id')
                elif mode == 'invalid-session':
                    target['session_id'] = 'session:cccccccc'
                elif mode == 'wrong-session':
                    target['session_id'] = ident('session')
                elif mode == 'invalid-window':
                    target['window_id'] = 'window:dddddddd'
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
