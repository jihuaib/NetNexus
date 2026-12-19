export const ftpModule = {
    path: '/ftp',
    name: 'FtpMain',
    component: () => import('../view/ftp/FtpMain.vue'),
    meta: { keepAlive: true },
    redirect: '/ftp/ftp-config',
    children: [
        {
            path: 'ftp-config',
            name: 'FtpConfig',
            component: () => import('../view/ftp/FtpConfig.vue'),
            meta: { keepAlive: true }
        }
    ]
};

export const tftpModule = {
    path: '/tftp',
    name: 'TftpMain',
    component: () => import('../view/tftp/TftpMain.vue'),
    meta: { keepAlive: true },
    redirect: '/tftp/tftp-config',
    children: [
        {
            path: 'tftp-config',
            name: 'TftpConfig',
            component: () => import('../view/tftp/TftpConfig.vue'),
            meta: { keepAlive: true }
        },
        {
            path: 'tftp-transfer-log',
            name: 'TftpTransferLog',
            component: () => import('../view/tftp/TftpTransferLog.vue'),
            meta: { keepAlive: true }
        }
    ]
};
