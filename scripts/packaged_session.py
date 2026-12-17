"""Release-only OMP driver and external stdio integration. Never installed by trk."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time


def trk(*args):
    result = subprocess.run(['trk', '--json', *args], check=True, stdout=subprocess.PIPE, timeout=10)
    return json.loads(result.stdout)['data']


def serve(issue):
    # One fixed operation on the inherited assignment, no CLI strings or actor arguments.
    tool = dict(name='record_review', description='Note the assigned change and return its ID',
                inputSchema=dict(type='object', properties={}, additionalProperties=False))
    initialized = False
    for line in sys.stdin:
        request = json.loads(line)
        method = request['method']
        if method == 'notifications/initialized':
            initialized = True
            continue
        reply = dict(jsonrpc='2.0', id=request['id'])
        if method == 'initialize':
            reply['result'] = dict(protocolVersion='2025-06-18', capabilities=dict(tools={}),
                                   serverInfo=dict(name='review', version='1'))
        elif initialized and method == 'tools/list':
            reply['result'] = dict(tools=[tool])
        elif initialized and method == 'tools/call' and request['params'] == dict(name=tool['name'], arguments={}):
            current = trk('show', issue)
            assert current['claim']['run_id'] == os.environ['TRK_RUN_ID']
            trk('note', issue, 'MCP reviewed ' + current['title'])
            reply['result'] = dict(content=[dict(type='text', text=current['id'])])
        else:
            reply['error'] = dict(code=-32601, message='Unsupported operation')
        print(json.dumps(reply), flush=True)


def review(issue):
    plugin = Path(sys.argv[sys.argv.index('--plugin-dir') + 1])
    server = json.loads((plugin / '.mcp.json').read_text())['mcpServers']['review']
    with subprocess.Popen([server['command'], *server['args']], env={**os.environ, **server['env']},
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as child:
        def rpc(method, number=None, **params):
            message = dict(jsonrpc='2.0', method=method, params=params)
            if number is not None:
                message['id'] = number
            print(json.dumps(message), file=child.stdin, flush=True)
            if number is not None:
                reply = json.loads(child.stdout.readline())
                assert reply['jsonrpc'] == '2.0' and reply['id'] == number
                return reply['result']

        version = '2025-06-18'
        hello = rpc('initialize', 1, protocolVersion=version, capabilities={}, clientInfo=dict(name='trial', version='1'))
        assert hello['protocolVersion'] == version and 'tools' in hello['capabilities']
        rpc('notifications/initialized')
        tools = rpc('tools/list', 2)['tools']
        assert [tool['name'] for tool in tools] == ['record_review']
        result = rpc('tools/call', 3, name='record_review', arguments={})
        assert result['content'] == [dict(type='text', text=issue)]
        child.stdin.close()
        assert child.wait(timeout=5) == 0


def session(issue):
    assert not shutil.which('node')
    home = Path(os.environ['HOME'])
    with (home / 'launched').open('a') as starts:
        print(issue, file=starts)
    review(issue)
    if issue == (home / 'first').read_text():
        Path('delivery').write_text(issue)
        subprocess.run(['git', 'add', 'delivery'], check=True)
        subprocess.run(['git', 'commit', '-qm', 'Deliver reviewed change'], check=True)
        trk('wait', issue, '--gate', 'local-merged', '--reason', 'Verify and publish delivery')
    # Waiting must not free the slot just because the trial harness returned.
    deadline = time.monotonic() + 60
    while not (home / 'finish').exists() and time.monotonic() < deadline:
        time.sleep(.05)
    if issue != (home / 'first').read_text():
        trk('release', issue, '-m', 'End isolated rehearsal')
    (home / (issue + '.finished')).touch()


if __name__ == '__main__':
    (serve if sys.argv[1] == 'stdio' else session)(os.environ['TRK_ISSUE'])
