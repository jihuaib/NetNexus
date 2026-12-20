const { test, expect, stop } = require('./server');
const { startBgp } = require('./bgp');

for (const [name, peerIp, family, hex] of [
    ['ipv4', '127.0.0.1', 1, '00170200000000'],
    ['ipv6', '::1', 2, '001d0200000006800f03000201']
]) {
    test(
        name + ' sends raw bytes only while Established and disables an open dialog on disconnect',
        async ({ page, app }) => {
            const packetHex = 'ff'.repeat(16) + hex;
            const n = await startBgp(app, [1, 2]);
            await app.api('bgp/peers/' + name, 'POST', {
                peerIp,
                peerAs: '100',
                holdTime: '90',
                openCap: [1, 65],
                addressFamily: [family]
            });
            await app.goto('bgp/bgp-peer-config');
            await expect(page.getByTestId('bgp-peer-page')).toBeVisible();
            if (family === 2)
                await page.locator('.bgp-peer-info-tabs').getByText('IPv6-UNC邻居', { exact: true }).click();
            const table = page.getByTestId('bgp-' + name + '-unc-peer-table');
            await expect(table).toContainText('Idle');
            const open = table.getByTestId('bgp-raw-packet-open');
            await expect(open).toBeDisabled();
            const connect = async () => {
                const peer = app.peer(
                    'bgp',
                    '--host',
                    peerIp,
                    '--port',
                    n,
                    '--local-as',
                    100,
                    '--address-family',
                    name + '-unc'
                );
                await expect.poll(() => peer.events.map(e => e.event)).toContain('established');
                await expect.poll(() => peer.events.filter(e => e.event === 'received-update').length).toBe(1);
                return peer;
            };
            const peer = await connect();
            await open.click();
            const input = page.getByTestId('bgp-raw-packet-input');
            const send = page.getByTestId('bgp-raw-packet-send');
            const result = page.getByTestId('bgp-raw-packet-result');
            await input.fill('ff zz');
            await send.click();
            await expect(result).toContainText('十六进制');
            await input.fill(packetHex.match(/.{2}/g).join(' \n'));
            await send.click();
            await expect(result).toContainText('已发送');
            await expect
                .poll(() => peer.events.filter(e => e.event === 'received-update').map(e => e.length))
                .toEqual([packetHex.length / 2, packetHex.length / 2]);
            await stop(peer);
            await expect(send).toBeDisabled();
            await expect(page.getByTestId('bgp-raw-packet-status')).toContainText('Idle');
            await connect();
            await expect(send).toBeEnabled();
            await app.goto('bgp/bgp-config');
            await expect(page.getByTestId('bgp-config-page')).toBeVisible();
            await app.goto('bgp/bgp-peer-config');
            if (family === 2)
                await page.locator('.bgp-peer-info-tabs').getByText('IPv6-UNC邻居', { exact: true }).click();
            await open.click();
            await expect(input).toHaveValue('');
        }
    );
}
