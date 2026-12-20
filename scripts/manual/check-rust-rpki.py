#!/usr/bin/env python3
"""Run with python3 scripts/manual/check-rust-rpki.py [path/to/netnexus-server]."""

import json
import re
import socket
import struct
import subprocess
import sys
import tempfile
import time
from http.client import HTTPConnection
from pathlib import Path

HOST = '127.0.0.1'
TIMEOUT = 15
DEFAULT_SERVER = Path(__file__).resolve().parents[2] / 'rust/target/debug/netnexus-server'
HEADER = struct.Struct('!BBHI')
NOTIFY, QUERY, RESET, RESPONSE, IPV4, IPV6, END, CACHE_RESET, KEY, ERROR, ASPA = 0, 1, 2, 3, 4, 6, 7, 8, 9, 10, 11
ROUTER_KEY = {'ski': '01' * 20, 'asn': '65001', 'spki': 'aabbccdd'}
AUTHORIZATION = {'customerAsn': '65000', 'providerAsns': [65001, 65002, 65001], 'afiFlags': 3}


def connect(server, directory, log):
    deadline = time.monotonic() + TIMEOUT
    while server.poll() is None and time.monotonic() < deadline:
        match = re.search(rb'Listening on http://127\.0\.0\.1:(\d+)', log.read_bytes())
        if match:
            break
        time.sleep(0.05)
    else:
        raise RuntimeError(f'Server did not start (exit code {server.poll()})')
    port = int(match[1])
    headers = {'Origin': f'http://{HOST}:{port}', 'Content-Type': 'application/json'}

    def api(method, resource, data=None, status=200, revision=None):
        path = '/api/v2/' + ('session' if resource == 'session' else 'rpki/' + resource)
        body = data if data is None or isinstance(data, bytes) else json.dumps(data).encode()
        extra = {} if revision is None else {'If-Match': str(revision)}
        connection = HTTPConnection(HOST, port, timeout=TIMEOUT)
        try:
            connection.request(method, path, body, {**headers, **extra})
            response = connection.getresponse()
            result = json.loads(response.read())
            assert response.status == status, (method, path, response.status, result.get('msg'))
            assert result['status'] == ('success' if status == 200 else 'error'), (method, path)
            return result['data']
        finally:
            connection.close()

    api('GET', 'config', status=401)
    code = (directory / 'access-token').read_text().strip()
    headers['Authorization'] = 'Bearer ' + api('POST', 'session', {'code': code})['token']
    return api


def word(value):
    return struct.pack('!I', value)


def expect(reader, version, kind, field=None, body=b''):
    header = HEADER.unpack(reader.read(HEADER.size))
    expected = (version, kind, header[2] if field is None else field, HEADER.size + len(body))
    assert header == expected, (header, expected)
    received = reader.read(len(body))
    assert received == body, (kind, received.hex(), body.hex())
    return header[2]


def query(client, session, serial):
    client.sendall(HEADER.pack(2, QUERY, session, HEADER.size + 4) + word(serial))


def end(reader, version, session, serial):
    timers = struct.pack('!III', 3600, 600, 7200) if version else b''
    expect(reader, version, END, session, word(serial) + timers)


def check_client(api, port, revision, version, legacy, serial):
    with socket.create_connection((HOST, port), TIMEOUT) as client, client.makefile('rb') as reader:
        reset = HEADER.pack(version, RESET, 0, HEADER.size)
        client.sendall(reset[:3])
        client.sendall(reset[3:])
        session = expect(reader, version, RESPONSE)
        expect(reader, version, IPV4, 0, bytes.fromhex('01181900 c0000200') + word(65001))
        expect(reader, version, IPV6, 0, bytes.fromhex('01304000 20010db8') + bytes(12) + word(65002))
        if version >= 1:
            key = bytes.fromhex(ROUTER_KEY['ski']) + word(65001) + bytes.fromhex(ROUTER_KEY['spki'])
            expect(reader, version, KEY, 0x0100, key)
        if version == 2:
            payload = struct.pack('!IIII', 65000, 65001, 65002, 65001)
            if legacy:
                for family in (0, 1):
                    expect(reader, version, ASPA, 0, struct.pack('!BBH', 1, family, 3) + payload)
            else:
                expect(reader, version, ASPA, 0x0100, payload)
        end(reader, version, session, serial)
        clients = api('GET', 'clients')
        assert any(c['remotePort'] == client.getsockname()[1] and c['protocolVersion'] == version for c in clients)
        if version < 2:
            return

        roa = {'prefix': '198.51.100.0/24', 'asn': 42}
        api('POST', 'roas', roa)
        api('POST', 'roas', roa, status=400)
        api('DELETE', 'roas', roa)
        for change in (1, 2):
            expect(reader, version, NOTIFY, session, word(serial + change))
        query(client, session, serial)
        expect(reader, version, RESPONSE, session)
        for flag in (1, 0):
            expect(reader, version, IPV4, 0, bytes([flag]) + bytes.fromhex('181800 c6336400') + word(42))
        serial += 2
        end(reader, version, session, serial)

        # Replacing both address families with IPv4 withdraws IPv6 only in the legacy format.
        api('POST', 'aspas', {**AUTHORIZATION, 'providerAsns': [65003], 'afiFlags': 1})
        expect(reader, version, NOTIFY, session, word(serial + 1))
        query(client, session, serial)
        expect(reader, version, RESPONSE, session)
        replacement = word(65000) + word(65003)
        if legacy:
            expect(reader, version, ASPA, 0, bytes.fromhex('01000001') + replacement)
            expect(reader, version, ASPA, 0, bytes.fromhex('00010000') + word(65000))
        else:
            expect(reader, version, ASPA, 0x0100, replacement)
        end(reader, version, session, serial + 1)
        api('DELETE', 'aspas/all')
        expect(reader, version, NOTIFY, session, word(serial + 2))
        query(client, session, serial + 1)
        expect(reader, version, CACHE_RESET, 0)
        api('POST', 'aspas/import', [AUTHORIZATION])
        expect(reader, version, NOTIFY, session, word(serial + 3))
        api('PUT', 'runtime', {'running': False, 'revision': revision})
        assert reader.read(1) == b'', 'Expected FIN on stop'
        return serial + 3


def verify(api):
    with socket.socket() as probe:
        probe.bind((HOST, 0))
        port = probe.getsockname()[1]
    api('POST', 'router-keys', ROUTER_KEY)
    for fmt, maximum in [('latest', 2), ('legacy', 2), ('latest', 0)]:
        assert not api('GET', 'runtime')['running'] and api('GET', 'clients') == []
        assert api('GET', 'router-keys') == [ROUTER_KEY]
        api('POST', 'roas/query', {}, status=400)
        saved = api('GET', 'config')
        config = {**saved['config'], 'port': str(port), 'aspaFormat': fmt, 'maxProtocolVersion': maximum}
        revision = api('PUT', 'config', config, revision=saved['revision'])['revision']
        api('PUT', 'config', config, status=409, revision=saved['revision'])
        api('PUT', 'runtime', {'running': True, 'revision': revision})
        if maximum == 0:
            with socket.create_connection((HOST, port), TIMEOUT) as client, client.makefile('rb') as reader:
                client.sendall(HEADER.pack(2, RESET, 0, HEADER.size))
                expect(reader, 0, ERROR, 4, bytes(8))
                assert reader.read(1) == b'', 'Expected FIN on unsupported version'
            api('PUT', 'runtime', {'running': False, 'revision': revision})
            break
        if fmt == 'latest':
            v4 = {'IP Prefix': '192.0.2.17/24', 'max_length': 25, 'ASN': 'AS65001'}
            v6 = {'prefix': '2001:db8::1/48', 'maxLength': 64, 'asn': 65002}
            stats = api('POST', 'roas/import', {'vrps': [v4, v4, v6]})
            assert (stats['imported'], stats['duplicate']) == (2, 1)
            serial = api('POST', 'aspas/import', {'aspas': [AUTHORIZATION]})['cacheSerial']
            api('POST', 'roas/import', b'[{"prefix":"198.51.100.0/24","asn":42},', status=400)
            api('POST', 'aspas/import', b'[{"customerAsn":42,"providerAsns":[1]},', status=400)
        page = api('POST', 'roas/query', {'asn': 65001, 'ipType': 1, 'prefixFilter': '192.0.2.0/24'})
        assert (page['storageTotal'], page['total'], page['items'][0]['ip']) == (2, 1, '192.0.2.0')
        page = api('POST', 'aspas/query', {'customerAsn': 65000})
        assert page['storageTotal'] == 1 and page['items'] == [AUTHORIZATION]
        for version in (0, 1):
            check_client(api, port, revision, version, fmt == 'legacy', serial)
        serial = check_client(api, port, revision, 2, fmt == 'legacy', serial)
    api('DELETE', 'router-keys', ROUTER_KEY)
    assert api('GET', 'router-keys') == []
    api('POST', 'router-keys', ROUTER_KEY)


def reopened(api):
    assert not api('GET', 'runtime')['running']
    assert api('GET', 'router-keys') == [ROUTER_KEY]
    saved = api('GET', 'config')
    assert saved['config']['maxProtocolVersion'] == 0
    revision = saved['revision']
    api('PUT', 'runtime', {'running': True, 'revision': revision})
    assert api('POST', 'roas/query', {})['storageTotal'] == 2
    assert api('POST', 'aspas/query', {})['items'] == [AUTHORIZATION]
    api('PUT', 'runtime', {'running': False, 'revision': revision})


def main(binary):
    if not __debug__:
        raise RuntimeError('Run without Python optimization to enable assertions')
    with tempfile.TemporaryDirectory(prefix='netnexus-rpki-') as temp:
        directory = Path(temp)
        log = directory / 'stdout.log'
        args = [binary, '--listen', HOST + ':0', '--data-dir', directory, '--services-loopback']
        for check in (verify, reopened):
            with log.open('wb') as output, subprocess.Popen(args, stdout=output) as server:
                try:
                    check(connect(server, directory, log))
                finally:
                    server.terminate()
                    try:
                        server.wait(TIMEOUT)
                    except subprocess.TimeoutExpired:
                        server.kill()
                        raise
    print('Rust RPKI passed: API, imports, persistence, RTR v0/v1/v2, latest/legacy ASPA, replay, reset and FIN')


if __name__ == '__main__':
    main(sys.argv[1] if len(sys.argv) > 1 else DEFAULT_SERVER)
