#!/usr/bin/env python3
"""Check the embedded server, its gRPC process and independent lab telemetry sender."""
import json
import re
import socket
import subprocess
import sys
import tempfile
import time
from http.client import HTTPConnection
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / 'rust' / 'target' / 'debug'
HOST = '127.0.0.1'
TIMEOUT = 30
PROTOS = ROOT / 'resources/grpc/protos'
SECRET = 'grpc-test-value'


def exercise(directory, port):
    headers = {'Content-Type': 'application/json', 'Origin': f'http://{HOST}:{port}'}

    def api(path, data=None, method=None, error=None):
        connection = HTTPConnection(HOST, port, timeout=TIMEOUT)
        try:
            connection.request(method or ('POST' if data is not None else 'GET'), '/api/v2/' + path,
                               None if data is None else json.dumps(data), headers)
            response = connection.getresponse()
            raw = response.read()
            assert SECRET.encode() not in raw, path
            reply = json.loads(raw)
            if error:
                assert reply['status'] == 'error' and response.status == error, (path, response.status, reply)
                return reply
            assert response.status == 200 and reply['status'] == 'success', (path, reply.get('msg'))
            return reply['data']
        finally:
            connection.close()

    def workers():
        return [p['pid'] for p in api('processes')['processes'] if p['displayName'] == 'gRPC']

    api('grpc/runtime', error=401)
    code = (directory / 'access-token').read_text().strip()
    headers['Authorization'] = 'Bearer ' + api('session', {'code': code})['token']
    assert 'grpc' in api('status')['modules']
    assert not api('grpc/runtime')['running']
    assert not api('grpc/proto/config')['compiled']
    api('grpc/proto/compile', {}, error=400)
    assert not workers()
    assert api('grpc/runtime', {}, 'PUT')['running']
    pid, = workers()
    api('grpc/runtime', {}, 'PUT')
    assert workers() == [pid]
    sources = {file.name: file.read_text() for file in PROTOS.glob('*.proto')}
    files = dict(files=sources, filePaths=list(sources), includeDirs=[], revision=0)
    state = api('grpc/proto/compile', files)
    assert state['compiled'] and state['revision'] == 1
    assert state['summary']['serviceCount'] == 5
    api('grpc/proto/compile', files, error=409)
    bad = api('grpc/proto/compile', dict(filePaths=['bad.proto'], files={'bad.proto': 'syntax = ;'},
                                         revision=1), error=200)
    assert bad['data']['file'] == 'bad.proto' and bad['data']['line'] == 1
    assert api('grpc/proto/catalog')['services'] == state['services']
    server = dict(api('grpc/server/config'), host=HOST, port=0,
                  services=['gnmi.gNMI', 'huawei_dialout.gRPCDataservice', 'mdt_dialout.gRPCMdtDialout'],
                  unaryReplyTemplates={'gnmi.gNMI.Capabilities': {'gNMI_version': '0.8.0'}})
    saved = api('grpc/server/config', server, 'PUT')
    api('grpc/server/config', server, 'PUT', error=409)
    running = api('grpc/server/start', saved)
    bound = str(running['boundPort'])
    assert api('grpc/runtime')['serverRunning']
    for vendor, encoding in [('huawei', 'gpb'), ('huawei', 'json'), ('cisco', 'gpb')]:
        cmd = [BIN / 'netnexus-lab', 'grpc', '--host', HOST, '--port', bound, '--vendor', vendor,
               '--encoding', encoding, '--interval', '0', '--count', '1', '--password', SECRET]
        subprocess.run(cmd, check=True, timeout=TIMEOUT)
    rows = api('grpc/messages/list', {'role': 'server', 'direction': 'inbound'})
    assert rows['total'] == 3, rows
    for row in rows['list']:
        detail = api('grpc/messages/detail', {'id': row['id']})
        assert detail['decoded'] and detail['rawHex'] and detail['metadata']['password'] == '[REDACTED]'
    target = f'{HOST}:{bound}'
    config = dict(api('grpc/client/config'), target=target, metadata=[{'key': 'authorization', 'value': SECRET}])
    client = api('grpc/client/config', config, 'PUT')
    assert api('grpc/client/config') == client
    assert SECRET.encode() not in (directory / 'grpc-client.enc').read_bytes()
    api('grpc/client/config', dict(client, target='127.0.0.1:1'), 'PUT', error=400)
    call = api('grpc/client/calls/start', dict(client, method='gnmi.gNMI.Capabilities', message={}))
    deadline = time.monotonic() + TIMEOUT
    while True:
        row = api('grpc/client/calls')['list'][0]
        if row['id'] == call['id'] and row['state'] != 'open':
            break
        assert time.monotonic() < deadline, row
        time.sleep(0.02)
    message = api('grpc/messages/list', {'role': 'client', 'direction': 'inbound'})['list'][0]
    assert api('grpc/messages/detail', {'id': message['id']})['decoded']['gNMI_version'] == '0.8.0'
    api('grpc/messages/clear', {})
    assert api('grpc/messages/list', {})['total'] == 0
    assert not api('grpc/runtime', method='DELETE')['running']
    assert not workers()
    with socket.socket() as probe:
        assert probe.connect_ex((HOST, int(bound))) != 0
    api('grpc/runtime', {}, 'PUT')
    assert api('grpc/proto/config')['cacheHit']
    assert api('grpc/client/config') == client
    assert not api('grpc/runtime')['serverRunning']
    api('grpc/runtime', method='DELETE')
    print('gRPC worker lifecycle, compiler, Huawei/Cisco telemetry, gNMI, metadata and cleanup passed')


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        log = root / 'server.log'
        with log.open('wb') as output:
            server = subprocess.Popen([BIN / 'netnexus-server', '--listen', HOST + ':0', '--data-dir', temp],
                                      stdout=output, stderr=output, stdin=subprocess.PIPE)
            try:
                deadline = time.monotonic() + TIMEOUT
                while server.poll() is None and time.monotonic() < deadline:
                    match = re.search(rb'Listening on http://127\.0\.0\.1:(\d+)', log.read_bytes())
                    if match:
                        exercise(root, int(match[1]))
                        break
                    time.sleep(0.05)
                else:
                    raise RuntimeError('server failed to start')
            finally:
                server.terminate()
                try:
                    server.wait(10)
                except subprocess.TimeoutExpired:
                    server.kill()
                    server.wait()
                server.stdin.close()
