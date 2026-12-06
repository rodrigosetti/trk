#!/usr/bin/env python3
"""Native OpenAI SSE transport fixture; no SDK, broker, or tracker emulation."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import json
import sys
import threading
import time

root = Path(sys.argv[1])
lock = threading.Lock()
sequence = 0


def publish(name, value):
    temporary = root / (name + '.tmp')
    temporary.write_text(json.dumps(value))
    temporary.replace(root / name)


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        global sequence
        assert self.path == '/v1/chat/completions', self.path
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        assert body['stream'] is True, body
        assert self.headers['Authorization'] == 'Bearer fixture-non-secret'
        with lock:
            sequence += 1
            number = sequence
            publish(f'request-{number}.json', body)
        # The test releases a real remote response, not a local authority hook.
        plan = root / f'response-{number}.json'
        deadline = time.monotonic() + 20
        while not plan.exists():
            if time.monotonic() > deadline:
                self.send_error(504, 'fixture response barrier timed out')
                return
            time.sleep(.005)
        response = json.loads(plan.read_text())
        if 'status' in response:
            self.send_error(response['status'], 'provider fixture failure')
            publish(f'finished-{number}.json', {'status': response['status']})
            return
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Cache-Control', 'no-cache')
        self.end_headers()
        def event(delta, finish=None):
            value = {'id': f'chatcmpl-fixture-{number}', 'object': 'chat.completion.chunk',
                     'created': 1700000000, 'model': body['model'],
                     'choices': [{'index': 0, 'delta': delta, 'finish_reason': finish}]}
            self.wfile.write(('data: ' + json.dumps(value) + '\n\n').encode())
            self.wfile.flush()
        try:
            event({'role': 'assistant'})
            if 'tool' in response:
                event({'tool_calls': [{'index': 0, 'id': f'call_{number}', 'type': 'function',
                       'function': {'name': response['tool'], 'arguments': json.dumps(response['arguments'])}}]})
                event({}, 'tool_calls')
            else:
                event({'content': response.get('text', 'Fixture response complete.')})
                event({}, 'stop')
            self.wfile.write(b'data: [DONE]\n\n')
            self.wfile.flush()
            publish(f'finished-{number}.json', {'delivered': True})
        except (BrokenPipeError, ConnectionResetError):
            # Remote inference may complete even after the host stops listening.
            publish(f'finished-{number}.json', {'delivered': False})


server = ThreadingHTTPServer(('127.0.0.1', 0), Provider)
server.daemon_threads = True
publish('address.json', f'http://127.0.0.1:{server.server_port}/v1')
server.serve_forever()
