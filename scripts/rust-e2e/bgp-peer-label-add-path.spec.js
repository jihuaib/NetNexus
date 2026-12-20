const { test, expect } = require('./server');
const { startBgp } = require('./bgp');

const peerCases = [
    {
        type: 'ipv4',
        tab: 'IPv4邻居',
        configKey: 'Ipv4PeerConfig',
        capabilitiesKey: 'openCap',
        familiesKey: 'addressFamily',
        config: { peerIp: '192.0.2.10', peerAs: '65001', holdTime: '90', openCap: [1, 2, 65], addressFamily: [1] }
    },
    {
        type: 'ipv6',
        tab: 'IPv6邻居',
        configKey: 'Ipv6PeerConfig',
        capabilitiesKey: 'openCapIpv6',
        familiesKey: 'addressFamilyIpv6',
        config: {
            peerIpv6: '2001:db8::10',
            peerIpv6As: '65001',
            holdTimeIpv6: '90',
            openCapIpv6: [1, 2, 65],
            addressFamilyIpv6: [2]
        }
    }
];

test.describe('Label ADD-PATH peer configuration', () => {
    for (const peerCase of peerCases) {
        test(`${peerCase.type} peer gates and persists Label ADD-PATH independently of SRv6`, async ({ page, app }) => {
            await startBgp(app, [1, 2, 12]);
            const doc = 'bgp/config/' + peerCase.configKey;
            const initial = await app.api(doc);
            await app.api(
                doc,
                'PUT',
                { ...peerCase.config, addressFamilyConfig: { 12: { sendAddPath: false } } },
                initial.revision
            );
            await app.goto('bgp/bgp-peer-config');
            await page.getByRole('tab', { name: peerCase.tab, exact: true }).click();
            const saveButton = page.getByTestId(`bgp-config-${peerCase.type}-peer-button`);
            const form = saveButton.locator('xpath=ancestor::form');
            const capability = form.getByRole('checkbox', { name: 'ADD-PATH', exact: true });
            const capabilityLabel = capability.locator('xpath=ancestor::label[1]');
            const labelAddPathLabel = page.getByTestId(`bgp-${peerCase.type}-peer-add-path-12-checkbox`);
            const labelAddPath = labelAddPathLabel.getByRole('checkbox');
            const familySelect = form
                .locator('.nn-form-item')
                .filter({ hasText: /^Addr Family/ })
                .locator('.nn-select');
            const addLabelFamily = async () => {
                await familySelect.press('ArrowDown');
                await expect(familySelect).toHaveAttribute('aria-expanded', 'true');
                await page.getByRole('option', { name: 'IPv4 Label', exact: true }).click();
                await familySelect.press('Escape');
                await expect(familySelect.getByRole('button', { name: '移除 IPv4 Label', exact: true })).toBeVisible();
            };
            const save = async expectedAddPath => {
                const saved = page.waitForResponse(r => r.url().endsWith(doc) && r.request().method() === 'PUT');
                await saveButton.click();
                expect((await saved).status()).toBe(200);
                const payload = (await app.api(doc)).config;
                expect(payload.addressFamilyConfig[12]).toEqual({ sendAddPath: expectedAddPath });
                for (const options of Object.values(payload.addressFamilyConfig)) {
                    expect(options).not.toHaveProperty('sendSrv6PrefixSid');
                }
                await expect(page.locator('.nn-toast-error')).toHaveCount(0);
                return payload;
            };

            await expect(page.getByTestId(`bgp-${peerCase.type}-peer-ip-input`)).toHaveValue(
                peerCase.config.peerIp || peerCase.config.peerIpv6
            );
            await expect(labelAddPath).toBeDisabled();
            await expect(capability).not.toBeChecked();
            await capabilityLabel.click();
            await expect(labelAddPath).toBeDisabled();
            await capabilityLabel.click();
            await addLabelFamily();
            await expect(labelAddPath).toBeDisabled();
            await capabilityLabel.click();
            await expect(labelAddPath).toBeEnabled();
            await labelAddPathLabel.click();
            const enabledPayload = await save(true);
            expect(enabledPayload[peerCase.capabilitiesKey]).toContain(69);
            expect(enabledPayload[peerCase.familiesKey]).toContain(12);

            // Loading a legacy peer config should discard the SRv6 switch and keep ADD-PATH.
            const legacy = await app.api(doc);
            legacy.config.addressFamilyConfig[1].sendSrv6PrefixSid = true;
            await app.api(doc, 'PUT', legacy.config, legacy.revision);
            await page.reload();
            await page.getByRole('tab', { name: peerCase.tab, exact: true }).click();
            await expect(labelAddPath).toBeEnabled();
            await expect(labelAddPath).toBeChecked();
            await expect(page.getByText('SRv6 SID', { exact: true })).toHaveCount(0);
            await save(true);

            await capabilityLabel.click();
            await expect(labelAddPath).toBeDisabled();
            await expect(labelAddPath).not.toBeChecked();
            const noCapabilityPayload = await save(false);
            expect(noCapabilityPayload[peerCase.capabilitiesKey]).not.toContain(69);

            await capabilityLabel.click();
            await expect(labelAddPath).toBeEnabled();
            await labelAddPathLabel.click();
            await familySelect.getByRole('button', { name: '移除 IPv4 Label', exact: true }).click();
            await expect(familySelect.getByRole('button', { name: '移除 IPv4 Label', exact: true })).toHaveCount(0);
            await expect(labelAddPath).toBeDisabled();
            await expect(labelAddPath).not.toBeChecked();
            const noFamilyPayload = await save(false);
            expect(noFamilyPayload[peerCase.familiesKey]).not.toContain(12);
        });
    }
});
