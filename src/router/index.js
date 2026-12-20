import { grpcModule, grpcMonitor } from './grpc';
import { yangModule, yangMonitors } from './yang';
import { snmpModule, snmpMonitor } from './snmp';
import { serviceModules } from './services';
import { ftpModule, tftpModule } from './transfer';
import { bgpModule, bmpModule, bmpMonitors, rpkiModule } from './routing';
import { createAppRouter, mainWindow, monitorWindow, processMonitor, syslogModule, syslogMonitor } from './shared';
import { toolsModule } from './tools';

const routes = [
    {
        ...monitorWindow,
        children: [processMonitor, syslogMonitor, grpcMonitor, snmpMonitor, ...bmpMonitors, ...yangMonitors]
    },
    {
        ...mainWindow,
        children: [
            { path: '/', redirect: '/tools' },
            toolsModule,
            bgpModule,
            bmpModule,
            rpkiModule,
            ftpModule,
            snmpModule,
            yangModule,
            ...serviceModules,
            tftpModule,
            syslogModule,
            grpcModule
        ]
    }
];

export default createAppRouter(routes);
