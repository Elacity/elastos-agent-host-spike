"""Test-only Runtime stand-in. It owns launch, Unix transport and complete reap.

Production confinement and PID/birth checks are exercised by Runtime's C probe.
Provider tests use this fixture solely to exercise ensure/release protocol and
run settlement. Each fixture retains its process until TestRootRegistry cleanup.
"""
import ctypes
import http.client
import http.server
import json
import os
import signal
import socket
import socketserver
import subprocess
import sys
import threading
import time

engine, model, broker_path = sys.argv[1:]
engine_socket = broker_path + '.engine'
alias = 'fixture-runtime-alias'
if sys.platform.startswith('linux'):
    assert ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0
lock = threading.RLock()
child = None
# While this file is there, an engine that ignores TERM ends by itself: a test
# looks at its run between the two.
hold = model.rsplit('.', 1)[0] + '.hold'
parent = os.getppid()
ending = False


def held():
    return not ending and os.getppid() == parent and os.path.exists(hold)


def stop():
    global child
    with lock:
        if child is not None:
            # A fixture may deliberately ignore TERM or leave a subtree.
            try:
                os.killpg(child.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                child.wait(timeout=.25)
            except subprocess.TimeoutExpired:
                pass
            while held() and child.poll() is None:
                time.sleep(.01)
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            child.wait()
            if sys.platform.startswith('linux'):
                while True:
                    try:
                        os.waitpid(-child.pid, 0)
                    except ChildProcessError:
                        break
            child = None
        try:
            os.unlink(engine_socket)
        except FileNotFoundError:
            pass


def shutdown(_signal, _frame):
    global ending
    ending = True
    stop()
    os._exit(0)


signal.signal(signal.SIGTERM, shutdown)


def connect_engine():
    connection = http.client.HTTPConnection('localhost', timeout=.5)
    connection.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    connection.sock.settimeout(.5)
    connection.sock.connect(engine_socket)
    return connection


def ensure():
    global child
    with lock:
        if child is not None and child.poll() is not None:
            stop()
        if child is None:
            child = subprocess.Popen([
                sys.executable, engine, '-m', model, '--host', engine_socket,
                '--port', '0', '--alias', alias,
            ], start_new_session=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        current = child
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        with lock:
            if child is not current or current.poll() is not None:
                raise RuntimeError('engine stopped')
        try:
            connection = connect_engine()
            connection.request('GET', '/v1/models')
            response = connection.getresponse()
            body = json.loads(response.read())
            connection.close()
            if response.status == 200 and body['data'][0]['id'] == alias:
                return
        except (OSError, ValueError, http.client.HTTPException):
            pass
        time.sleep(.01)
    raise RuntimeError('engine health timeout')


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.0'

    def log_message(self, *_args):
        pass

    def do_GET(self):
        self.forward()

    def do_POST(self):
        length = int(self.headers.get('Content-Length', '0'))
        body = self.rfile.read(length)
        if self.path == '/release':
            reason = json.loads(body)['reason']
            assert reason in ('stop', 'idle', 'rest', 'pressure', 'shutdown', 'switch', 'fault')
            if os.path.exists(model.rsplit('.', 1)[0] + '.release-error'):
                with open(model.rsplit('.', 1)[0] + '.release-refusals', 'a', encoding='utf-8') as events:
                    events.write(reason + '\n')
                self.send_error(502, 'fixture Runtime release refused')
                return
            stop()
            with open(model.rsplit('.', 1)[0] + '.releases', 'a', encoding='utf-8') as events:
                events.write(reason + '\n')
            self.send_response(204)
            self.send_header('Content-Length', '0')
            self.end_headers()
        else:
            self.forward(body)

    def forward(self, body=None):
        connection = None
        try:
            ensure()
            connection = connect_engine()
            connection.sock.settimeout(None)
            connection.request(self.command, self.path, body, {'Content-Type': 'application/json'})
            response = connection.getresponse()
            self.send_response(response.status)
            for key, value in response.getheaders():
                self.send_header(key, value)
            self.end_headers()
            # Streaming remains interruptible by a concurrent release.
            while True:
                chunk = response.read1(8192)
                if not chunk:
                    break
                self.wfile.write(chunk)
                self.wfile.flush()
        except (OSError, RuntimeError, http.client.HTTPException):
            if connection is None:
                self.send_error(502, 'engine ensure refused')
        finally:
            if connection is not None:
                connection.close()


class Server(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True


def watch_provider():
    owner = model.rsplit('.', 1)[0] + '.owner'
    while True:
        try:
            with open(owner, encoding='utf-8') as stream:
                pid = int(stream.read())
            os.kill(pid, 0)
        except (FileNotFoundError, ValueError):
            pass
        except ProcessLookupError:
            stop()
            return
        time.sleep(.005)


threading.Thread(target=watch_provider, daemon=True).start()
with Server(broker_path, Handler) as server:
    server.serve_forever()
