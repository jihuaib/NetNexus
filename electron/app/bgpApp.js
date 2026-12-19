const { app } = require('electron');
const path = require('path');
const fs = require('fs');
const { successResponse, errorResponse } = require('../utils/responseUtils');
const { resolveWorkerPath } = require('../worker/core/workerPathResolver');
const ProtocolProcessWithPromise = require('../worker/core/protocolProcessWithPromise');
const { PROTOCOL_PROCESS_SERVICES, PROTOCOL_PROCESS_TIMEOUTS } = require('../worker/core/protocolProcessServices');
const logger = require('../log/logger');
const BgpConst = require('../const/bgpConst');
const EventDispatcher = require('../utils/eventDispatcher');
const { getAfiAndSafi } = require('../utils/bgp/bgpUtils');
const { shell } = require('electron');
const { iterateMrtRoutes } = require('../utils/bgp/simulator/bgpMrtImport');
const BgpRoute = require('../worker/bgp/bgpRoute');
const { getMrtExportInfo, exportRouteDatabaseMrt } = require('../utils/bgp/simulator/bgpMrtExport');

const BGP_DATA_DIRECTORY = 'bgp';
const BGP_ROUTE_DATABASE_FILE = 'bgp.sqlite3';
const BGP_ROUTE_IMPORT_BATCH_SIZE = 2000;
const BGP_RUNTIME_CHANGED_EVENT = 'bgp:runtimeChanged';
class BgpApp {
    constructor(ipc, store) {
        this.worker = null;
        this.bgpConfigFileKey = 'bgp-config';
        this.ipv4PeerConfigFileKey = 'ipv4-peer-config';
        this.ipv6PeerConfigFileKey = 'ipv6-peer-config';
        this.ipv4UNCRouteConfigFileKey = 'ipv4-unc-route-config';
        this.ipv4RouteWorkspaceFileKey = 'ipv4-route-workspace';
        this.ipv4LabelRouteConfigFileKey = 'ipv4-label-route-config';
        this.ipv6UNCRouteConfigFileKey = 'ipv6-unc-route-config';
        this.ipv4MvpnRouteConfigFileKey = 'ipv4-mvpn-route-config';
        this.ipv4QpRouteConfigFileKey = 'ipv4-qp-route-config';
        this.ipv6QpRouteConfigFileKey = 'ipv6-qp-route-config';
        this.vpnv4RouteConfigFileKey = 'vpnv4-route-config';
        this.vpnv6RouteConfigFileKey = 'vpnv6-route-config';
        this.evpnRouteConfigFileKey = 'evpn-route-config';
        this.peerChangeHandler = null;
        this.store = store;
        this.eventDispatcher = null;
        this.logLevel = null;
        this.startedAddressFamilies = new Set();
        this.bgpStarting = false;
        this.bgpStopping = false;
        this.routeDatabaseDeleting = false;
        this.routeMrtExporting = false;
        this.pendingDatabaseTerminations = new Set();
        // 注册IPC处理程序
        this.registerHandlers(ipc);
    }

    registerHandlers(ipc) {
        for (const [
            name,
            addressFamily,
            generateType = BgpConst.BGP_REQ_TYPES.GENERATE_VPN_EVPN_ROUTES,
            deleteType = BgpConst.BGP_REQ_TYPES.DELETE_VPN_EVPN_ROUTES
        ] of [
            ['Vpnv4', BgpConst.BGP_ADDR_FAMILY.VPNV4],
            ['Vpnv6', BgpConst.BGP_ADDR_FAMILY.VPNV6],
            ['Evpn', BgpConst.BGP_ADDR_FAMILY.L2VPN_EVPN],
            [
                'LinkState',
                BgpConst.BGP_ADDR_FAMILY.LINK_STATE,
                BgpConst.BGP_REQ_TYPES.GENERATE_LINK_STATE_ROUTES,
                BgpConst.BGP_REQ_TYPES.DELETE_LINK_STATE_ROUTES
            ],
            [
                'LinkStateVpn',
                BgpConst.BGP_ADDR_FAMILY.LINK_STATE_VPN,
                BgpConst.BGP_REQ_TYPES.GENERATE_LINK_STATE_ROUTES,
                BgpConst.BGP_REQ_TYPES.DELETE_LINK_STATE_ROUTES
            ],
            [
                'Ipv4Multicast',
                BgpConst.BGP_ADDR_FAMILY.IPV4_MULTICAST,
                BgpConst.BGP_REQ_TYPES.GENERATE_MULTICAST_ROUTES,
                BgpConst.BGP_REQ_TYPES.DELETE_MULTICAST_ROUTES
            ],
            [
                'Ipv4Unreachability',
                BgpConst.BGP_ADDR_FAMILY.IPV4_UNREACHABILITY,
                BgpConst.BGP_REQ_TYPES.GENERATE_UNREACHABILITY_ROUTES,
                BgpConst.BGP_REQ_TYPES.DELETE_UNREACHABILITY_ROUTES
            ],
            [
                'Ipv6Multicast',
                BgpConst.BGP_ADDR_FAMILY.IPV6_MULTICAST,
                BgpConst.BGP_REQ_TYPES.GENERATE_MULTICAST_ROUTES,
                BgpConst.BGP_REQ_TYPES.DELETE_MULTICAST_ROUTES
            ],
            [
                'Ipv6Unreachability',
                BgpConst.BGP_ADDR_FAMILY.IPV6_UNREACHABILITY,
                BgpConst.BGP_REQ_TYPES.GENERATE_UNREACHABILITY_ROUTES,
                BgpConst.BGP_REQ_TYPES.DELETE_UNREACHABILITY_ROUTES
            ],
            [
                'Ipv4Mdt',
                BgpConst.BGP_ADDR_FAMILY.IPV4_MDT,
                BgpConst.BGP_REQ_TYPES.GENERATE_MULTICAST_ROUTES,
                BgpConst.BGP_REQ_TYPES.DELETE_MULTICAST_ROUTES
            ],
            [
                'Ipv6Mvpn',
                BgpConst.BGP_ADDR_FAMILY.IPV6_MVPN,
                BgpConst.BGP_REQ_TYPES.GENERATE_IPV6_MVPN_ROUTES,
                BgpConst.BGP_REQ_TYPES.DELETE_IPV6_MVPN_ROUTES
            ],
            [
                'Ipv4SrPolicy',
                BgpConst.BGP_ADDR_FAMILY.IPV4_SR_POLICY,
                BgpConst.BGP_REQ_TYPES.GENERATE_IPV4_SR_POLICY_ROUTES,
                BgpConst.BGP_REQ_TYPES.DELETE_IPV4_SR_POLICY_ROUTES
            ],
            [
                'Ipv6SrPolicy',
                BgpConst.BGP_ADDR_FAMILY.IPV6_SR_POLICY,
                BgpConst.BGP_REQ_TYPES.GENERATE_IPV6_SR_POLICY_ROUTES,
                BgpConst.BGP_REQ_TYPES.DELETE_IPV6_SR_POLICY_ROUTES
            ]
        ]) {
            ipc.handle(`bgp:save${name}RouteConfig`, async (_event, config) => {
                try {
                    this.saveRouteConfiguration(addressFamily, { ...config, addressFamily });
                    return successResponse(null, '路由配置已保存');
                } catch (error) {
                    return errorResponse(error.message);
                }
            });
            ipc.handle(`bgp:load${name}RouteConfig`, async () => {
                try {
                    return successResponse(this.loadRouteConfiguration(addressFamily));
                } catch (error) {
                    return errorResponse(error.message);
                }
            });
            ipc.handle(`bgp:generate${name}Routes`, async (_event, config) => {
                try {
                    return await this.persistGeneratedRoutes(
                        { ...config, addressFamily },
                        generateType,
                        '路由生成成功'
                    );
                } catch (error) {
                    return errorResponse(error.message);
                }
            });
            ipc.handle(`bgp:delete${name}Routes`, async (_event, config) => {
                try {
                    return await this.deleteGeneratedRoutes({ ...config, addressFamily }, deleteType, '路由删除成功');
                } catch (error) {
                    return errorResponse(error.message);
                }
            });
        }
        // 配置相关
        ipc.handle('bgp:saveBgpConfig', async (event, config) => this.handleSaveBgpConfig(event, config));
        ipc.handle('bgp:loadBgpConfig', async () => this.handleLoadBgpConfig());
        ipc.handle('bgp:saveIpv4PeerConfig', async (event, config) => this.handleSaveIpv4PeerConfig(event, config));
        ipc.handle('bgp:loadIpv4PeerConfig', async () => this.handleLoadIpv4PeerConfig());
        ipc.handle('bgp:saveIpv6PeerConfig', async (event, config) => this.handleSaveIpv6PeerConfig(event, config));
        ipc.handle('bgp:loadIpv6PeerConfig', async () => this.handleLoadIpv6PeerConfig());
        ipc.handle('bgp:saveIpv4UNCRouteConfig', async (event, config) =>
            this.handleSaveIpv4UNCRouteConfig(event, config)
        );
        ipc.handle('bgp:loadIpv4UNCRouteConfig', async () => this.handleLoadIpv4UNCRouteConfig());
        ipc.handle('bgp:saveIpv4LabelRouteConfig', async (event, config) =>
            this.handleSaveIpv4LabelRouteConfig(event, config)
        );
        ipc.handle('bgp:loadIpv4LabelRouteConfig', async () => this.handleLoadIpv4LabelRouteConfig());
        ipc.handle('bgp:saveIpv6UNCRouteConfig', async (event, config) =>
            this.handleSaveIpv6UNCRouteConfig(event, config)
        );
        ipc.handle('bgp:loadIpv6UNCRouteConfig', async () => this.handleLoadIpv6UNCRouteConfig());

        // bgp
        ipc.handle('bgp:startBgp', async (event, bgpConfigData) => this.handleStartBgp(event, bgpConfigData));
        ipc.handle('bgp:stopBgp', async () => this.handleStopBgp());
        ipc.handle('bgp:getRouteDatabaseInfo', this.handleGetRouteDatabaseInfo.bind(this));
        ipc.handle('bgp:deleteRouteDatabase', this.handleDeleteRouteDatabase.bind(this));
        ipc.handle('bgp:getRouteGroupStates', this.handleGetRouteGroupStates.bind(this));
        ipc.handle('bgp:withdrawRouteGroup', this.handleWithdrawRouteGroup.bind(this));

        // peer
        ipc.handle('bgp:configIpv4Peer', async (event, ipv4PeerConfigData) =>
            this.handleConfigIpv4Peer(event, ipv4PeerConfigData)
        );
        ipc.handle('bgp:configIpv6Peer', async (event, ipv6PeerConfigData) =>
            this.handleConfigIpv6Peer(event, ipv6PeerConfigData)
        );
        ipc.handle('bgp:getPeerInfo', async () => this.handleGetPeerInfo());
        ipc.handle('bgp:deletePeer', async (event, peer) => this.handleDeletePeer(event, peer));
        ipc.handle('bgp:sendRawPacket', async (event, config) => this.handleSendRawPacket(event, config));

        // route
        ipc.handle('bgp:generateIpv4Routes', async (event, config) => this.handleGenerateIpv4Routes(event, config));
        ipc.handle('bgp:generateIpv6Routes', async (event, config) => this.handleGenerateIpv6Routes(event, config));
        ipc.handle('bgp:deleteIpv4Routes', async (event, config) => this.handleDeleteIpv4Routes(event, config));
        ipc.handle('bgp:deleteIpv6Routes', async (event, config) => this.handleDeleteIpv6Routes(event, config));
        ipc.handle('bgp:deleteAllRoutesByFamily', async (event, addressFamily, options) =>
            this.handleDeleteAllRoutesByFamily(event, addressFamily, options)
        );
        ipc.handle('bgp:getRoutes', async (event, addressFamily, page, pageSize, options) =>
            this.handleGetRoutes(event, addressFamily, page, pageSize, options)
        );
        ipc.handle('bgp:getRouteDetail', async (event, addressFamily, route) =>
            this.handleGetRouteDetail(event, addressFamily, route)
        );
        ipc.handle('bgp:exportMrt', this.handleExportMrt.bind(this));

        // qp route
        ipc.handle('bgp:saveIpv4QpRouteConfig', async (event, config) =>
            this.handleSaveIpv4QpRouteConfig(event, config)
        );
        ipc.handle('bgp:loadIpv4QpRouteConfig', async () => this.handleLoadIpv4QpRouteConfig());
        ipc.handle('bgp:saveIpv6QpRouteConfig', async (event, config) =>
            this.handleSaveIpv6QpRouteConfig(event, config)
        );
        ipc.handle('bgp:loadIpv6QpRouteConfig', async () => this.handleLoadIpv6QpRouteConfig());
        ipc.handle('bgp:generateIpv4QpRoutes', async (event, config) => this.handleGenerateIpv4QpRoutes(event, config));
        ipc.handle('bgp:generateIpv6QpRoutes', async (event, config) => this.handleGenerateIpv6QpRoutes(event, config));
        ipc.handle('bgp:deleteIpv4QpRoutes', async (event, config) => this.handleDeleteIpv4QpRoutes(event, config));
        ipc.handle('bgp:deleteIpv6QpRoutes', async (event, config) => this.handleDeleteIpv6QpRoutes(event, config));

        // mvpn route
        ipc.handle('bgp:saveIpv4MvpnRouteConfig', async (event, config) =>
            this.handleSaveIpv4MvpnRouteConfig(event, config)
        );
        ipc.handle('bgp:loadIpv4MvpnRouteConfig', async () => this.handleLoadIpv4MvpnRouteConfig());
        ipc.handle('bgp:generateIpv4MvpnRoutes', async (event, config) =>
            this.handleGenerateIpv4MvpnRoutes(event, config)
        );
        ipc.handle('bgp:deleteIpv4MvpnRoutes', async (event, config) => this.handleDeleteIpv4MvpnRoutes(event, config));

        // RouteViews 导入
        ipc.handle('bgp:selectMrtFile', this.handleSelectMrtFile.bind(this));
        ipc.handle('bgp:importRouteViewsData', this.handleImportRouteViewsData.bind(this));
        ipc.handle('bgp:getInstanceInfo', this.handleGetInstanceInfo.bind(this));
        ipc.handle('bgp:getDefaultMrtFiles', this.handleGetDefaultMrtFiles.bind(this));
        ipc.handle('bgp:openExternal', (event, url) => shell.openExternal(url));
    }

    // 保存配置
    async handleSaveBgpConfig(event, config) {
        try {
            this.store.set(this.bgpConfigFileKey, config);
            return successResponse(null, 'BGP配置文件保存成功');
        } catch (error) {
            logger.error('Error saving Bgp config:', error.message);
            return errorResponse(error.message);
        }
    }

    // 加载配置
    async handleLoadBgpConfig() {
        try {
            const config = this.store.get(this.bgpConfigFileKey);
            if (!config) {
                return successResponse(null, 'BGP配置文件不存在');
            }
            return successResponse(config, 'BGP配置文件加载成功');
        } catch (error) {
            logger.error('Error loading Bgp config:', error.message);
            return errorResponse(error.message);
        }
    }

    // 保存配置
    async handleSaveIpv4PeerConfig(event, config) {
        try {
            this.store.set(this.ipv4PeerConfigFileKey, config);
            return successResponse(null, 'IPv4 Peer配置文件保存成功');
        } catch (error) {
            logger.error('Error saving ipv4 peer config:', error.message);
            return errorResponse(error.message);
        }
    }

    // 加载配置
    async handleLoadIpv4PeerConfig() {
        try {
            const config = this.store.get(this.ipv4PeerConfigFileKey);
            if (!config) {
                return successResponse(null, 'IPv4 Peer配置文件不存在');
            }
            return successResponse(config, 'IPv4 Peer配置文件加载成功');
        } catch (error) {
            logger.error('Error loading ipv4 peer config:', error.message);
            return errorResponse(error.message);
        }
    }

    // 保存配置
    async handleSaveIpv6PeerConfig(event, config) {
        try {
            this.store.set(this.ipv6PeerConfigFileKey, config);
            return successResponse(null, 'IPv6 Peer配置文件保存成功');
        } catch (error) {
            logger.error('Error saving ipv6 peer config:', error.message);
            return errorResponse(error.message);
        }
    }

    // 加载配置
    async handleLoadIpv6PeerConfig() {
        try {
            const config = this.store.get(this.ipv6PeerConfigFileKey);
            if (!config) {
                return successResponse(null, 'IPv6 Peer配置文件不存在');
            }
            return successResponse(config, 'IPv6 Peer配置文件加载成功');
        } catch (error) {
            logger.error('Error loading ipv6 peer config:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleSaveIpv4UNCRouteConfig(event, config) {
        try {
            this.saveRouteConfiguration(BgpConst.BGP_ADDR_FAMILY.IPV4_UNC, config);
            return successResponse(null, 'IPv4 UNC Route配置文件保存成功');
        } catch (error) {
            logger.error('Error saving ipv4 unc route config:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleLoadIpv4UNCRouteConfig() {
        try {
            const config = this.loadRouteConfiguration(BgpConst.BGP_ADDR_FAMILY.IPV4_UNC);
            if (!config) {
                return successResponse(null, 'IPv4 UNC Route配置文件不存在');
            }
            return successResponse(config, 'IPv4 UNC Route配置文件加载成功');
        } catch (error) {
            logger.error('Error loading ipv4 unc route config:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleSaveIpv4LabelRouteConfig(event, config) {
        try {
            this.saveRouteConfiguration(BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST, config);
            return successResponse(null, 'IPv4 Label Route配置文件保存成功');
        } catch (error) {
            logger.error('Error saving ipv4 label route config:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleLoadIpv4LabelRouteConfig() {
        try {
            return successResponse(
                this.loadRouteConfiguration(BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST),
                'IPv4 Label Route配置文件加载成功'
            );
        } catch (error) {
            logger.error('Error loading ipv4 label route config:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleSaveIpv6UNCRouteConfig(event, config) {
        try {
            this.saveRouteConfiguration(BgpConst.BGP_ADDR_FAMILY.IPV6_UNC, config);
            return successResponse(null, 'IPv6 UNC Route配置文件保存成功');
        } catch (error) {
            logger.error('Error saving ipv6 unc route config:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleLoadIpv6UNCRouteConfig() {
        try {
            const config = this.loadRouteConfiguration(BgpConst.BGP_ADDR_FAMILY.IPV6_UNC);
            if (!config) {
                return successResponse(null, 'IPv6 UNC Route配置文件不存在');
            }
            return successResponse(config, 'IPv6 UNC Route配置文件加载成功');
        } catch (error) {
            logger.error('Error loading ipv6 unc route config:', error.message);
            return errorResponse(error.message);
        }
    }

    getBgpRouteDatabasePath() {
        return path.join(app.getPath('userData'), BGP_DATA_DIRECTORY, BGP_ROUTE_DATABASE_FILE);
    }

    getRouteDatabaseArtifacts() {
        const dbPath = this.getBgpRouteDatabasePath();
        return [
            { kind: 'database', path: dbPath },
            { kind: 'wal', path: `${dbPath}-wal` },
            { kind: 'shm', path: `${dbPath}-shm` },
            { kind: 'journal', path: `${dbPath}-journal` }
        ];
    }

    assertRouteDatabaseDirectory() {
        // These managed directories must never redirect deletion outside userData.
        for (const directory of [app.getPath('userData'), path.dirname(this.getBgpRouteDatabasePath())]) {
            try {
                const stats = fs.lstatSync(directory);
                if (!stats.isDirectory() || stats.isSymbolicLink()) {
                    throw new Error(`拒绝访问非普通 BGP 数据库目录：${directory}`);
                }
            } catch (error) {
                if (error.code !== 'ENOENT') throw error;
            }
        }
    }

    getRouteDatabaseInfo() {
        this.assertRouteDatabaseDirectory();
        let totalSize = 0;
        let fileCount = 0;
        for (const artifact of this.getRouteDatabaseArtifacts()) {
            try {
                const stats = fs.lstatSync(artifact.path);
                if (!stats.isFile()) throw new Error(`拒绝访问非普通 BGP 数据库文件：${artifact.path}`);
                totalSize += stats.size;
                fileCount += 1;
            } catch (error) {
                if (error.code !== 'ENOENT') throw error;
            }
        }
        const running = Boolean(this.worker);
        const starting = Boolean(this.bgpStarting);
        const stopping = Boolean(this.bgpStopping || this.pendingDatabaseTerminations?.size);
        const deleting = Boolean(this.routeDatabaseDeleting);
        const exporting = Boolean(this.routeMrtExporting);
        const busy = running || starting || stopping || deleting || exporting;
        return {
            dbPath: this.getBgpRouteDatabasePath(),
            exists: fileCount > 0,
            running,
            starting,
            stopping,
            deleting,
            exporting,
            busy,
            totalSize,
            fileCount,
            canDelete: fileCount > 0 && !busy
        };
    }

    async terminateBgpWorker(worker) {
        if (!this.pendingDatabaseTerminations) this.pendingDatabaseTerminations = new Set();
        this.pendingDatabaseTerminations.add(worker);
        await worker.terminate();
        this.pendingDatabaseTerminations.delete(worker);
    }

    async deleteRouteDatabase() {
        if (this.routeMrtExporting) throw new Error('MRT 正在导出，请稍后再删除数据库');
        if (this.bgpStarting) throw new Error('BGP 服务正在启动，请稍后重试');
        if (this.bgpStopping) throw new Error('BGP 服务正在停止，请稍后重试');
        if (this.worker) throw new Error('请先停止 BGP 服务后再删除数据库');
        if (this.pendingDatabaseTerminations?.size) throw new Error('BGP 进程尚未确认退出，请重启应用后再删除数据库');
        if (this.routeDatabaseDeleting) throw new Error('BGP 数据库正在删除，请勿重复操作');
        this.routeDatabaseDeleting = true;
        try {
            const before = this.getRouteDatabaseInfo();
            const deletedArtifacts = [];
            let reclaimedBytes = 0;
            // Remove the primary file last, retaining it if any sidecar fails.
            const artifacts = this.getRouteDatabaseArtifacts();
            const ordered = [...artifacts.filter(artifact => artifact.kind !== 'database'), artifacts[0]];
            for (const artifact of ordered) {
                try {
                    this.assertRouteDatabaseDirectory();
                    const stats = await fs.promises.lstat(artifact.path);
                    if (!stats.isFile()) throw new Error('拒绝删除非普通 BGP 数据库文件');
                    this.assertRouteDatabaseDirectory();
                    await fs.promises.unlink(artifact.path);
                    deletedArtifacts.push(artifact.kind);
                    reclaimedBytes += stats.size;
                } catch (error) {
                    if (error.code !== 'ENOENT') {
                        throw new Error(`BGP 数据库文件删除失败（${artifact.kind}）：${error.message}`);
                    }
                }
            }
            const after = this.getRouteDatabaseInfo();
            if (after.exists) throw new Error('BGP 数据库文件未能全部删除');
            return {
                ...after,
                deleting: false,
                busy: false,
                canDelete: false,
                deleted: deletedArtifacts.length > 0,
                deletedFileCount: deletedArtifacts.length,
                deletedArtifacts,
                reclaimedBytes: Math.min(reclaimedBytes, before.totalSize)
            };
        } finally {
            this.routeDatabaseDeleting = false;
        }
    }

    async handleGetRouteDatabaseInfo() {
        try {
            return successResponse(this.getRouteDatabaseInfo(), '获取BGP数据库状态成功');
        } catch (error) {
            logger.error('Error getting BGP database info:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleDeleteRouteDatabase() {
        try {
            const result = await this.deleteRouteDatabase();
            return successResponse(result, result.deleted ? 'BGP数据库删除成功' : 'BGP数据库不存在，无需删除');
        } catch (error) {
            logger.error('Error deleting BGP database:', error.message);
            return errorResponse(error.message);
        }
    }

    getRouteConfigStoreKey(addressFamily) {
        switch (addressFamily) {
            case BgpConst.BGP_ADDR_FAMILY.IPV4_SR_POLICY:
                return 'ipv4-sr-policy-route-config';
            case BgpConst.BGP_ADDR_FAMILY.IPV6_SR_POLICY:
                return 'ipv6-sr-policy-route-config';
            case BgpConst.BGP_ADDR_FAMILY.VPNV4:
                return this.vpnv4RouteConfigFileKey;
            case BgpConst.BGP_ADDR_FAMILY.VPNV6:
                return this.vpnv6RouteConfigFileKey;
            case BgpConst.BGP_ADDR_FAMILY.L2VPN_EVPN:
                return this.evpnRouteConfigFileKey;
            case BgpConst.BGP_ADDR_FAMILY.LINK_STATE:
                return 'link-state-route-config';
            case BgpConst.BGP_ADDR_FAMILY.LINK_STATE_VPN:
                return 'link-state-vpn-route-config';
            case BgpConst.BGP_ADDR_FAMILY.IPV4_UNC:
                return this.ipv4UNCRouteConfigFileKey;
            case BgpConst.BGP_ADDR_FAMILY.IPV6_UNC:
                return this.ipv6UNCRouteConfigFileKey;
            case BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST:
                return this.ipv4LabelRouteConfigFileKey;
            case BgpConst.BGP_ADDR_FAMILY.IPV4_MULTICAST:
                return 'ipv4-multicast-route-config';
            case BgpConst.BGP_ADDR_FAMILY.IPV4_UNREACHABILITY:
                return 'ipv4-unreachability-route-config';
            case BgpConst.BGP_ADDR_FAMILY.IPV6_MULTICAST:
                return 'ipv6-multicast-route-config';
            case BgpConst.BGP_ADDR_FAMILY.IPV6_UNREACHABILITY:
                return 'ipv6-unreachability-route-config';
            case BgpConst.BGP_ADDR_FAMILY.IPV4_MDT:
                return 'ipv4-mdt-route-config';
            case BgpConst.BGP_ADDR_FAMILY.IPV4_MVPN:
                return this.ipv4MvpnRouteConfigFileKey;
            case BgpConst.BGP_ADDR_FAMILY.IPV6_MVPN:
                return 'ipv6-mvpn-route-config';
            case BgpConst.BGP_ADDR_FAMILY.IPV4_QP:
                return this.ipv4QpRouteConfigFileKey;
            case BgpConst.BGP_ADDR_FAMILY.IPV6_QP:
                return this.ipv6QpRouteConfigFileKey;
            default:
                return null;
        }
    }

    getRouteWorkspaceStoreKey(addressFamily) {
        return {
            [BgpConst.BGP_ADDR_FAMILY.IPV4_UNC]: 'ipv4-unc-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST]: 'ipv4-label-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.VPNV4]: 'vpnv4-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.VPNV6]: 'vpnv6-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.L2VPN_EVPN]: 'evpn-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.LINK_STATE]: 'link-state-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.LINK_STATE_VPN]: 'link-state-vpn-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.IPV4_SR_POLICY]: 'ipv4-sr-policy-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.IPV6_SR_POLICY]: 'ipv6-sr-policy-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.IPV6_UNC]: 'ipv6-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.IPV4_QP]: 'ipv4-qp-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.IPV6_QP]: 'ipv6-qp-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.IPV4_MULTICAST]: 'ipv4-multicast-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.IPV4_UNREACHABILITY]: 'ipv4-unreachability-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.IPV6_MULTICAST]: 'ipv6-multicast-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.IPV6_UNREACHABILITY]: 'ipv6-unreachability-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.IPV4_MDT]: 'ipv4-mdt-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.IPV4_MVPN]: 'ipv4-mvpn-route-workspace',
            [BgpConst.BGP_ADDR_FAMILY.IPV6_MVPN]: 'ipv6-mvpn-route-workspace'
        }[addressFamily];
    }

    filterIpv4RouteWorkspace(routeWorkspace, addressFamily) {
        if (!routeWorkspace || !Array.isArray(routeWorkspace.groups)) return null;
        const groups = routeWorkspace.groups.filter(
            group =>
                group?.config &&
                Number(group.config.addressFamily ?? BgpConst.BGP_ADDR_FAMILY.IPV4_UNC) === Number(addressFamily)
        );
        return {
            ...routeWorkspace,
            groups,
            activeGroupId: groups.some(group => group.id === routeWorkspace.activeGroupId)
                ? routeWorkspace.activeGroupId
                : (groups[0]?.id ?? null)
        };
    }

    preserveLegacyIpv4LabelConfig() {
        const legacyConfig = this.store.get(this.ipv4UNCRouteConfigFileKey);
        if (
            Number(legacyConfig?.addressFamily) === BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST &&
            this.store.get(this.ipv4LabelRouteConfigFileKey) === undefined
        ) {
            this.store.set(this.ipv4LabelRouteConfigFileKey, legacyConfig);
        }
    }

    saveRouteConfiguration(addressFamily, config) {
        const { routeWorkspace, ...routeConfig } = config;
        const workspaceKey = this.getRouteWorkspaceStoreKey(addressFamily);
        if ([BgpConst.BGP_ADDR_FAMILY.IPV4_UNC, BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST].includes(addressFamily)) {
            if (addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_UNC) this.preserveLegacyIpv4LabelConfig();
            const workspace = this.filterIpv4RouteWorkspace(routeWorkspace, addressFamily);
            if (workspace?.groups.length) this.store.set(workspaceKey, workspace);
            this.store.set(this.getRouteConfigStoreKey(addressFamily), { ...routeConfig, addressFamily });
        } else {
            if (routeWorkspace && workspaceKey) this.store.set(workspaceKey, routeWorkspace);
            this.store.set(this.getRouteConfigStoreKey(addressFamily), routeConfig);
        }
    }

    loadRouteConfiguration(addressFamily) {
        let config = this.store.get(this.getRouteConfigStoreKey(addressFamily));
        let routeWorkspace = this.store.get(this.getRouteWorkspaceStoreKey(addressFamily));
        if ([BgpConst.BGP_ADDR_FAMILY.IPV4_UNC, BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST].includes(addressFamily)) {
            // Older mixed pages could save a Label draft under the UNC flat-config key.
            if (!config && addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST) {
                const legacyConfig = this.store.get(this.ipv4UNCRouteConfigFileKey);
                if (Number(legacyConfig?.addressFamily) === addressFamily) config = legacyConfig;
            }
            if (config && Number(config.addressFamily ?? BgpConst.BGP_ADDR_FAMILY.IPV4_UNC) !== addressFamily)
                config = null;
            routeWorkspace = this.filterIpv4RouteWorkspace(
                routeWorkspace ?? this.store.get(this.ipv4RouteWorkspaceFileKey),
                addressFamily
            );
        }
        return routeWorkspace ? { ...config, routeWorkspace } : config;
    }

    getStartedAddressFamiliesFromConfig(config) {
        return new Set((Array.isArray(config?.addressFamily) ? config.addressFamily : []).map(item => Number(item)));
    }

    isAddressFamilyStarted(addressFamily) {
        return this.startedAddressFamilies.has(Number(addressFamily));
    }

    saveLastRouteConfig(config) {
        const key = this.getRouteConfigStoreKey(config?.addressFamily);
        if (key) {
            if (config.addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_UNC) this.preserveLegacyIpv4LabelConfig();
            this.store.set(key, config);
        }
    }

    getRouteRuntimeError(addressFamily) {
        if (!this.worker) {
            return 'bgp协议没有运行';
        }

        if (addressFamily && !this.isAddressFamilyStarted(addressFamily)) {
            return '地址族未启动，请先在BGP配置中使能该地址族';
        }

        return null;
    }

    emitRuntimeChanged(running) {
        this.eventDispatcher?.emit(BGP_RUNTIME_CHANGED_EVENT, {
            running: Boolean(running),
            addressFamilies: running ? Array.from(this.startedAddressFamilies) : []
        });
    }

    cleanupBgpRuntime(worker) {
        if (this.worker !== worker) return false;

        this.worker = null;
        this.startedAddressFamilies.clear();
        this.emitRuntimeChanged(false);
        this.eventDispatcher?.cleanup();
        this.eventDispatcher = null;
        return true;
    }

    async persistGeneratedRoutes(config, reqType, successMsg) {
        this.saveLastRouteConfig(config);
        if (config?.groupId !== undefined && (this.bgpStarting || this.bgpStopping)) {
            return errorResponse('BGP正在启动或停止，请完成后重试');
        }
        const runtimeError = this.getRouteRuntimeError(config?.addressFamily);
        if (runtimeError) {
            logger.error(`${successMsg}失败: ${runtimeError}`);
            return errorResponse(runtimeError);
        }

        const workerResult = await this.worker.sendRequest(reqType, config);
        const result = workerResult.data || {};

        return successResponse(
            {
                added: result.added ?? 0,
                updated: result.updated ?? 0,
                unchanged: result.unchanged ?? 0,
                deleted: result.deleted ?? 0,
                total: result.total ?? 0
            },
            workerResult.msg || successMsg
        );
    }

    normalizeImportedUnicastRouteDefaults(addressFamily, routes) {
        const normalizedAddressFamily = Number(addressFamily);
        if (
            normalizedAddressFamily !== BgpConst.BGP_ADDR_FAMILY.IPV4_UNC &&
            normalizedAddressFamily !== BgpConst.BGP_ADDR_FAMILY.IPV6_UNC
        ) {
            return routes;
        }

        return (routes || []).map(route => ({
            ...route,
            rd: BgpRoute.normalizeRd(route.rd),
            pathId: BgpRoute.normalizePathId(route.pathId)
        }));
    }

    async deleteGeneratedRoutes(config, reqType, successMsg) {
        const runtimeError = this.getRouteRuntimeError(config?.addressFamily);
        if (runtimeError) {
            logger.error(`${successMsg}失败: ${runtimeError}`);
            return errorResponse(runtimeError);
        }

        const workerResult = await this.worker.sendRequest(reqType, config);
        const result = workerResult.data || {};

        return successResponse(
            { deleted: result.deleted ?? 0, total: result.total ?? 0 },
            workerResult.msg || successMsg
        );
    }

    async handleDeletePeer(event, peer) {
        try {
            if (null === this.worker) {
                logger.error('bgp协议没有运行');
                return errorResponse('bgp协议没有运行');
            }

            logger.info(`delete peer: ${JSON.stringify(peer)}`);

            const result = await this.worker.sendRequest(BgpConst.BGP_REQ_TYPES.DELETE_PEER, peer);
            return successResponse(null, result.msg);
        } catch (error) {
            logger.error('Error deleting peer:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleConfigIpv4Peer(event, ipv4PeerConfigData) {
        try {
            if (null === this.worker) {
                logger.error(`bgp协议没有启动`);
                return errorResponse('bgp协议没有启动');
            }

            logger.info(`ipv4 peer config: ${JSON.stringify(ipv4PeerConfigData)}`);

            const result = await this.worker.sendRequest(BgpConst.BGP_REQ_TYPES.CONFIG_IPV4_PEER, ipv4PeerConfigData);

            // 这里肯定是启动成功了，如果失败，会抛出异常
            logger.info(`ipv4 config peer成功 result: ${JSON.stringify(result)}`);

            return successResponse(null, result.msg);
        } catch (error) {
            logger.error(`ipv4 Error config Peer:`, error.message);
            return errorResponse(error.message);
        }
    }

    async handleConfigIpv6Peer(event, ipv6PeerConfigData) {
        try {
            if (null === this.worker) {
                logger.error(`bgp协议没有启动`);
                return errorResponse('bgp协议没有启动');
            }

            logger.info(`ipv6 peer config: ${JSON.stringify(ipv6PeerConfigData)}`);

            const result = await this.worker.sendRequest(BgpConst.BGP_REQ_TYPES.CONFIG_IPV6_PEER, ipv6PeerConfigData);

            // 这里肯定是启动成功了，如果失败，会抛出异常
            logger.info(`ipv6 config peer成功 result: ${JSON.stringify(result)}`);

            return successResponse(null, result.msg);
        } catch (error) {
            logger.error(`ipv6 Error config Peer:`, error.message);
            return errorResponse(error.message);
        }
    }

    async handleStartBgp(event, bgpConfigData) {
        if (this.routeDatabaseDeleting) return errorResponse('BGP数据库正在删除，请稍后重试');
        if (this.bgpStarting) return errorResponse('BGP 服务正在启动，请稍后重试');
        if (this.bgpStopping) return errorResponse('BGP 服务正在停止，请稍后重试');
        if (this.pendingDatabaseTerminations?.size) return errorResponse('BGP 进程尚未确认退出，请重启应用后再启动');
        if (this.worker) return errorResponse('bgp协议已经启动');
        this.bgpStarting = true;
        try {
            const webContents = event.sender;
            logger.info(`${JSON.stringify(bgpConfigData)}`);
            const startedAddressFamilies = this.getStartedAddressFamiliesFromConfig(bgpConfigData);
            // 获取日志级别配置
            if (this.logLevel) {
                bgpConfigData.logLevel = this.logLevel;
            }

            const workerPath = resolveWorkerPath('bgp/bgpWorker.js');

            const processFactory = new ProtocolProcessWithPromise(workerPath, {
                serviceName: PROTOCOL_PROCESS_SERVICES.BGP,
                onExit: (_code, client, exit = {}) => {
                    this.pendingDatabaseTerminations?.delete(client);
                    if (exit.expected) return;
                    this.cleanupBgpRuntime(client);
                }
            });
            this.worker = processFactory.createLongRunningProcess();

            // 设置事件发送器的 webContents
            this.eventDispatcher = new EventDispatcher();
            this.eventDispatcher.setWebContents(webContents);

            // 定义事件处理函数
            this.peerChangeHandler = data => {
                this.eventDispatcher.emit('bgp:peerChange', successResponse(data.data));
            };

            // 注册事件监听器，处理来自worker的事件通知
            this.worker.addEventListener(BgpConst.BGP_EVT_TYPES.BGP_PEER_CHANGE, this.peerChangeHandler);

            const result = await this.worker.sendRequest(BgpConst.BGP_REQ_TYPES.START_BGP, {
                ...bgpConfigData,
                routeDatabasePath: this.getBgpRouteDatabasePath()
            });
            this.startedAddressFamilies = startedAddressFamilies;
            this.emitRuntimeChanged(true);

            // 这里肯定是启动成功了，如果失败，会抛出异常
            logger.info(`bgp启动成功 result: ${JSON.stringify(result)}`);
            return successResponse(null, result.msg);
        } catch (error) {
            logger.error('Error starting BGP:', error.message);
            const worker = this.worker;
            let terminationError = null;
            try {
                if (worker) {
                    worker.removeEventListener(BgpConst.BGP_EVT_TYPES.BGP_PEER_CHANGE, this.peerChangeHandler);
                    await this.terminateBgpWorker(worker);
                }
            } catch (cleanupError) {
                terminationError = cleanupError;
                logger.error(
                    'Error terminating BGP process after start failure:',
                    cleanupError.message || cleanupError
                );
            } finally {
                this.cleanupBgpRuntime(worker);
            }
            return errorResponse((terminationError || error).message || terminationError || error);
        } finally {
            this.bgpStarting = false;
        }
    }

    async handleStopBgp() {
        if (this.bgpStarting) return errorResponse('BGP 服务正在启动，请稍后重试');
        if (this.bgpStopping) return errorResponse('BGP 服务正在停止，请稍后重试');
        const worker = this.worker;
        if (null === worker) {
            logger.error('BGP未启动');
            return errorResponse('BGP未启动');
        }

        this.bgpStopping = true;
        try {
            let response;
            try {
                const result = await worker.sendRequest(BgpConst.BGP_REQ_TYPES.STOP_BGP, null, {
                    timeoutMs: PROTOCOL_PROCESS_TIMEOUTS.STOP
                });
                response = successResponse(null, result.msg);
            } catch (error) {
                logger.error('Error stopping BGP:', error.message);
                response = errorResponse(error.message);
            }

            let terminationError = null;
            try {
                // 移除事件监听器
                worker.removeEventListener(BgpConst.BGP_EVT_TYPES.BGP_PEER_CHANGE, this.peerChangeHandler);
                await this.terminateBgpWorker(worker);
            } catch (error) {
                terminationError = error;
                logger.error('Error terminating BGP process:', error.message || error);
            } finally {
                this.cleanupBgpRuntime(worker);
            }
            return terminationError ? errorResponse(terminationError.message || terminationError) : response;
        } finally {
            this.bgpStopping = false;
        }
    }

    async handleGetRouteGroupStates() {
        if (this.bgpStarting || this.bgpStopping) return errorResponse('BGP正在启动或停止，请完成后重试');
        const runtimeError = this.getRouteRuntimeError();
        if (runtimeError) return errorResponse(runtimeError);
        try {
            const result = await this.worker.sendRequest(BgpConst.BGP_REQ_TYPES.GET_ROUTE_GROUP_STATES, null);
            return successResponse(result.data, result.msg);
        } catch (error) {
            return errorResponse(error.message);
        }
    }

    async handleWithdrawRouteGroup(_event, config) {
        if (this.bgpStarting || this.bgpStopping) return errorResponse('BGP正在启动或停止，请完成后重试');
        const runtimeError = this.getRouteRuntimeError();
        if (runtimeError) return errorResponse(runtimeError);
        try {
            const result = await this.worker.sendRequest(BgpConst.BGP_REQ_TYPES.WITHDRAW_ROUTE_GROUP, config);
            return successResponse(result.data, result.msg);
        } catch (error) {
            return errorResponse(error.message);
        }
    }

    async handleGetInstanceInfo() {
        if (!this.worker) {
            return errorResponse('BGP worker is not running');
        }
        try {
            const result = await this.worker.sendRequest(BgpConst.BGP_REQ_TYPES.GET_INSTANCE_INFO, null);
            return successResponse(result.data, '实例信息查询成功');
        } catch (error) {
            logger.error(`Error getting instance info: ${error}`);
            return errorResponse(error.message);
        }
    }

    async handleGetPeerInfo() {
        if (null === this.worker) {
            return successResponse({}, 'bgp协议没有运行');
        }

        try {
            const result = await this.worker.sendRequest(BgpConst.BGP_REQ_TYPES.GET_PEER_INFO, null);
            logger.info(`获取Peer信息成功 result: ${JSON.stringify(result)}`);
            return successResponse(result.data, '获取Peer信息成功');
        } catch (error) {
            logger.error('Error getting peer info:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleSendRawPacket(_event, config) {
        if (!this.worker) {
            return errorResponse('BGP未启动，原始报文只能在会话 Established 后发送');
        }

        try {
            const result = await this.worker.sendRequest(BgpConst.BGP_REQ_TYPES.SEND_RAW_PACKET, config);
            return successResponse(result.data, result.msg || '原始报文发送成功');
        } catch (error) {
            logger.error('Error sending raw BGP packet:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleGenerateIpv4Routes(event, config) {
        try {
            logger.info(`${JSON.stringify(config)}`);
            return await this.persistGeneratedRoutes(
                config,
                BgpConst.BGP_REQ_TYPES.GENERATE_IPV4_ROUTES,
                '路由生成成功'
            );
        } catch (error) {
            logger.error('Error generating ipv4 routes:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleGenerateIpv6Routes(event, config) {
        try {
            logger.info(`${JSON.stringify(config)}`);
            return await this.persistGeneratedRoutes(
                config,
                BgpConst.BGP_REQ_TYPES.GENERATE_IPV6_ROUTES,
                '路由生成成功'
            );
        } catch (error) {
            logger.error('Error generating ipv6 routes:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleDeleteIpv4Routes(event, config) {
        try {
            logger.info(`${JSON.stringify(config)}`);
            return await this.deleteGeneratedRoutes(config, BgpConst.BGP_REQ_TYPES.DELETE_IPV4_ROUTES, '路由删除成功');
        } catch (error) {
            logger.error('Error deleting ipv4 routes:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleDeleteIpv6Routes(event, config) {
        try {
            logger.info(`${JSON.stringify(config)}`);
            return await this.deleteGeneratedRoutes(config, BgpConst.BGP_REQ_TYPES.DELETE_IPV6_ROUTES, '路由删除成功');
        } catch (error) {
            logger.error('Error deleting ipv6 routes:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleGetRoutes(event, addressFamily, page, pageSize, options = {}) {
        try {
            const runtimeError = this.getRouteRuntimeError(addressFamily);
            if (runtimeError) return errorResponse(runtimeError);

            logger.info(`addressFamily: ${addressFamily}, page: ${page}, pageSize: ${pageSize}`);
            const result = await this.worker.sendRequest(BgpConst.BGP_REQ_TYPES.GET_ROUTES, {
                addressFamily,
                page,
                pageSize,
                ...(options && typeof options === 'object' ? options : {})
            });
            logger.info(`获取路由列表成功 result: ${JSON.stringify(result)}`);
            return successResponse(result.data, '获取路由信息成功');
        } catch (error) {
            logger.error('Error getting routes:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleGetRouteDetail(event, addressFamily, route) {
        try {
            const runtimeError = this.getRouteRuntimeError(addressFamily);
            if (runtimeError) return errorResponse(runtimeError);

            const result = await this.worker.sendRequest(BgpConst.BGP_REQ_TYPES.GET_ROUTE_DETAIL, {
                addressFamily,
                route
            });
            return successResponse(result.data, result.msg || '获取路由详情成功');
        } catch (error) {
            logger.error('Error getting route detail:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleDeleteAllRoutesByFamily(event, addressFamily, options = {}) {
        try {
            const runtimeError = this.getRouteRuntimeError(addressFamily);
            if (runtimeError) {
                logger.error(`删除全部路由失败: ${runtimeError}`);
                return errorResponse(runtimeError);
            }

            logger.info(`Deleting all routes for address family: ${addressFamily}`);
            const workerResult = await this.worker.sendRequest(BgpConst.BGP_REQ_TYPES.DELETE_ALL_ROUTES_BY_FAMILY, {
                addressFamily,
                ...(options && typeof options === 'object' ? options : {})
            });
            const result = workerResult.data || {};

            return successResponse(
                { deleted: result.deleted ?? 0, total: result.total ?? 0 },
                workerResult.msg || '成功删除所有路由'
            );
        } catch (error) {
            logger.error('Error deleting all routes by family:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleSaveIpv4MvpnRouteConfig(event, config) {
        try {
            const addressFamily = BgpConst.BGP_ADDR_FAMILY.IPV4_MVPN;
            this.saveRouteConfiguration(addressFamily, { ...config, addressFamily });
            return successResponse(null, 'IPv4-MVPN路由配置文件保存成功');
        } catch (error) {
            logger.error('Error saving ipv4 mvpn route config:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleLoadIpv4MvpnRouteConfig() {
        try {
            const config = this.loadRouteConfiguration(BgpConst.BGP_ADDR_FAMILY.IPV4_MVPN);
            if (!config) {
                return successResponse(null, 'IPv4-MVPN路由配置文件不存在');
            }
            return successResponse(config, 'IPv4-MVPN路由配置文件加载成功');
        } catch (error) {
            logger.error('Error loading ipv4 mvpn route config:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleGenerateIpv4MvpnRoutes(event, config) {
        try {
            logger.info(`${JSON.stringify(config)}`);
            return await this.persistGeneratedRoutes(
                { ...config, addressFamily: BgpConst.BGP_ADDR_FAMILY.IPV4_MVPN },
                BgpConst.BGP_REQ_TYPES.GENERATE_IPV4_MVPN_ROUTES,
                'IPv4-MVPN路由生成成功'
            );
        } catch (error) {
            logger.error('Error generating ipv4 mvpn routes:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleDeleteIpv4MvpnRoutes(event, config) {
        try {
            logger.info(`${JSON.stringify(config)}`);
            return await this.deleteGeneratedRoutes(
                { ...config, addressFamily: BgpConst.BGP_ADDR_FAMILY.IPV4_MVPN },
                BgpConst.BGP_REQ_TYPES.DELETE_IPV4_MVPN_ROUTES,
                'IPv4-MVPN路由删除成功'
            );
        } catch (error) {
            logger.error('Error deleting ipv4 mvpn routes:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleSaveIpv4QpRouteConfig(event, config) {
        try {
            this.saveRouteConfiguration(BgpConst.BGP_ADDR_FAMILY.IPV4_QP, config);
            return successResponse(null, 'IPv4 QP Route配置文件保存成功');
        } catch (error) {
            logger.error('Error saving ipv4 qp route config:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleLoadIpv4QpRouteConfig() {
        try {
            const config = this.loadRouteConfiguration(BgpConst.BGP_ADDR_FAMILY.IPV4_QP);
            if (!config) {
                return successResponse(null, 'IPv4 QP Route配置文件不存在');
            }
            return successResponse(config, 'IPv4 QP Route配置文件加载成功');
        } catch (error) {
            logger.error('Error loading ipv4 qp route config:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleSaveIpv6QpRouteConfig(event, config) {
        try {
            this.saveRouteConfiguration(BgpConst.BGP_ADDR_FAMILY.IPV6_QP, config);
            return successResponse(null, 'IPv6 QP Route配置文件保存成功');
        } catch (error) {
            logger.error('Error saving ipv6 qp route config:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleLoadIpv6QpRouteConfig() {
        try {
            const config = this.loadRouteConfiguration(BgpConst.BGP_ADDR_FAMILY.IPV6_QP);
            if (!config) {
                return successResponse(null, 'IPv6 QP Route配置文件不存在');
            }
            return successResponse(config, 'IPv6 QP Route配置文件加载成功');
        } catch (error) {
            logger.error('Error loading ipv6 qp route config:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleGenerateIpv4QpRoutes(event, config) {
        try {
            return await this.persistGeneratedRoutes(
                config,
                BgpConst.BGP_REQ_TYPES.GENERATE_IPV4_QP_ROUTES,
                'QP路由生成成功'
            );
        } catch (error) {
            logger.error('Error generating ipv4 qp routes:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleGenerateIpv6QpRoutes(event, config) {
        try {
            return await this.persistGeneratedRoutes(
                config,
                BgpConst.BGP_REQ_TYPES.GENERATE_IPV6_QP_ROUTES,
                'QP路由生成成功'
            );
        } catch (error) {
            logger.error('Error generating ipv6 qp routes:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleDeleteIpv4QpRoutes(event, config) {
        try {
            return await this.deleteGeneratedRoutes(
                config,
                BgpConst.BGP_REQ_TYPES.DELETE_IPV4_QP_ROUTES,
                'QP路由删除成功',
                { requireBsid: false }
            );
        } catch (error) {
            logger.error('Error deleting ipv4 qp routes:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleDeleteIpv6QpRoutes(event, config) {
        try {
            return await this.deleteGeneratedRoutes(
                config,
                BgpConst.BGP_REQ_TYPES.DELETE_IPV6_QP_ROUTES,
                'QP路由删除成功',
                { requireBsid: false }
            );
        } catch (error) {
            logger.error('Error deleting ipv6 qp routes:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleExportMrt(_event, options = {}) {
        if (this.routeDatabaseDeleting) return errorResponse('BGP 数据库正在删除，请稍后重试');
        if (this.routeMrtExporting) return errorResponse('MRT 正在导出，请稍后重试');
        this.routeMrtExporting = true;
        try {
            if (!options || typeof options !== 'object' || Array.isArray(options)) throw new Error('MRT 导出参数无效');
            const selection = {
                dbPath: this.getBgpRouteDatabasePath(),
                addressFamily: Number(options.addressFamily),
                ...(options.groupId !== undefined ? { groupId: options.groupId } : {})
            };
            const info = getMrtExportInfo(selection);
            const { dialog } = require('electron');
            const familyName = info.addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV6_UNC ? 'ipv6' : 'ipv4';
            const result = await dialog.showSaveDialog({
                title: '导出 MRT 路由',
                defaultPath: path.join(app.getPath('downloads'), `bgp-${familyName}-${Date.now()}.mrt`),
                filters: [{ name: 'MRT 路由文件', extensions: ['mrt'] }]
            });
            if (result.canceled || !result.filePath) return successResponse({ canceled: true }, '已取消导出');
            const bgpConfig = this.store.get(this.bgpConfigFileKey) || {};
            const peers = await this.handleGetPeerInfo();
            const familyPeers = peers.status === 'success' ? peers.data?.[selection.addressFamily] || [] : [];
            const peer = familyPeers.find(item => item.peerState === 'Established') || familyPeers[0];
            const routerId = peer?.routerId || bgpConfig.routerId || '0.0.0.0';
            const localIp = peer?.localIp && peer.localIp !== 'N/A' ? peer.localIp : routerId;
            const filePath = result.filePath.toLowerCase().endsWith('.mrt')
                ? result.filePath
                : `${result.filePath}.mrt`;
            const exported = await exportRouteDatabaseMrt({
                ...selection,
                filePath,
                routerId,
                localAs: peer?.localAs ?? bgpConfig.localAs ?? 0,
                localIp
            });
            return successResponse(exported, `已导出 ${exported.routeCount} 条 MRT 路由`);
        } catch (error) {
            logger.error('Error exporting MRT routes:', error.message);
            return errorResponse(error.message);
        } finally {
            this.routeMrtExporting = false;
        }
    }

    async handleSelectMrtFile(_event) {
        const { dialog } = require('electron');
        const result = await dialog.showOpenDialog({
            properties: ['openFile'],
            filters: [
                { name: 'MRT Files', extensions: ['gz', 'mrt'] },
                { name: 'All Files', extensions: ['*'] }
            ]
        });

        if (result.canceled || result.filePaths.length === 0) {
            return successResponse(null, '取消选择');
        }

        return successResponse(result.filePaths[0]);
    }

    async handleImportRouteViewsData(event, filePath, limit, addressFamily) {
        try {
            const runtimeError = this.getRouteRuntimeError(addressFamily);
            if (runtimeError) {
                logger.error(`RouteViews导入路由失败: ${runtimeError}`);
                return errorResponse(runtimeError);
            }

            logger.info(`Importing MRT file: ${filePath}, limit: ${limit}, AF: ${addressFamily}`);
            const { afi, safi } = getAfiAndSafi(addressFamily);

            let imported = 0;
            let added = 0;
            let updated = 0;
            let unchanged = 0;
            let total = 0;
            let routes = [];

            const flush = async () => {
                if (routes.length === 0) {
                    return;
                }
                const batch = this.normalizeImportedUnicastRouteDefaults(addressFamily, routes);
                routes = [];
                const workerResult = await this.worker.sendRequest(BgpConst.BGP_REQ_TYPES.IMPORT_ROUTES, {
                    addressFamily,
                    routes: batch,
                    announce: true
                });
                const stats = workerResult.data || {};
                imported += batch.length;
                added += stats.added ?? stats.inserted ?? 0;
                updated += stats.updated ?? 0;
                unchanged += stats.unchanged ?? 0;
                total = stats.total ?? total;
            };

            for await (const route of iterateMrtRoutes(
                filePath,
                limit,
                afi,
                msg => logger.info(`MRT Progress: ${msg}`),
                safi
            )) {
                routes.push({
                    ...route,
                    addressFamily
                });
                if (routes.length >= BGP_ROUTE_IMPORT_BATCH_SIZE) {
                    await flush();
                }
            }
            await flush();

            if (!imported) {
                const familyName = afi === BgpConst.BGP_AFI_TYPE.AFI_IPV6 ? 'IPv6' : 'IPv4';
                const nlriName = safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST ? ' Label' : '';
                return errorResponse(`MRT 文件中没有可导入的 ${familyName}${nlriName} 路由，请检查地址族和文件格式`);
            }

            return successResponse(
                { imported, added, updated, unchanged, total },
                `已导入 ${imported} 条 MRT 路由（新增 ${added}，更新 ${updated}，未变化 ${unchanged}）`
            );
        } catch (error) {
            logger.error('Error importing MRT data:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleGetDefaultMrtFiles() {
        const fs = require('fs').promises;

        try {
            const defaultMrtFile = path.join(__dirname, '../../scripts/test-data/test_routes_100.mrt');

            logger.info(`Loading default MRT file: ${defaultMrtFile}`);

            try {
                await fs.access(defaultMrtFile);
            } catch (err) {
                logger.warn(`Default MRT file not found: ${defaultMrtFile}`);
                return successResponse([]);
            }

            const stats = await fs.stat(defaultMrtFile);
            const fileList = stats.isFile()
                ? [
                      {
                          name: path.basename(defaultMrtFile),
                          size: stats.size,
                          path: defaultMrtFile
                      }
                  ]
                : [];

            logger.info(`Found ${fileList.length} default MRT file`);
            return successResponse(fileList);
        } catch (error) {
            logger.error('Error getting default MRT files:', error.message);
            return errorResponse(error.message);
        }
    }

    getBgpRunning() {
        return null !== this.worker;
    }
}

module.exports = BgpApp;
