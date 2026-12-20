// These cases exercise the shared renderer directly, without the Electron runtime.
// Keep all assertions in the original source and run them alongside the server tests.
const { test } = require('@playwright/test');
const { execFile } = require('node:child_process');
const path = require('node:path');
const { promisify } = require('node:util');

const root = path.resolve(__dirname, '../..');
const execute = promisify(execFile);
for (const name of [
    'bgp_route_runtime_cache',
    'bgp_vpn_evpn_schema',
    'bmp_monitor_ui_lifecycle',
    'protocol_validation_rules',
    'ui_dependency_guard',
    'ui_local_development',
    'yang_execution_history_limits',
    'yang_netconf_rpc_validation',
    'yang_netconf_subscription_capabilities',
    'yang_notification_history',
    'yang_pane_resize'
]) {
    test('shared Vue assertions in ' + name + '.js', async () => {
        await execute(process.execPath, [path.join(root, 'test/ci', name + '.js')], {
            cwd: root,
            env: { ...process.env, NETNEXUS_SOURCE_PROJECT_ROOT: root }
        });
    });
}
