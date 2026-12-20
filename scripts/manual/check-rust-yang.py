#!/usr/bin/env python3
"""Exercise a real server and NETCONF-over-SSH lab device on ephemeral loopback ports."""
import json
import re
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager
from http.client import HTTPConnection
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / 'rust' / 'target' / 'debug'
HOST = '127.0.0.1'
TIMEOUT = 30
BASE = 'urn:ietf:params:xml:ns:netconf:base:1.0'
MOCK = 'urn:netnexus:params:xml:ns:yang:mock-device'


@contextmanager
def start(name, args, pattern, directory):
    log = directory / (name + '.log')
    with log.open('wb') as output:
        proc = subprocess.Popen([BIN / name, *args], stdin=subprocess.PIPE, stdout=output, stderr=output)
        try:
            deadline = time.monotonic() + TIMEOUT
            while time.monotonic() < deadline and proc.poll() is None:
                match = re.search(pattern, log.read_bytes())
                if match:
                    yield proc, int(match[1])
                    return
                time.sleep(0.05)
            raise RuntimeError(name + ' failed to start')
        finally:
            proc.terminate()
            try:
                proc.wait(10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
            proc.stdin.close()


def exercise(directory, ssh, port):
    headers = {'Content-Type': 'application/json', 'Origin': f'http://{HOST}:{port}'}

    def api(path, payload=None, expect_error=False):
        connection = HTTPConnection(HOST, port, timeout=TIMEOUT)
        try:
            connection.request('GET' if payload is None else 'POST', '/api/v2/' + path,
                               None if payload is None else json.dumps(payload), headers)
            response = connection.getresponse()
            result = json.loads(response.read())
            if expect_error:
                assert result['status'] == 'error', path
                return result
            assert response.status == 200 and result['status'] == 'success', (path, result.get('msg'))
            return result['data']
        finally:
            connection.close()

    assert api('yang/runtime', expect_error=True)['status'] == 'error'
    code = (directory / 'access-token').read_text().strip()
    headers['Authorization'] = 'Bearer ' + api('session', {'code': code})['token']
    assert not api('yang/runtime')['running']
    assert not api('netconf/profiles')['profiles']
    assert not api('yang/compiler')['available']
    credentials = dict(name='SSH lab', host=HOST, port=ssh, username='netconf', password='netconf',
                       authMethod='password', rememberCredentials=True)
    assert api('netconf/test', credentials)['connected']
    assert not api('yang/runtime')['running']
    saved = api('netconf/profiles/save', credentials)
    assert 'password' not in saved and saved['hasSavedCredentials']
    assert 'password' not in api('netconf/profiles')['profiles'][0]
    assert api('netconf/profiles/save', dict(saved, revision=0), True)['status'] == 'error'
    p = {'profileId': saved['id']}
    assert api('netconf/connect', p)['connected']
    assert api('yang/runtime')['ready']
    assert api('yang/compiler')['schemaContractVersion'] == 5
    inventory = api('netconf/modules/discover', p)
    assert inventory['source'] == 'rfc8525'
    root = next(item for item in inventory['modules'] if item['name'] == 'netnexus-mock-device')
    result = api('netconf/modules/download', dict(p, modules=[root], includeDependencies=True))
    assert not result['failed'], result['failed']
    modules = api('yang/modules', p)
    assert {'netnexus-mock-types', 'netnexus-mock-device'} <= {m['name'] for m in modules}
    assert 'netnexus-mock-device' in api('yang/modules/source', dict(p, name=root['name']))['source']
    result = api('yang/compile', dict(p, moduleIds=[{'name': root['name'], 'revision': root['revision']}]))
    assert result['success'], result['diagnostics']
    compiled = dict(p, compileId=api('yang/workspace', p)['compileId'])
    roots = api('yang/schema/roots', compiled)
    assert roots
    assert api('yang/schema/children', dict(compiled, parentId=roots[0]['id']))
    assert api('yang/schema/node', dict(compiled, nodeId=roots[0]['id']))['id'] == roots[0]['id']
    for delay, expected in ((2, True), (70000, False)):
        xml = f'<rpc xmlns="{BASE}" message-id="42"><reboot xmlns="{MOCK}"><delay>{delay}</delay></reboot></rpc>'
        check = api('yang/rpc/validate', dict(compiled, rpc=xml))
        assert check['performed'] and check['valid'] == expected, check
    assert 'data' in api('netconf/operations', dict(p, operation='get-config', source='running'))['reply']
    assert 'data' in api('netconf/rpc', dict(p, rpc='<get/>'))['reply']
    api('netconf/operations', dict(p, operation='create-subscription', stream='NETCONF'))
    deadline = time.monotonic() + TIMEOUT
    while time.monotonic() < deadline:
        history = api('netconf/notifications/history', {})
        if any('subscription-ready' in item['xml'] for item in history['notifications']):
            break
        time.sleep(0.1)
    else:
        raise AssertionError('Notification was not received')
    assert history['subscriptions']
    assert api('netconf/notifications/summary')['unread']
    api('netconf/notifications/read', {'read': True})
    assert not api('netconf/notifications/summary')['unread']
    api('netconf/disconnect', p)
    assert not api('yang/runtime')['running']
    assert api('netconf/notifications/summary')['total']
    api('netconf/notifications/clear', {})
    assert not api('netconf/notifications/summary')['total']
    api('netconf/connect', p)
    assert api('yang/schema/roots', compiled) == roots
    file = {'filePath': 'local/test.yang', 'source': 'module test {namespace "urn:test"; prefix test;}'}
    batch = api('yang/modules/directory', dict(p, files=[file]))
    assert batch['summary']['imported'] == 1
    following = dict(p, files=[file], workspaceGeneration=batch['workspaceGeneration'])
    assert api('yang/modules/directory', following)['summary']['deduplicated'] == 1
    api('yang/workspace/clear', p)
    assert api('yang/modules/directory', following, True)['status'] == 'error'
    assert not api('yang/modules', p)
    api('netconf/profiles/delete', dict(p, revision=saved['revision']))
    assert not api('netconf/profiles')['profiles'] and not api('yang/runtime')['running']
    print('NETCONF SSH, model discovery, compilation, validation, notifications and cleanup passed')


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        with start('netnexus-lab', ['netconf', '--port', '0'], rb'Port:\s+(\d+)', root) as (_, device_port):
            with start('netnexus-server', ['--listen', HOST + ':0', '--data-dir', temp],
                       rb'Listening on http://127\.0\.0\.1:(\d+)', root) as (_, server_port):
                exercise(root, device_port, server_port)
