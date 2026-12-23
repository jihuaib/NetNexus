const { contextBridge, ipcRenderer } = require('electron');

// ================================
// 统一事件监听分配器 (仅用于单级转发)
// ================================

// 通用模块
contextBridge.exposeInMainWorld('commonApi', {
    openDeveloperOptions: () => ipcRenderer.send('common:openDeveloperOptions'),
    openSoftwareInfo: () => ipcRenderer.send('common:openSoftwareInfo'),
    saveGeneralSettings: settings => ipcRenderer.invoke('common:saveGeneralSettings', settings),
    getGeneralSettings: () => ipcRenderer.invoke('common:getGeneralSettings'),
    saveToolsSettings: settings => ipcRenderer.invoke('common:saveToolsSettings', settings),
    getToolsSettings: () => ipcRenderer.invoke('common:getToolsSettings'),
    saveFtpSettings: settings => ipcRenderer.invoke('common:saveFtpSettings', settings),
    getFtpSettings: () => ipcRenderer.invoke('common:getFtpSettings'),
    saveApiSettings: settings => ipcRenderer.invoke('common:saveApiSettings', settings),
    getApiSettings: () => ipcRenderer.invoke('common:getApiSettings'),
    getApiServerStatus: () => ipcRenderer.invoke('common:getApiServerStatus'),
    selectDirectory: () => ipcRenderer.invoke('common:selectDirectory'),
    saveUpdateSettings: settings => ipcRenderer.invoke('common:saveUpdateSettings', settings),
    getUpdateSettings: () => ipcRenderer.invoke('common:getUpdateSettings'),
    getChangelogState: () => ipcRenderer.invoke('common:getChangelogState'),
    markChangelogSeen: version => ipcRenderer.invoke('common:markChangelogSeen', version),
    getWiresharkPluginStatus: pluginId => ipcRenderer.invoke('common:getWiresharkPluginStatus', pluginId),
    installWiresharkPlugin: pluginId => ipcRenderer.invoke('common:installWiresharkPlugin', pluginId),
    uninstallWiresharkPlugin: pluginId => ipcRenderer.invoke('common:uninstallWiresharkPlugin', pluginId),
    getWiresharkBmpPluginStatus: () => ipcRenderer.invoke('common:getWiresharkBmpPluginStatus'),
    installWiresharkBmpPlugin: () => ipcRenderer.invoke('common:installWiresharkBmpPlugin'),
    uninstallWiresharkBmpPlugin: () => ipcRenderer.invoke('common:uninstallWiresharkBmpPlugin'),
    openWiresharkPluginDirectory: () => ipcRenderer.invoke('common:openWiresharkPluginDirectory'),
    notifyRendererReady: () => ipcRenderer.send('app:renderer-ready'),

    // 提供一个统一的事件监听接口给渲染进程，由渲染进程的 EventBus 负责分发
    onUnifiedEvent: callback => {
        const subscription = (event, { type, data }) => callback({ type, data });
        ipcRenderer.on('unified-event', subscription);
        return () => ipcRenderer.removeListener('unified-event', subscription);
    }
});

// 原生窗口模块：仅接受主进程白名单内的监控窗口标识。
contextBridge.exposeInMainWorld('windowApi', {
    openMonitor: (monitorId, options) =>
        options === undefined
            ? ipcRenderer.invoke('window:openMonitor', monitorId)
            : ipcRenderer.invoke('window:openMonitor', monitorId, options),
    subscribeEventScope: scopeId => ipcRenderer.invoke('window:subscribeEventScope', scopeId),
    unsubscribeEventScope: scopeId => ipcRenderer.invoke('window:unsubscribeEventScope', scopeId)
});

// 进程资源指标：只读取主进程归一化后的 Electron 进程快照。
contextBridge.exposeInMainWorld('processResourceApi', {
    getSnapshot: () => ipcRenderer.invoke('process-resource:getSnapshot')
});

// 更新模块
contextBridge.exposeInMainWorld('updaterApi', {
    checkForUpdates: () => ipcRenderer.invoke('updater:checkForUpdates'),
    downloadUpdate: () => ipcRenderer.invoke('updater:downloadUpdate'),
    quitAndInstall: () => ipcRenderer.invoke('updater:quitAndInstall'),
    getCurrentVersion: () => ipcRenderer.invoke('updater:getCurrentVersion'),
    getUpdatePolicy: () => ipcRenderer.invoke('updater:getUpdatePolicy'),
    openReleasesPage: () => ipcRenderer.invoke('updater:openReleasesPage')
});

// 工具模块
contextBridge.exposeInMainWorld('toolsApi', {
    generateString: templateData => ipcRenderer.invoke('tools:generateString', templateData),
    getGenerateStringHistory: () => ipcRenderer.invoke('tools:getGenerateStringHistory'),
    clearGenerateStringHistory: () => ipcRenderer.invoke('tools:clearGenerateStringHistory'),
    parsePacket: packetData => ipcRenderer.invoke('tools:parsePacket', packetData),
    parsePacketNoSaveHistory: packetData => ipcRenderer.invoke('tools:parsePacketNoSaveHistory', packetData),
    getPacketParserHistory: () => ipcRenderer.invoke('tools:getPacketParserHistory'),
    clearPacketParserHistory: () => ipcRenderer.invoke('tools:clearPacketParserHistory'),
    calculateTcpAoMac: data => ipcRenderer.invoke('tools:calculateTcpAoMac', data),
    saveTcpAoMacState: state => ipcRenderer.invoke('tools:saveTcpAoMacState', state),
    getTcpAoMacState: () => ipcRenderer.invoke('tools:getTcpAoMacState'),
    sendHttpApiRequest: requestConfig => ipcRenderer.invoke('tools:sendHttpApiRequest', requestConfig),
    getHttpApiConnections: () => ipcRenderer.invoke('tools:getHttpApiConnections'),
    saveHttpApiConnections: connections => ipcRenderer.invoke('tools:saveHttpApiConnections', connections),
    resetHttpApiConnections: () => ipcRenderer.invoke('tools:resetHttpApiConnections'),
    tcpConnect: options => ipcRenderer.invoke('tools:tcpConnect', options),
    tcpSend: payload => ipcRenderer.invoke('tools:tcpSend', payload),
    tcpClose: payload => ipcRenderer.invoke('tools:tcpClose', payload),
    udpOpen: options => ipcRenderer.invoke('tools:udpOpen', options),
    udpSend: payload => ipcRenderer.invoke('tools:udpSend', payload),
    udpClose: payload => ipcRenderer.invoke('tools:udpClose', payload)
});

// bgp模块
contextBridge.exposeInMainWorld('bgpApi', {
    saveVpnv4RouteConfig: config => ipcRenderer.invoke('bgp:saveVpnv4RouteConfig', config),
    loadVpnv4RouteConfig: () => ipcRenderer.invoke('bgp:loadVpnv4RouteConfig'),
    generateVpnv4Routes: config => ipcRenderer.invoke('bgp:generateVpnv4Routes', config),
    deleteVpnv4Routes: config => ipcRenderer.invoke('bgp:deleteVpnv4Routes', config),
    saveVpnv6RouteConfig: config => ipcRenderer.invoke('bgp:saveVpnv6RouteConfig', config),
    loadVpnv6RouteConfig: () => ipcRenderer.invoke('bgp:loadVpnv6RouteConfig'),
    generateVpnv6Routes: config => ipcRenderer.invoke('bgp:generateVpnv6Routes', config),
    deleteVpnv6Routes: config => ipcRenderer.invoke('bgp:deleteVpnv6Routes', config),
    saveEvpnRouteConfig: config => ipcRenderer.invoke('bgp:saveEvpnRouteConfig', config),
    loadEvpnRouteConfig: () => ipcRenderer.invoke('bgp:loadEvpnRouteConfig'),
    generateEvpnRoutes: config => ipcRenderer.invoke('bgp:generateEvpnRoutes', config),
    deleteEvpnRoutes: config => ipcRenderer.invoke('bgp:deleteEvpnRoutes', config),
    saveLinkStateRouteConfig: config => ipcRenderer.invoke('bgp:saveLinkStateRouteConfig', config),
    loadLinkStateRouteConfig: () => ipcRenderer.invoke('bgp:loadLinkStateRouteConfig'),
    generateLinkStateRoutes: config => ipcRenderer.invoke('bgp:generateLinkStateRoutes', config),
    deleteLinkStateRoutes: config => ipcRenderer.invoke('bgp:deleteLinkStateRoutes', config),
    saveLinkStateVpnRouteConfig: config => ipcRenderer.invoke('bgp:saveLinkStateVpnRouteConfig', config),
    loadLinkStateVpnRouteConfig: () => ipcRenderer.invoke('bgp:loadLinkStateVpnRouteConfig'),
    generateLinkStateVpnRoutes: config => ipcRenderer.invoke('bgp:generateLinkStateVpnRoutes', config),
    deleteLinkStateVpnRoutes: config => ipcRenderer.invoke('bgp:deleteLinkStateVpnRoutes', config),
    saveIpv4MulticastRouteConfig: config => ipcRenderer.invoke('bgp:saveIpv4MulticastRouteConfig', config),
    loadIpv4MulticastRouteConfig: () => ipcRenderer.invoke('bgp:loadIpv4MulticastRouteConfig'),
    generateIpv4MulticastRoutes: config => ipcRenderer.invoke('bgp:generateIpv4MulticastRoutes', config),
    deleteIpv4MulticastRoutes: config => ipcRenderer.invoke('bgp:deleteIpv4MulticastRoutes', config),
    saveIpv4UnreachabilityRouteConfig: config => ipcRenderer.invoke('bgp:saveIpv4UnreachabilityRouteConfig', config),
    loadIpv4UnreachabilityRouteConfig: () => ipcRenderer.invoke('bgp:loadIpv4UnreachabilityRouteConfig'),
    generateIpv4UnreachabilityRoutes: config => ipcRenderer.invoke('bgp:generateIpv4UnreachabilityRoutes', config),
    deleteIpv4UnreachabilityRoutes: config => ipcRenderer.invoke('bgp:deleteIpv4UnreachabilityRoutes', config),
    saveIpv6MulticastRouteConfig: config => ipcRenderer.invoke('bgp:saveIpv6MulticastRouteConfig', config),
    loadIpv6MulticastRouteConfig: () => ipcRenderer.invoke('bgp:loadIpv6MulticastRouteConfig'),
    generateIpv6MulticastRoutes: config => ipcRenderer.invoke('bgp:generateIpv6MulticastRoutes', config),
    deleteIpv6MulticastRoutes: config => ipcRenderer.invoke('bgp:deleteIpv6MulticastRoutes', config),
    saveIpv6UnreachabilityRouteConfig: config => ipcRenderer.invoke('bgp:saveIpv6UnreachabilityRouteConfig', config),
    loadIpv6UnreachabilityRouteConfig: () => ipcRenderer.invoke('bgp:loadIpv6UnreachabilityRouteConfig'),
    generateIpv6UnreachabilityRoutes: config => ipcRenderer.invoke('bgp:generateIpv6UnreachabilityRoutes', config),
    deleteIpv6UnreachabilityRoutes: config => ipcRenderer.invoke('bgp:deleteIpv6UnreachabilityRoutes', config),
    saveIpv4MdtRouteConfig: config => ipcRenderer.invoke('bgp:saveIpv4MdtRouteConfig', config),
    loadIpv4MdtRouteConfig: () => ipcRenderer.invoke('bgp:loadIpv4MdtRouteConfig'),
    generateIpv4MdtRoutes: config => ipcRenderer.invoke('bgp:generateIpv4MdtRoutes', config),
    deleteIpv4MdtRoutes: config => ipcRenderer.invoke('bgp:deleteIpv4MdtRoutes', config),
    saveIpv4SrPolicyRouteConfig: config => ipcRenderer.invoke('bgp:saveIpv4SrPolicyRouteConfig', config),
    loadIpv4SrPolicyRouteConfig: () => ipcRenderer.invoke('bgp:loadIpv4SrPolicyRouteConfig'),
    generateIpv4SrPolicyRoutes: config => ipcRenderer.invoke('bgp:generateIpv4SrPolicyRoutes', config),
    deleteIpv4SrPolicyRoutes: config => ipcRenderer.invoke('bgp:deleteIpv4SrPolicyRoutes', config),
    saveIpv6SrPolicyRouteConfig: config => ipcRenderer.invoke('bgp:saveIpv6SrPolicyRouteConfig', config),
    loadIpv6SrPolicyRouteConfig: () => ipcRenderer.invoke('bgp:loadIpv6SrPolicyRouteConfig'),
    generateIpv6SrPolicyRoutes: config => ipcRenderer.invoke('bgp:generateIpv6SrPolicyRoutes', config),
    deleteIpv6SrPolicyRoutes: config => ipcRenderer.invoke('bgp:deleteIpv6SrPolicyRoutes', config),
    // 配置相关
    saveBgpConfig: config => ipcRenderer.invoke('bgp:saveBgpConfig', config),
    loadBgpConfig: () => ipcRenderer.invoke('bgp:loadBgpConfig'),
    saveIpv4PeerConfig: config => ipcRenderer.invoke('bgp:saveIpv4PeerConfig', config),
    loadIpv4PeerConfig: () => ipcRenderer.invoke('bgp:loadIpv4PeerConfig'),
    saveIpv6PeerConfig: config => ipcRenderer.invoke('bgp:saveIpv6PeerConfig', config),
    loadIpv6PeerConfig: () => ipcRenderer.invoke('bgp:loadIpv6PeerConfig'),
    saveIpv4UNCRouteConfig: config => ipcRenderer.invoke('bgp:saveIpv4UNCRouteConfig', config),
    loadIpv4UNCRouteConfig: () => ipcRenderer.invoke('bgp:loadIpv4UNCRouteConfig'),
    saveIpv4LabelRouteConfig: config => ipcRenderer.invoke('bgp:saveIpv4LabelRouteConfig', config),
    loadIpv4LabelRouteConfig: () => ipcRenderer.invoke('bgp:loadIpv4LabelRouteConfig'),
    saveIpv6UNCRouteConfig: config => ipcRenderer.invoke('bgp:saveIpv6UNCRouteConfig', config),
    loadIpv6UNCRouteConfig: () => ipcRenderer.invoke('bgp:loadIpv6UNCRouteConfig'),

    // bgp操作
    startBgp: bgpConfigData => ipcRenderer.invoke('bgp:startBgp', bgpConfigData),
    stopBgp: () => ipcRenderer.invoke('bgp:stopBgp'),
    getRouteDatabaseInfo: () => ipcRenderer.invoke('bgp:getRouteDatabaseInfo'),
    deleteRouteDatabase: () => ipcRenderer.invoke('bgp:deleteRouteDatabase'),
    getRouteGroupStates: () => ipcRenderer.invoke('bgp:getRouteGroupStates'),
    withdrawRouteGroup: config => ipcRenderer.invoke('bgp:withdrawRouteGroup', config),

    // peer操作
    configIpv4Peer: ipv4PeerConfigData => ipcRenderer.invoke('bgp:configIpv4Peer', ipv4PeerConfigData),
    configIpv6Peer: ipv6PeerConfigData => ipcRenderer.invoke('bgp:configIpv6Peer', ipv6PeerConfigData),
    getPeerInfo: () => ipcRenderer.invoke('bgp:getPeerInfo'),
    deletePeer: peer => ipcRenderer.invoke('bgp:deletePeer', peer),
    sendRawPacket: config => ipcRenderer.invoke('bgp:sendRawPacket', config),

    // route操作
    generateIpv4Routes: config => ipcRenderer.invoke('bgp:generateIpv4Routes', config),
    generateIpv6Routes: config => ipcRenderer.invoke('bgp:generateIpv6Routes', config),
    deleteIpv4Routes: config => ipcRenderer.invoke('bgp:deleteIpv4Routes', config),
    deleteIpv6Routes: config => ipcRenderer.invoke('bgp:deleteIpv6Routes', config),
    deleteAllRoutesByFamily: (addressFamily, options = {}) =>
        ipcRenderer.invoke('bgp:deleteAllRoutesByFamily', addressFamily, options),
    getRoutes: (addressFamily, page, pageSize, options = {}) =>
        ipcRenderer.invoke('bgp:getRoutes', addressFamily, page, pageSize, options),
    getRouteDetail: (addressFamily, route) => ipcRenderer.invoke('bgp:getRouteDetail', addressFamily, route),
    exportMrt: options => ipcRenderer.invoke('bgp:exportMrt', options),

    saveIpv4QpRouteConfig: config => ipcRenderer.invoke('bgp:saveIpv4QpRouteConfig', config),
    loadIpv4QpRouteConfig: () => ipcRenderer.invoke('bgp:loadIpv4QpRouteConfig'),
    saveIpv6QpRouteConfig: config => ipcRenderer.invoke('bgp:saveIpv6QpRouteConfig', config),
    loadIpv6QpRouteConfig: () => ipcRenderer.invoke('bgp:loadIpv6QpRouteConfig'),
    generateIpv4QpRoutes: config => ipcRenderer.invoke('bgp:generateIpv4QpRoutes', config),
    generateIpv6QpRoutes: config => ipcRenderer.invoke('bgp:generateIpv6QpRoutes', config),
    deleteIpv4QpRoutes: config => ipcRenderer.invoke('bgp:deleteIpv4QpRoutes', config),
    deleteIpv6QpRoutes: config => ipcRenderer.invoke('bgp:deleteIpv6QpRoutes', config),

    saveIpv4MvpnRouteConfig: config => ipcRenderer.invoke('bgp:saveIpv4MvpnRouteConfig', config),
    loadIpv4MvpnRouteConfig: () => ipcRenderer.invoke('bgp:loadIpv4MvpnRouteConfig'),
    generateIpv4MvpnRoutes: config => ipcRenderer.invoke('bgp:generateIpv4MvpnRoutes', config),
    deleteIpv4MvpnRoutes: config => ipcRenderer.invoke('bgp:deleteIpv4MvpnRoutes', config),
    saveIpv6MvpnRouteConfig: config => ipcRenderer.invoke('bgp:saveIpv6MvpnRouteConfig', config),
    loadIpv6MvpnRouteConfig: () => ipcRenderer.invoke('bgp:loadIpv6MvpnRouteConfig'),
    generateIpv6MvpnRoutes: config => ipcRenderer.invoke('bgp:generateIpv6MvpnRoutes', config),
    deleteIpv6MvpnRoutes: config => ipcRenderer.invoke('bgp:deleteIpv6MvpnRoutes', config),

    // RouteViews 导入
    selectMrtFile: () => ipcRenderer.invoke('bgp:selectMrtFile'),
    importRouteViewsData: (filePath, limit, addressFamily) =>
        ipcRenderer.invoke('bgp:importRouteViewsData', filePath, limit, addressFamily),
    openExternal: url => ipcRenderer.invoke('bgp:openExternal', url),
    getInstanceInfo: () => ipcRenderer.invoke('bgp:getInstanceInfo'),
    getDefaultMrtFiles: () => ipcRenderer.invoke('bgp:getDefaultMrtFiles')
});

// bmp模块
contextBridge.exposeInMainWorld('bmpApi', {
    // 配置相关
    saveBmpConfig: config => ipcRenderer.invoke('bmp:saveBmpConfig', config),
    loadBmpConfig: () => ipcRenderer.invoke('bmp:loadBmpConfig'),
    loadTcpAoSettings: () => ipcRenderer.invoke('bmp:loadTcpAoSettings'),
    loadTcpMd5Settings: () => ipcRenderer.invoke('bmp:loadTcpMd5Settings'),

    // bmp操作
    startBmp: config => ipcRenderer.invoke('bmp:startBmp', config),
    stopBmp: () => ipcRenderer.invoke('bmp:stopBmp'),

    // 数据获取
    getClientList: () => ipcRenderer.invoke('bmp:getClientList'),
    getClient: clientKey => ipcRenderer.invoke('bmp:getClient', clientKey),
    deleteClientData: (request = {}) =>
        ipcRenderer.invoke('bmp:deleteClientData', {
            sourceId: typeof request?.sourceId === 'string' ? request.sourceId : '',
            remoteIp: typeof request?.remoteIp === 'string' ? request.remoteIp : ''
        }),
    getRouteLens: (query, routeState = 'active') => ipcRenderer.invoke('bmp:getRouteLens', query, routeState),
    getRouteAssurance: (filters = {}) => ipcRenderer.invoke('bmp:getRouteAssurance', filters),
    setRouteAssuranceEnabled: (enabled, filters = {}) =>
        ipcRenderer.invoke('bmp:setRouteAssuranceEnabled', { enabled, filters }),
    getBgpSessions: client => ipcRenderer.invoke('bmp:getBgpSessions', client),
    getBgpRoutes: (client, session, af, ribType, page, pageSize, routeState, prefixFilter) =>
        ipcRenderer.invoke('bmp:getBgpRoutes', client, session, af, ribType, page, pageSize, routeState, prefixFilter),
    getBgpRouteDetail: (client, session, af, ribType, routeKey) =>
        ipcRenderer.invoke('bmp:getBgpRouteDetail', client, session, af, ribType, routeKey),
    getBgpInstances: client => ipcRenderer.invoke('bmp:getBgpInstances', client),
    getBgpInstanceRoutes: (client, instance, page, pageSize, routeState, prefixFilter) =>
        ipcRenderer.invoke('bmp:getBgpInstanceRoutes', client, instance, page, pageSize, routeState, prefixFilter),
    getBgpInstanceRouteDetail: (client, instance, routeKey) =>
        ipcRenderer.invoke('bmp:getBgpInstanceRouteDetail', client, instance, routeKey),
    purgeStaleBgpRoutes: (client, session, af, ribType) =>
        ipcRenderer.invoke('bmp:purgeStaleBgpRoutes', client, session, af, ribType),
    purgeStaleBgpInstanceRoutes: (client, instance) =>
        ipcRenderer.invoke('bmp:purgeStaleBgpInstanceRoutes', client, instance),
    getBgpStatisticsReports: client => ipcRenderer.invoke('bmp:getBgpStatisticsReports', client),
    getBgpInstanceStatisticsReports: client => ipcRenderer.invoke('bmp:getBgpInstanceStatisticsReports', client),
    getPersistenceStatus: () => ipcRenderer.invoke('bmp:getPersistenceStatus'),
    getPersistenceDatabaseInfo: () => ipcRenderer.invoke('bmp:getPersistenceDatabaseInfo'),
    deletePersistenceDatabase: () => ipcRenderer.invoke('bmp:deletePersistenceDatabase'),
    getPersistedRoutes: (query = {}) => ipcRenderer.invoke('bmp:getPersistedRoutes', query)
});

// rpki模块
contextBridge.exposeInMainWorld('rpkiApi', {
    // 配置相关
    saveRpkiConfig: config => ipcRenderer.invoke('rpki:saveRpkiConfig', config),
    loadRpkiConfig: () => ipcRenderer.invoke('rpki:loadRpkiConfig'),
    saveTcpAoSettings: settings => ipcRenderer.invoke('rpki:saveTcpAoSettings', settings),
    loadTcpAoSettings: () => ipcRenderer.invoke('rpki:loadTcpAoSettings'),
    saveTcpMd5Settings: settings => ipcRenderer.invoke('rpki:saveTcpMd5Settings', settings),
    loadTcpMd5Settings: () => ipcRenderer.invoke('rpki:loadTcpMd5Settings'),

    // rpki操作
    startRpki: config => ipcRenderer.invoke('rpki:startRpki', config),
    stopRpki: () => ipcRenderer.invoke('rpki:stopRpki'),

    // roa操作
    addRoa: roa => ipcRenderer.invoke('rpki:addRoa', roa),
    deleteRoa: roa => ipcRenderer.invoke('rpki:deleteRoa', roa),
    deleteAllRoa: () => ipcRenderer.invoke('rpki:deleteAllRoa'),
    getRoaList: options => ipcRenderer.invoke('rpki:getRoaList', options),
    selectRoaJsonFile: () => ipcRenderer.invoke('rpki:selectRoaJsonFile'),
    importRoaJson: options => ipcRenderer.invoke('rpki:importRoaJson', options),
    getClientList: () => ipcRenderer.invoke('rpki:getClientList'),

    // router key (v1+)
    addRouterKey: rk => ipcRenderer.invoke('rpki:addRouterKey', rk),
    deleteRouterKey: rk => ipcRenderer.invoke('rpki:deleteRouterKey', rk),
    getRouterKeyList: () => ipcRenderer.invoke('rpki:getRouterKeyList'),

    // aspa (v2+)
    addAspa: aspa => ipcRenderer.invoke('rpki:addAspa', aspa),
    deleteAspa: aspa => ipcRenderer.invoke('rpki:deleteAspa', aspa),
    deleteAllAspa: () => ipcRenderer.invoke('rpki:deleteAllAspa'),
    selectAspaJsonFile: () => ipcRenderer.invoke('rpki:selectAspaJsonFile'),
    importAspaJson: options => ipcRenderer.invoke('rpki:importAspaJson', options),
    getAspaList: options => ipcRenderer.invoke('rpki:getAspaList', options)
});

// ftp模块
contextBridge.exposeInMainWorld('ftpApi', {
    // 配置相关
    addFtpUser: user => ipcRenderer.invoke('ftp:addFtpUser', user),
    getFtpUserList: () => ipcRenderer.invoke('ftp:getFtpUserList'),
    deleteFtpUser: user => ipcRenderer.invoke('ftp:deleteFtpUser', user),
    saveFtpConfig: config => ipcRenderer.invoke('ftp:saveFtpConfig', config),
    getFtpConfig: () => ipcRenderer.invoke('ftp:getFtpConfig'),

    // ftp操作
    startFtp: (config, user) => ipcRenderer.invoke('ftp:startFtp', config, user),
    stopFtp: () => ipcRenderer.invoke('ftp:stopFtp'),
    getFtpStatus: () => ipcRenderer.invoke('ftp:getFtpStatus'),
    getClientList: () => ipcRenderer.invoke('ftp:getClientList')
});

// dhcp模块
contextBridge.exposeInMainWorld('dhcpApi', {
    saveDhcpConfig: config => ipcRenderer.invoke('dhcp:saveDhcpConfig', config),
    getDhcpConfig: () => ipcRenderer.invoke('dhcp:getDhcpConfig'),
    startDhcp: config => ipcRenderer.invoke('dhcp:startDhcp', config),
    stopDhcp: () => ipcRenderer.invoke('dhcp:stopDhcp'),
    getLeaseList: () => ipcRenderer.invoke('dhcp:getLeaseList'),
    releaseLease: macAddr => ipcRenderer.invoke('dhcp:releaseLease', macAddr),
    releaseDhcp6Lease: duid => ipcRenderer.invoke('dhcp:releaseDhcp6Lease', duid)
});

// snmp模块
contextBridge.exposeInMainWorld('snmpApi', {
    // 配置相关
    saveSnmpConfig: config => ipcRenderer.invoke('snmp:saveSnmpConfig', config),
    getSnmpConfig: () => ipcRenderer.invoke('snmp:getSnmpConfig'),

    // snmp服务
    startSnmp: config => ipcRenderer.invoke('snmp:startSnmp', config),
    stopSnmp: () => ipcRenderer.invoke('snmp:stopSnmp'),
    getSnmpRuntimeState: () => ipcRenderer.invoke('snmp:getSnmpRuntimeState'),
    startSnmpTrap: config => ipcRenderer.invoke('snmp:startSnmpTrap', config),
    stopSnmpTrap: () => ipcRenderer.invoke('snmp:stopSnmpTrap'),
    getTrapList: query => ipcRenderer.invoke('snmp:getTrapList', query),
    clearTrapHistory: () => ipcRenderer.invoke('snmp:clearTrapHistory'),
    selectMibFiles: () => ipcRenderer.invoke('snmp:selectMibFiles'),
    selectMibDirectory: () => ipcRenderer.invoke('snmp:selectMibDirectory'),
    compileMibs: (filePaths, options = {}) =>
        ipcRenderer.invoke('snmp:compileMibs', {
            filePaths,
            force: Boolean(options.force)
        }),
    getMibStatus: () => ipcRenderer.invoke('snmp:getMibStatus'),
    getMibSource: request => ipcRenderer.invoke('snmp:getMibSource', request),
    getMibTreeChildren: parentOid => ipcRenderer.invoke('snmp:getMibTreeChildren', parentOid),
    saveMibProject: payload => ipcRenderer.invoke('snmp:saveMibProject', payload),
    listMibProjects: () => ipcRenderer.invoke('snmp:listMibProjects'),
    importMibProject: payload => ipcRenderer.invoke('snmp:importMibProject', payload),
    clearMibs: () => ipcRenderer.invoke('snmp:clearMibs'),
    translateOid: oid => ipcRenderer.invoke('snmp:translateOid', oid),
    sendGetRequest: request => ipcRenderer.invoke('snmp:sendGetRequest', request),
    sendGetNextRequest: request => ipcRenderer.invoke('snmp:sendGetNextRequest', request),
    sendWalkRequest: request => ipcRenderer.invoke('snmp:sendWalkRequest', request),
    sendSetRequest: request => ipcRenderer.invoke('snmp:sendSetRequest', request),
    listOidInstances: request => ipcRenderer.invoke('snmp:listOidInstances', request)
});

// NETCONF 连接与设备操作
contextBridge.exposeInMainWorld('netconfApi', {
    listProfiles: () => ipcRenderer.invoke('netconf:listProfiles'),
    saveProfile: profile => ipcRenderer.invoke('netconf:saveProfile', profile),
    deleteProfile: profileId => ipcRenderer.invoke('netconf:deleteProfile', profileId),
    selectPrivateKey: () => ipcRenderer.invoke('netconf:selectPrivateKey'),
    testConnection: profile => ipcRenderer.invoke('netconf:testConnection', profile),
    connect: profileId => ipcRenderer.invoke('netconf:connect', profileId),
    disconnect: profileId => ipcRenderer.invoke('netconf:disconnect', profileId),
    getSessionState: profileId => ipcRenderer.invoke('netconf:getSessionState', profileId),
    getSubscriptions: request => ipcRenderer.invoke('netconf:getSubscriptions', request),
    getNotificationHistory: request => ipcRenderer.invoke('netconf:getNotificationHistory', request),
    getNotificationSummary: () => ipcRenderer.invoke('netconf:getNotificationSummary'),
    markNotificationRead: request => ipcRenderer.invoke('netconf:markNotificationRead', request),
    deleteNotificationHistory: request => ipcRenderer.invoke('netconf:deleteNotificationHistory', request),
    clearNotificationHistory: request => ipcRenderer.invoke('netconf:clearNotificationHistory', request),
    requestNotificationAction: request => ipcRenderer.invoke('netconf:requestNotificationAction', request),
    discoverModules: profileId => ipcRenderer.invoke('netconf:discoverModules', profileId),
    downloadModules: request => ipcRenderer.invoke('netconf:downloadModules', request),
    executeOperation: request => ipcRenderer.invoke('netconf:executeOperation', request),
    sendRpc: request => ipcRenderer.invoke('netconf:sendRpc', request),
    cancelOperation: request => ipcRenderer.invoke('netconf:cancelOperation', request),
    saveRpcReply: request => ipcRenderer.invoke('netconf:saveRpcReply', request)
});

// YANG 本地仓库与编译
contextBridge.exposeInMainWorld('yangApi', {
    listModules: query => ipcRenderer.invoke('yang:listModules', query),
    selectFiles: () => ipcRenderer.invoke('yang:selectFiles'),
    selectDirectory: () => ipcRenderer.invoke('yang:selectDirectory'),
    importFiles: request => ipcRenderer.invoke('yang:importFiles', request),
    importDirectory: request => ipcRenderer.invoke('yang:importDirectory', request),
    getCompilerStatus: options => ipcRenderer.invoke('yang:getCompilerStatus', options),
    compile: options => ipcRenderer.invoke('yang:compile', options),
    clearWorkspace: request => ipcRenderer.invoke('yang:clearWorkspace', request),
    getWorkspace: request => ipcRenderer.invoke('yang:getWorkspace', request),
    getSchemaRoots: query => ipcRenderer.invoke('yang:getSchemaRoots', query),
    getSchemaChildren: request => ipcRenderer.invoke('yang:getSchemaChildren', request),
    getSchemaNode: request => ipcRenderer.invoke('yang:getSchemaNode', request),
    validateRpc: request => ipcRenderer.invoke('yang:validateRpc', request),
    getModuleSource: request => ipcRenderer.invoke('yang:getModuleSource', request),
    getDiagnostics: query => ipcRenderer.invoke('yang:getDiagnostics', query),
    getRuntimeState: () => ipcRenderer.invoke('yang:getRuntimeState')
});

contextBridge.exposeInMainWorld('lldpApi', {
    listInterfaces: () => ipcRenderer.invoke('lldp:listInterfaces'),
    start: config => ipcRenderer.invoke('lldp:start', config),
    stop: () => ipcRenderer.invoke('lldp:stop'),
    getState: () => ipcRenderer.invoke('lldp:getState'),
    getNeighborPrefixes: () => ipcRenderer.invoke('lldp:getNeighborPrefixes'),
    clearNeighbors: () => ipcRenderer.invoke('lldp:clearNeighbors')
});

// ntp模块
contextBridge.exposeInMainWorld('ntpApi', {
    saveNtpConfig: config => ipcRenderer.invoke('ntp:saveNtpConfig', config),
    getNtpConfig: () => ipcRenderer.invoke('ntp:getNtpConfig'),
    startNtp: config => ipcRenderer.invoke('ntp:startNtp', config),
    stopNtp: () => ipcRenderer.invoke('ntp:stopNtp'),
    getRequestList: () => ipcRenderer.invoke('ntp:getRequestList'),
    clearRequestHistory: () => ipcRenderer.invoke('ntp:clearRequestHistory')
});

// radius模块
contextBridge.exposeInMainWorld('radiusApi', {
    saveRadiusConfig: config => ipcRenderer.invoke('radius:saveRadiusConfig', config),
    getRadiusConfig: () => ipcRenderer.invoke('radius:getRadiusConfig'),
    startRadius: config => ipcRenderer.invoke('radius:startRadius', config),
    stopRadius: () => ipcRenderer.invoke('radius:stopRadius'),
    getRequestList: () => ipcRenderer.invoke('radius:getRequestList'),
    clearRequestHistory: () => ipcRenderer.invoke('radius:clearRequestHistory'),
    getSessionList: () => ipcRenderer.invoke('radius:getSessionList')
});

// HWTACACS+模块
contextBridge.exposeInMainWorld('hwtacacsApi', {
    saveConfig: config => ipcRenderer.invoke('hwtacacs:saveConfig', config),
    getConfig: () => ipcRenderer.invoke('hwtacacs:getConfig'),
    start: config => ipcRenderer.invoke('hwtacacs:start', config),
    stop: () => ipcRenderer.invoke('hwtacacs:stop'),
    getRequestList: () => ipcRenderer.invoke('hwtacacs:getRequestList'),
    clearRequestHistory: () => ipcRenderer.invoke('hwtacacs:clearRequestHistory'),
    getSessionList: () => ipcRenderer.invoke('hwtacacs:getSessionList')
});

// tftp模块
contextBridge.exposeInMainWorld('tftpApi', {
    saveTftpConfig: config => ipcRenderer.invoke('tftp:saveTftpConfig', config),
    getTftpConfig: () => ipcRenderer.invoke('tftp:getTftpConfig'),
    startTftp: config => ipcRenderer.invoke('tftp:startTftp', config),
    stopTftp: () => ipcRenderer.invoke('tftp:stopTftp'),
    getTransferList: () => ipcRenderer.invoke('tftp:getTransferList'),
    clearTransferHistory: () => ipcRenderer.invoke('tftp:clearTransferHistory')
});

// grpc模块
contextBridge.exposeInMainWorld('grpcApi', {
    startRuntime: () => ipcRenderer.invoke('grpc:startRuntime'),
    stopRuntime: () => ipcRenderer.invoke('grpc:stopRuntime'),
    getRuntimeState: () => ipcRenderer.invoke('grpc:getRuntimeState'),
    getProtoConfig: () => ipcRenderer.invoke('grpc:getProtoConfig'),
    selectProtoFiles: () => ipcRenderer.invoke('grpc:selectProtoFiles'),
    selectProtoDirectory: () => ipcRenderer.invoke('grpc:selectProtoDirectory'),
    compileProtos: payload => ipcRenderer.invoke('grpc:compileProtos', payload),
    getProtoCatalog: () => ipcRenderer.invoke('grpc:getProtoCatalog'),
    clearProtos: () => ipcRenderer.invoke('grpc:clearProtos'),
    getProtoTreeChildren: parentKey => ipcRenderer.invoke('grpc:getProtoTreeChildren', parentKey),
    getProtoNode: key => ipcRenderer.invoke('grpc:getProtoNode', key),
    saveProtoProject: payload => ipcRenderer.invoke('grpc:saveProtoProject', payload),
    listProtoProjects: () => ipcRenderer.invoke('grpc:listProtoProjects'),
    importProtoProject: payload => ipcRenderer.invoke('grpc:importProtoProject', payload),
    exportProtoProject: payload => ipcRenderer.invoke('grpc:exportProtoProject', payload),
    removeProtoProject: payload => ipcRenderer.invoke('grpc:removeProtoProject', payload),
    selectDirectory: payload => ipcRenderer.invoke('grpc:selectDirectory', payload),
    getMessageTemplate: typeName => ipcRenderer.invoke('grpc:getMessageTemplate', typeName),
    saveServerConfig: config => ipcRenderer.invoke('grpc:saveServerConfig', config),
    getServerConfig: () => ipcRenderer.invoke('grpc:getServerConfig'),
    startServer: config => ipcRenderer.invoke('grpc:startServer', config),
    stopServer: () => ipcRenderer.invoke('grpc:stopServer'),
    getServerStatus: () => ipcRenderer.invoke('grpc:getServerStatus'),
    getMessageList: query => ipcRenderer.invoke('grpc:getMessageList', query),
    getMessageDetail: id => ipcRenderer.invoke('grpc:getMessageDetail', id),
    clearMessageHistory: () => ipcRenderer.invoke('grpc:clearMessageHistory'),
    getStreamList: () => ipcRenderer.invoke('grpc:getStreamList'),
    sendStreamMessage: payload => ipcRenderer.invoke('grpc:sendStreamMessage', payload),
    closeStream: payload => ipcRenderer.invoke('grpc:closeStream', payload),
    saveClientConfig: config => ipcRenderer.invoke('grpc:saveClientConfig', config),
    getClientConfig: () => ipcRenderer.invoke('grpc:getClientConfig'),
    clientStartCall: payload => ipcRenderer.invoke('grpc:clientStartCall', payload),
    clientSendMessage: payload => ipcRenderer.invoke('grpc:clientSendMessage', payload),
    clientEndCall: payload => ipcRenderer.invoke('grpc:clientEndCall', payload),
    clientCancelCall: payload => ipcRenderer.invoke('grpc:clientCancelCall', payload),
    getClientCallList: () => ipcRenderer.invoke('grpc:getClientCallList')
});

// syslog模块
contextBridge.exposeInMainWorld('syslogApi', {
    saveSyslogConfig: config => ipcRenderer.invoke('syslog:saveSyslogConfig', config),
    getSyslogConfig: () => ipcRenderer.invoke('syslog:getSyslogConfig'),
    startSyslog: config => ipcRenderer.invoke('syslog:startSyslog', config),
    stopSyslog: () => ipcRenderer.invoke('syslog:stopSyslog'),
    getMessageList: query => ipcRenderer.invoke('syslog:getMessageList', query),
    getMessageDetail: id => ipcRenderer.invoke('syslog:getMessageDetail', id),
    clearMessageHistory: () => ipcRenderer.invoke('syslog:clearMessageHistory')
});

// 依赖本地工具模块
contextBridge.exposeInMainWorld('nativeApi', {
    // 网络信息工具模块
    getNetworkInfo: () => ipcRenderer.invoke('native:getNetworkInfo'),
    manageNetwork: config => ipcRenderer.invoke('native:manageNetwork', config),
    getVlanInterfaces: () => ipcRenderer.invoke('native:getVlanInterfaces'),
    createVlanInterface: config => ipcRenderer.invoke('native:createVlanInterface', config),
    deleteVlanInterface: config => ipcRenderer.invoke('native:deleteVlanInterface', config),
    getRoutes: () => ipcRenderer.invoke('native:getRoutes'),
    manageRoute: config => ipcRenderer.invoke('native:manageRoute', config),

    // 端口监听工具模块
    getListeningPorts: () => ipcRenderer.invoke('native:getListeningPorts'),
    killProcess: pid => ipcRenderer.invoke('native:killProcess', pid)
});
