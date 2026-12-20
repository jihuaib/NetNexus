const net = require('net');
const ipaddr = require('ipaddr.js');
const util = require('util');
const { OPTIONAL_TRANSITIVE, MAX_AS2, NO_ADVERTISE } = require('../../utils/bgp/bgpWire');
const BgpConst = require('../../const/bgpConst');
const MAX_PORT = 65535;
const COMMUNITY_HALF_BITS = 16;
const COMMUNITY_HALF_MASK = 0xffff;
const NO_ADVERTISE_TEXT = `${NO_ADVERTISE >>> COMMUNITY_HALF_BITS}:${NO_ADVERTISE & COMMUNITY_HALF_MASK}`;
const {
    forEachGeneratedRouteIp,
    validateQpIpGenerationMode
} = require('../../utils/bgp/simulator/bgpRouteIpGenerator');
const { getAfiAndSafi, getAddrFamilyType, getAddressFamilyFlag } = require('../../utils/bgp/bgpUtils');
const logger = require('../../log/logger');
const WorkerMessageHandler = require('../core/workerMessageHandler');
const BgpSession = require('./bgpSession');
const BgpInstance = require('./bgpInstance');
const CommonUtils = require('../../utils/commonUtils');
const { assertNoAddPath, normalizeReporters } = require('../../../shared/bgpUnreachability.js');
const { capabilityCode, reservedCapabilityCodes } = require('../../../shared/bgpUnreachability.json');
const { makeMdtRouteKey } = require('../../utils/bgp/addressFamily/mdt');
const BgpRoute = require('./bgpRoute');
const BgpRouteSqliteStore = require('./bgpRouteSqliteStore');
const { freezeCanonicalAttr } = require('./bgpPathAttrStore');
const {
    buildLabelGenerationContext,
    getGeneratedLabel,
    buildSrv6SidGenerationContext,
    applyLegacySrv6Attributes,
    forEachQpGeneratedRoute,
    forEachMvpnGeneratedRoute,
    isUnreachabilityFamily,
    withMpRouteDefaults,
    iterateTreeRouteInputs,
    iterateGeneratedUnicastRoutes,
    isAddPathGenerationEnabled,
    buildRandomAsPathGenerationContext,
    getGeneratedRandomAsPath
} = require('../../utils/bgp/simulator/bgpRouteGenerator');
const {
    buildAttributeRuleContext,
    getGeneratedAttributeValues
} = require('../../utils/bgp/simulator/bgpAttributeRules');
const {
    makeVpnRouteKey,
    makeEvpnRouteKey,
    iterateVpnRouteInputs,
    applyGeneratedEvpnNlri
} = require('../../utils/bgp/simulator/bgpVpnEvpn');
const { makeBgpLsRouteKey, validateSidAdvertisement } = require('../../utils/bgp/simulator/bgpLs');
const { iterateSrPolicyRoutes, makeSrPolicyRouteKey } = require('../../utils/bgp/simulator/bgpSrPolicy');
const { buildNlriSequence, getNlriPattern } = require('../../../shared/bgpNlriSequence');
const { buildSrPolicySequence } = require('../../../shared/bgpSrPolicy');
const BgpPeer = require('./bgpPeer');
const { parsePathAttributes } = require('../../utils/bgp/bgpPacketParser');
const { isEvpnPerEs } = require('../../../shared/bgpEvpnSrv6');
const { extendedCommunityHex } = require('../../../shared/bgpExtendedCommunities');
const { normalizeConfederation, normalizeConfederationAsn } = require('../../../shared/bgpConfederation');

// RFC 6793 §7: a four-octet member ASN requires AS4 throughout the confederation.
function membersRequireAs4(localAs, confederation) {
    return Number(localAs) > MAX_AS2 || confederation.peers.some(asn => asn > MAX_AS2);
}

function resolvePeerIdentity(config, peerAs, capabilities) {
    const { localAs, confederation } = config;
    const types = BgpConst.BGP_PEER_TYPE;
    if (!confederation?.enabled) {
        // Non-confederation sessions determine the peer type from the received OPEN.
        return {
            localAs,
            peerAs,
            advertisedAs: localAs,
            peerType: types.PEER_TYPE_INVALID,
            confederationId: 0,
            requiresConfedAs4: false
        };
    }

    const member = Number(localAs);
    const remote = normalizeConfederationAsn(peerAs, 'peerAs', 'Peer AS');
    const { identifier, peers } = confederation;
    if (remote === identifier) throw new Error('Peer AS 不能与本地联盟 ID 相同，联盟内邻居请填写成员 AS');
    let peerType = types.PEER_TYPE_EBGP;
    if (remote === member) peerType = types.PEER_TYPE_CONFED_IBGP;
    else if (peers.includes(remote)) peerType = types.PEER_TYPE_CONFED_EBGP;
    const external = peerType === types.PEER_TYPE_EBGP;
    const advertisedAs = external ? identifier : member;
    const requiresConfedAs4 = !external && membersRequireAs4(member, confederation);
    if (
        (requiresConfedAs4 || advertisedAs > MAX_AS2 || remote > MAX_AS2) &&
        !capabilities.includes(BgpConst.BGP_OPEN_CAP_CODE.FOUR_OCTET_AS)
    ) {
        throw new Error('使用四字节 AS 时请启用邻居的 AS4 能力');
    }
    return { localAs: member, peerAs: remote, advertisedAs, peerType, confederationId: identifier, requiresConfedAs4 };
}

function resolveUnreachabilityCapability(config) {
    if (!config.addressFamily.some(family => isUnreachabilityFamily(Number(family)))) return null;
    const capability = config.unreachabilityCapability;
    if (capability?.enabled === false) return null;
    const value = capability?.code ?? capabilityCode;
    const code = Number(value);
    if (!/^\d+$/.test(String(value).trim()) || code < 1 || code > 255)
        throw new Error('不可达 OPEN 能力编号须为 1–255 的整数');
    if (reservedCapabilityCodes.includes(code)) throw new Error(`不可达 OPEN 能力编号 ${code} 与已有能力冲突`);
    return { code, aggregation: (capability?.aggregation ?? config.openCap.includes(capabilityCode)) === true };
}

function formatBgpListenError(error, port, platform = process.platform) {
    if (error?.code === 'EADDRINUSE') return `BGP监听端口${port}已被其他进程占用`;
    if (platform === 'linux' && (error?.code === 'EACCES' || error?.code === 'EPERM')) {
        return `BGP监听端口${port}权限不足；请安装正式Linux .deb，或为当前Electron可执行文件配置CAP_NET_BIND_SERVICE`;
    }
    return `BGP协议启动失败: ${error?.message || '未知监听错误'}`;
}

function isMulticastSafi(safi) {
    return safi === BgpConst.BGP_SAFI_TYPE.SAFI_MULTICAST || safi === BgpConst.BGP_SAFI_TYPE.SAFI_MDT;
}

function makeRouteLookupKey(addressFamily, route) {
    if (addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_MDT) return makeMdtRouteKey(route);
    if ([BgpConst.BGP_ADDR_FAMILY.IPV4_SR_POLICY, BgpConst.BGP_ADDR_FAMILY.IPV6_SR_POLICY].includes(addressFamily))
        return makeSrPolicyRouteKey(route, getAfiAndSafi(addressFamily).afi);
    if (addressFamily === BgpConst.BGP_ADDR_FAMILY.VPNV4 || addressFamily === BgpConst.BGP_ADDR_FAMILY.VPNV6) {
        return makeVpnRouteKey(route, addressFamily === BgpConst.BGP_ADDR_FAMILY.VPNV4 ? 1 : 2);
    }
    if (addressFamily === BgpConst.BGP_ADDR_FAMILY.L2VPN_EVPN) return makeEvpnRouteKey(route);
    if ([BgpConst.BGP_ADDR_FAMILY.LINK_STATE, BgpConst.BGP_ADDR_FAMILY.LINK_STATE_VPN].includes(addressFamily))
        return makeBgpLsRouteKey({ ...route, vpn: addressFamily === BgpConst.BGP_ADDR_FAMILY.LINK_STATE_VPN });
    if (addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST) {
        return BgpRoute.makeLabelUnicastKey(route?.pathId, route?.ip, route?.mask);
    }
    if (addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_UNC || addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV6_UNC) {
        return BgpRoute.makeUnicastKey(route?.pathId, route?.rd, route?.ip, route?.mask);
    }

    if (addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_QP || addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV6_QP) {
        return BgpRoute.makeQpKey(route?.dqpn, route?.ip, route?.mask);
    }

    if ([BgpConst.BGP_ADDR_FAMILY.IPV4_MVPN, BgpConst.BGP_ADDR_FAMILY.IPV6_MVPN].includes(addressFamily)) {
        return makeMvpnRouteKey(route);
    }

    return BgpRoute.makeKey(route?.ip, route?.mask);
}

function makeMvpnRouteKey(route) {
    return BgpRoute.makeMvpnKey(route);
}

function isUnicastAddressFamily(addressFamily) {
    return addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_UNC || addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV6_UNC;
}

function supportsAddPathAddressFamily(addressFamily) {
    return isUnicastAddressFamily(addressFamily) || addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST;
}

function hasExplicitPathId(route) {
    return route?.pathId !== undefined && route?.pathId !== null && route?.pathId !== '';
}

function shouldEnableAddPathForAddressFamily(config, addressFamily) {
    const normalizedFamily = Number(addressFamily);
    const familyConfig =
        config?.addressFamilyConfig?.[String(normalizedFamily)] ||
        config?.addressFamilyConfig?.[normalizedFamily] ||
        {};
    return supportsAddPathAddressFamily(normalizedFamily) && familyConfig.sendAddPath === true;
}

function enableLocalAddPathForFamilies(bgpSession, config, addressFamilies) {
    (addressFamilies || []).forEach(family => {
        const addressFamily = Number(family);
        if (!shouldEnableAddPathForAddressFamily(config, addressFamily)) {
            return;
        }
        const { afi, safi } = getAfiAndSafi(addressFamily);
        bgpSession.setLocalAddPath(afi, safi, BgpConst.BGP_ADD_PATH_TYPE.SEND_RECEIVE);
    });
}

function getImportedRouteAttr(instance, route) {
    const routeAttr = instance.extractRouteAttr(route);
    if (!Object.prototype.hasOwnProperty.call(routeAttr, 'customAttr')) {
        routeAttr.customAttr = '';
    }
    if (!Object.prototype.hasOwnProperty.call(routeAttr, 'rt')) {
        routeAttr.rt = '';
    }
    return routeAttr;
}

function decodeCustomRouteAttributes(routeInfo) {
    const values = routeInfo.pathAttributes?.filter(entry => entry.type === 'custom').map(entry => entry.value) ?? [
        routeInfo.customAttr
    ];
    const decoded = {};
    for (const value of new Set(values)) {
        if (typeof value !== 'string' || !value) continue;
        const hex = value.replace(/\s+|0x/gi, '');
        if (!/^(?:[a-f\d]{2})+$/i.test(hex)) continue;
        const bytes = Buffer.from(hex, 'hex');
        try {
            const parsed = parsePathAttributes(bytes, 0, bytes.length);
            let offset = 0;
            const attributes = parsed.pathAttributes.map(({ value: raw, ...attribute }) => {
                const end =
                    offset +
                    ((attribute.flags & BgpConst.BGP_PATH_ATTR_FLAGS.EXTENDED_LENGTH) !== 0 ? 4 : 3) +
                    attribute.length;
                const encodedHex = bytes.subarray(offset, end).toString('hex');
                offset = end;
                return { ...attribute, rawValueHex: raw.toString('hex'), encodedHex };
            });
            if (offset < bytes.length)
                attributes.push({
                    valid: false,
                    errors: parsed.errors,
                    encodedHex: bytes.subarray(offset).toString('hex')
                });
            decoded[value] = attributes;
        } catch {
            // Keep the complete user-supplied bytes available for malformed test attributes.
        }
    }
    return decoded;
}

function applySrPolicyPathAttributes(attr, path) {
    const types = BgpConst.BGP_PATH_ATTR;
    const entries = [];
    const rawTypes = new Set();
    let hasHeadendRt = false;
    for (const entry of attr.pathAttributes) {
        if (entry.type !== 'custom') {
            if (
                entry.type === 'extendedCommunities' &&
                entry.value.some(value => /^rt:(?:\d+\.){3}\d+:|^hex:0102/i.test(value))
            )
                hasHeadendRt = true;
            entries.push(entry);
            continue;
        }
        const bytes = Buffer.from(entry.value, 'hex');
        const parsed = parsePathAttributes(bytes, 0, bytes.length);
        if (parsed.errors.length) throw new Error(`SR Policy 自定义属性无效: ${parsed.errors.join(', ')}`);
        let start = 0;
        for (const raw of parsed.pathAttributes) {
            const end = start + (raw.flags & BgpConst.BGP_PATH_ATTR_FLAGS.EXTENDED_LENGTH ? 4 : 3) + raw.length;
            if ([types.MP_REACH_NLRI, types.MP_UNREACH_NLRI, types.TUNNEL_ENCAPSULATION].includes(raw.typeCode))
                throw new Error(`SR Policy 自动生成路径属性 ${raw.typeCode}，请移除重复的自定义属性`);
            if (raw.typeCode === types.COMMUNITY) {
                if (!raw.communities) throw new Error('SR Policy 自定义 Community 长度无效');
                entries.push({ type: 'communities', value: raw.communities.map(community => community.formatted) });
            } else {
                if (
                    raw.extCommunities?.some(
                        value =>
                            value.type === BgpConst.EXT_COMMUNITY_TYPE.IP &&
                            value.subType === BgpConst.EXT_COMMUNITY_SUB_TYPE.RT
                    )
                )
                    hasHeadendRt = true;
                entries.push({ type: 'custom', value: bytes.subarray(start, end).toString('hex') });
            }
            rawTypes.add(raw.typeCode);
            start = end;
        }
    }
    if (!rawTypes.has(types.ORIGIN) && !entries.some(entry => entry.type === 'origin')) {
        attr.origin = BgpConst.BGP_ORIGIN_TYPE.IGP;
        entries.unshift({ type: 'origin', value: BgpConst.BGP_ORIGIN_TYPE.IGP });
    }
    if (!rawTypes.has(types.AS_PATH) && !entries.some(entry => entry.type === 'asPath'))
        entries.push({ type: 'asPath', value: '' });
    const communityEntries = entries.filter(entry => entry.type === 'communities');
    const values = communityEntries.flatMap(entry => entry.value);
    if (!hasHeadendRt && !values.includes(NO_ADVERTISE_TEXT)) values.push(NO_ADVERTISE_TEXT);
    if (values.length) {
        attr.communities = values;
        if (communityEntries.length) communityEntries[0].value = values;
        else entries.push({ type: 'communities', value: values });
    }
    attr.pathAttributes = entries.filter(
        entry => entry.type !== 'communities' || !communityEntries.length || entry === communityEntries[0]
    );
    attr.pathAttributes.push({ type: 'srPolicy', value: path });
    attr.configuredAttributes = attr.pathAttributes.map(entry => entry.type);
    if (rawTypes.has(types.LOCAL_PREF)) attr.configuredAttributes.push('localPref');
    attr.attributePolicy = 'configured';
}

function hasEstablishedPeers(instance) {
    if (!instance) return false;
    for (const peer of instance.peerMap.values()) {
        if (peer.peerState === BgpConst.BGP_PEER_STATE.ESTABLISHED) return true;
    }
    return false;
}

class BgpWorker {
    constructor() {
        this.ipv6Server = null;
        this.server = null;

        this.bgpConfigData = null; // bgp配置数据
        this.ipv4PeerConfigData = null; // ipv4邻居配置数据
        this.ipv6PeerConfigData = null; // ipv6邻居配置数据

        this.bgpSessionMap = new Map();
        this.bgpInstanceMap = new Map();
        this.routeStore = null;
        this.routeGroupMutation = Promise.resolve();
        this.pendingRouteGroupMutations = 0;
        this.bulkRouteMutation = null;

        // 创建消息处理器
        this.messageHandler = new WorkerMessageHandler();
        // 初始化消息处理器
        this.messageHandler.init();
        // 注册消息处理器
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.GENERATE_VPN_EVPN_ROUTES,
            this.generateVpnEvpnRoutes.bind(this)
        );
        this.messageHandler.registerHandler(BgpConst.BGP_REQ_TYPES.DELETE_VPN_EVPN_ROUTES, this.deleteRoute.bind(this));
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.GENERATE_MULTICAST_ROUTES,
            this.generateMulticastRoutes.bind(this)
        );
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.DELETE_MULTICAST_ROUTES,
            this.deleteRoute.bind(this)
        );
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.GENERATE_UNREACHABILITY_ROUTES,
            this.generateUnreachabilityRoutes.bind(this)
        );
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.DELETE_UNREACHABILITY_ROUTES,
            this.deleteRoute.bind(this)
        );
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.GENERATE_LINK_STATE_ROUTES,
            this.generateLinkStateRoutes.bind(this)
        );
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.DELETE_LINK_STATE_ROUTES,
            this.deleteRoute.bind(this)
        );
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.GENERATE_IPV4_SR_POLICY_ROUTES,
            this.generateIpv4SrPolicyRoutes.bind(this)
        );
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.DELETE_IPV4_SR_POLICY_ROUTES,
            this.deleteRoute.bind(this)
        );
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.GENERATE_IPV6_SR_POLICY_ROUTES,
            this.generateIpv6SrPolicyRoutes.bind(this)
        );
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.DELETE_IPV6_SR_POLICY_ROUTES,
            this.deleteRoute.bind(this)
        );
        this.messageHandler.registerHandler(BgpConst.BGP_REQ_TYPES.START_BGP, this.startBgp.bind(this));
        this.messageHandler.registerHandler(BgpConst.BGP_REQ_TYPES.STOP_BGP, this.stopBgp.bind(this));
        this.messageHandler.registerHandler(BgpConst.BGP_REQ_TYPES.CONFIG_IPV4_PEER, this.configIpv4Peer.bind(this));
        this.messageHandler.registerHandler(BgpConst.BGP_REQ_TYPES.CONFIG_IPV6_PEER, this.configIpv6Peer.bind(this));
        this.messageHandler.registerHandler(BgpConst.BGP_REQ_TYPES.GET_PEER_INFO, this.getPeerInfo.bind(this));
        this.messageHandler.registerHandler(BgpConst.BGP_REQ_TYPES.DELETE_PEER, this.deletePeer.bind(this));
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.GENERATE_IPV4_ROUTES,
            this.generateRoutes.bind(this)
        );
        this.messageHandler.registerHandler(BgpConst.BGP_REQ_TYPES.DELETE_IPV4_ROUTES, this.deleteRoute.bind(this));
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.GENERATE_IPV6_ROUTES,
            this.generateRoutes.bind(this)
        );
        this.messageHandler.registerHandler(BgpConst.BGP_REQ_TYPES.DELETE_IPV6_ROUTES, this.deleteRoute.bind(this));
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.DELETE_ALL_ROUTES_BY_FAMILY,
            this.deleteAllRoutesByFamily.bind(this)
        );
        this.messageHandler.registerHandler(BgpConst.BGP_REQ_TYPES.GET_ROUTES, this.getRoutes.bind(this));
        this.messageHandler.registerHandler(BgpConst.BGP_REQ_TYPES.GET_ROUTE_DETAIL, this.getRouteDetail.bind(this));
        this.messageHandler.registerHandler(BgpConst.BGP_REQ_TYPES.SEND_RAW_PACKET, this.sendRawPacket.bind(this));
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.GET_ROUTE_GROUP_STATES,
            this.getRouteGroupStates.bind(this)
        );
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.WITHDRAW_ROUTE_GROUP,
            this.withdrawRouteGroup.bind(this)
        );

        // MVPN
        for (const [generateType, deleteType] of [
            [BgpConst.BGP_REQ_TYPES.GENERATE_IPV4_MVPN_ROUTES, BgpConst.BGP_REQ_TYPES.DELETE_IPV4_MVPN_ROUTES],
            [BgpConst.BGP_REQ_TYPES.GENERATE_IPV6_MVPN_ROUTES, BgpConst.BGP_REQ_TYPES.DELETE_IPV6_MVPN_ROUTES]
        ]) {
            this.messageHandler.registerHandler(generateType, this.generateMvpnRoutes.bind(this));
            this.messageHandler.registerHandler(deleteType, this.deleteMvpnRoutes.bind(this));
        }
        this.messageHandler.registerHandler(BgpConst.BGP_REQ_TYPES.IMPORT_ROUTES, this.importRoutes.bind(this));
        this.messageHandler.registerHandler(BgpConst.BGP_REQ_TYPES.GET_INSTANCE_INFO, this.getInstanceInfo.bind(this));

        // QP
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.GENERATE_IPV4_QP_ROUTES,
            this.generateQpRoutes.bind(this)
        );
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.GENERATE_IPV6_QP_ROUTES,
            this.generateQpRoutes.bind(this)
        );
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.DELETE_IPV4_QP_ROUTES,
            this.deleteQpRoute.bind(this)
        );
        this.messageHandler.registerHandler(
            BgpConst.BGP_REQ_TYPES.DELETE_IPV6_QP_ROUTES,
            this.deleteQpRoute.bind(this)
        );
    }

    async startTcpServer(messageId) {
        const listenPort = this.getListenPort();
        try {
            this.server = net.createServer(socket => {
                const clientAddress = socket.remoteAddress;
                const clientPort = socket.remotePort;

                logger.info(`ipv4 Client connected from ${clientAddress}:${clientPort}`);
                logger.info(`ipv4 localAddress: ${socket.localAddress}:${socket.localPort}`);

                // 当接收到数据时处理数据
                socket.on('data', data => {
                    const bgpSession = this.bgpSessionMap.get(BgpSession.makeKey(0, socket.remoteAddress));
                    if (!bgpSession) {
                        socket.destroy();
                        return;
                    }
                    bgpSession.recvMsg(data);
                });

                socket.on('end', () => {
                    logger.info(`ipv4 Client ${clientAddress}:${clientPort} end`);
                });

                socket.on('close', () => {
                    logger.info(`ipv4 Client ${clientAddress}:${clientPort} close`);
                    const bgpSession = this.bgpSessionMap.get(BgpSession.makeKey(0, clientAddress));
                    if (bgpSession) {
                        bgpSession.handleSocketClosed(socket);
                    }
                });

                socket.on('error', err => {
                    logger.error(`ipv4 TCP Error from ${clientAddress}:${clientPort}: ${err.message}`);
                });

                const bgpSession = this.bgpSessionMap.get(BgpSession.makeKey(0, socket.remoteAddress));
                if (!bgpSession) {
                    socket.destroy();
                    return;
                }

                bgpSession.tcpConnectSuccess(socket);
            });

            this.ipv6Server = net.createServer(socket => {
                const clientAddress = socket.remoteAddress;
                const clientPort = socket.remotePort;

                logger.info(`ipv6 Client connected from ${clientAddress}:${clientPort}`);
                logger.info(`ipv6 localAddress: ${socket.localAddress}:${socket.localPort}`);

                // 当接收到数据时处理数据
                socket.on('data', data => {
                    const bgpSession = this.bgpSessionMap.get(BgpSession.makeKey(0, socket.remoteAddress));
                    if (!bgpSession) {
                        socket.destroy();
                        return;
                    }
                    bgpSession.recvMsg(data);
                });

                socket.on('end', () => {
                    logger.info(`ipv6 Client ${clientAddress}:${clientPort} end`);
                });

                socket.on('close', () => {
                    logger.info(`ipv6 Client ${clientAddress}:${clientPort} close`);
                    const bgpSession = this.bgpSessionMap.get(BgpSession.makeKey(0, clientAddress));
                    if (bgpSession) {
                        bgpSession.handleSocketClosed(socket);
                    }
                });

                socket.on('error', err => {
                    logger.error(`ipv6 TCP Error from ${clientAddress}:${clientPort}: ${err.message}`);
                });

                const bgpSession = this.bgpSessionMap.get(BgpSession.makeKey(0, socket.remoteAddress));
                if (!bgpSession) {
                    socket.destroy();
                    return;
                }

                bgpSession.tcpConnectSuccess(socket);
            });

            // 启动ipv4服务器并监听端口
            const listenPormise = util.promisify(this.server.listen).bind(this.server);
            await listenPormise(listenPort, '0.0.0.0');
            logger.info(`TCP Server listening on port ${listenPort} at 0.0.0.0`);
            // 启动ipv6服务器并监听端口
            const listenIpv6Pormise = util.promisify(this.ipv6Server.listen).bind(this.ipv6Server);
            await listenIpv6Pormise({ port: listenPort, host: '::', ipv6Only: true });
            logger.info(`TCP Server listening on port ${listenPort} at ::`);

            logger.info(`bgp协议启动成功`);
            this.messageHandler.sendSuccessResponse(messageId, null, 'bgp协议启动成功');
        } catch (err) {
            logger.error(`Error starting TCP server: ${err.message}`);
            if (this.server?.listening) this.server.close();
            if (this.ipv6Server?.listening) this.ipv6Server.close();
            this.messageHandler.sendErrorResponse(messageId, formatBgpListenError(err, listenPort));
        }
    }

    getListenPort() {
        const port = Number(this.bgpConfigData?.port);
        if (Number.isInteger(port) && port >= 1 && port <= MAX_PORT) {
            return port;
        }
        return BgpConst.BGP_DEFAULT_PORT;
    }

    startBgp(messageId, bgpConfigData) {
        try {
            const confederation = normalizeConfederation(bgpConfigData.localAs, bgpConfigData.confederation);
            this.bgpConfigData = { ...bgpConfigData, confederation };
        } catch (error) {
            this.messageHandler.sendErrorResponse(messageId, error.message);
            return;
        }

        try {
            this.routeStore = new BgpRouteSqliteStore({ dbPath: bgpConfigData.routeDatabasePath || ':memory:' });
            this.routeStore.open();
        } catch (error) {
            logger.error(`BGP SQLite路由库打开失败: ${error.message}`);
            const recoveryHint = error.message.startsWith('BGP route SQLite schema')
                ? '；请在“设置 → 数据”中删除旧 BGP 路由数据库后重试'
                : '';
            this.messageHandler.sendErrorResponse(messageId, `BGP路由库打开失败: ${error.message}${recoveryHint}`);
            return;
        }

        // 设置日志级别
        if (this.bgpConfigData.logLevel) {
            logger.setLevel(this.bgpConfigData.logLevel);
            logger.info(`Worker log level set to: ${this.bgpConfigData.logLevel}`);
        }

        this.bgpConfigData.addressFamily.forEach(addressFamily => {
            const { afi, safi } = getAfiAndSafi(addressFamily);
            // 创建bgp实例
            this.bgpInstanceMap.set(BgpInstance.makeKey(0, afi, safi), new BgpInstance(0, afi, safi, this.routeStore));
        });

        // 启动tcp服务器
        this.startTcpServer(messageId);
    }

    configIpv4Peer(messageId, config) {
        if (this.configurePeer(messageId, config)) {
            this.ipv4PeerConfigData = config;
            this.messageHandler.sendSuccessResponse(messageId, null, 'ipv4 邻居配置成功');
        }
    }

    configIpv6Peer(messageId, config) {
        if (
            this.configurePeer(messageId, {
                peerIp: config.peerIpv6,
                peerAs: config.peerIpv6As,
                holdTime: config.holdTimeIpv6,
                addressFamily: config.addressFamilyIpv6,
                addressFamilyConfig: config.addressFamilyConfig,
                openCap: config.openCapIpv6,
                unreachabilityCapability: config.unreachabilityCapability,
                openCapCustom: config.openCapCustomIpv6,
                role: config.roleIpv6
            })
        ) {
            this.ipv6PeerConfigData = config;
            this.messageHandler.sendSuccessResponse(messageId, null, 'ipv6 邻居配置成功');
        }
    }

    configurePeer(messageId, config) {
        // Validate before closing a working session on an edit.
        const instances = [];
        let identity;
        let unreachabilityCapability;
        try {
            if (!config.addressFamily?.length) throw new Error('请选择邻居地址族');
            for (const family of config.addressFamily) {
                const { afi, safi } = getAfiAndSafi(family);
                const instance = this.bgpInstanceMap.get(BgpInstance.makeKey(0, afi, safi));
                if (!instance) throw new Error(`bgp实例不存在: ${family}`);
                instances.push(instance);
            }
            if (!Array.isArray(config.openCap)) throw new Error('邻居 OPEN 能力必须为列表');
            identity = resolvePeerIdentity(this.bgpConfigData, config.peerAs, config.openCap);
            unreachabilityCapability = resolveUnreachabilityCapability(config);
        } catch (error) {
            this.messageHandler.sendErrorResponse(messageId, error.message);
            return false;
        }

        const sessKey = BgpSession.makeKey(0, config.peerIp);
        let bgpSession = this.bgpSessionMap.get(sessKey);
        if (bgpSession) {
            bgpSession.clearSession();
            bgpSession.resetSession();
            for (const instance of bgpSession.instanceMap.values()) instance.peerMap.delete(bgpSession.peerIp);
        } else {
            bgpSession = new BgpSession(0, config.peerIp, this.bgpInstanceMap, this.messageHandler);
        }
        Object.assign(bgpSession, identity);
        bgpSession.routerId = this.bgpConfigData.routerId;
        bgpSession.holdTime = config.holdTime;
        this.bgpSessionMap.set(sessKey, bgpSession);
        // 设置本地能力标志
        config.openCap.forEach(cap => {
            if (cap === BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS) {
                bgpSession.localCapFlags = CommonUtils.BIT_SET(
                    bgpSession.localCapFlags,
                    BgpConst.BGP_CAP_FLAGS.MULTIPROTOCOL_EXTENSIONS
                );
                // 设置本地地址族标志
                config.addressFamily.forEach(family => {
                    const familyFlag = getAddressFamilyFlag(family);
                    if (familyFlag)
                        bgpSession.localAddrFamilyFlags = CommonUtils.BIT_SET(
                            bgpSession.localAddrFamilyFlags,
                            familyFlag
                        );
                });
            } else if (cap === BgpConst.BGP_OPEN_CAP_CODE.ROUTE_REFRESH) {
                bgpSession.localCapFlags = CommonUtils.BIT_SET(
                    bgpSession.localCapFlags,
                    BgpConst.BGP_CAP_FLAGS.ROUTE_REFRESH
                );
            } else if (cap === BgpConst.BGP_OPEN_CAP_CODE.FOUR_OCTET_AS) {
                bgpSession.localCapFlags = CommonUtils.BIT_SET(
                    bgpSession.localCapFlags,
                    BgpConst.BGP_CAP_FLAGS.FOUR_OCTET_AS
                );
            } else if (cap === BgpConst.BGP_OPEN_CAP_CODE.BGP_ROLE) {
                bgpSession.localCapFlags = CommonUtils.BIT_SET(
                    bgpSession.localCapFlags,
                    BgpConst.BGP_CAP_FLAGS.BGP_ROLE
                );
                bgpSession.localRole = config.role;
            } else if (cap === BgpConst.BGP_OPEN_CAP_CODE.EXTENDED_NEXT_HOP_ENCODING) {
                bgpSession.localCapFlags = CommonUtils.BIT_SET(
                    bgpSession.localCapFlags,
                    BgpConst.BGP_CAP_FLAGS.EXTENDED_NEXT_HOP_ENCODING
                );
            } else if (cap === BgpConst.BGP_OPEN_CAP_CODE.ADD_PATH) {
                bgpSession.localCapFlags = CommonUtils.BIT_SET(
                    bgpSession.localCapFlags,
                    BgpConst.BGP_CAP_FLAGS.ADD_PATH
                );
                enableLocalAddPathForFamilies(bgpSession, config, config.addressFamily);
            }
        });
        bgpSession.openCapCustom = config.openCapCustom;
        bgpSession.unreachabilityCapability = unreachabilityCapability;

        for (const instance of instances) instance.addPeer(bgpSession);
        return true;
    }

    async sendRawPacket(messageId, config = {}) {
        try {
            const { vrfIndex = 0, peerIp, packetHex } = config || {};
            if (!Number.isInteger(vrfIndex) || vrfIndex < 0) {
                throw new Error('VRF 索引必须为非负整数');
            }
            if (typeof peerIp !== 'string' || !net.isIP(peerIp)) {
                throw new Error('请选择有效的 IPv4 或 IPv6 邻居地址');
            }
            const session = this.bgpSessionMap.get(BgpSession.makeKey(vrfIndex, peerIp));
            if (!session) {
                throw new Error('BGP 邻居会话不存在，请先配置并建立邻居连接');
            }

            const result = await session.sendRawPacket(packetHex);
            this.messageHandler.sendSuccessResponse(messageId, result, 'BGP 原始报文发送成功');
        } catch (error) {
            this.messageHandler.sendErrorResponse(messageId, error.message);
        }
    }

    getInstanceInfo(messageId) {
        const instanceInfoList = [];
        this.bgpInstanceMap.forEach((instance, _) => {
            const addressFamily = getAddrFamilyType(instance.afi, instance.safi);
            instanceInfoList.push({
                addressFamily,
                routeCount: instance.routeMap ? instance.routeMap.size : 0,
                peerCount: instance.peerMap ? instance.peerMap.size : 0
            });
        });
        this.messageHandler.sendSuccessResponse(messageId, instanceInfoList, '实例信息查询成功');
    }

    getPeerInfo(messageId) {
        const peerInfoList = Object.fromEntries(
            Object.keys(BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS).map(name => [BgpConst.BGP_ADDR_FAMILY[name], []])
        );
        for (const instance of this.bgpInstanceMap.values()) {
            for (const peer of instance.peerMap.values()) {
                const info = peer.getPeerInfo();
                peerInfoList[info.addressFamily]?.push(info);
            }
        }
        this.messageHandler.sendSuccessResponse(messageId, peerInfoList, '邻居信息查询成功');
    }

    stopBgp(messageId) {
        if (this.pendingRouteGroupMutations || this.bulkRouteMutation) {
            return Promise.all([this.routeGroupMutation, this.bulkRouteMutation]).then(() => this.stopBgp(messageId));
        }
        if (this.server) {
            this.server.close();
            this.server = null;
        }

        if (this.ipv6Server) {
            this.ipv6Server.close();
            this.ipv6Server = null;
        }

        // 清空peerMap
        this.bgpInstanceMap.forEach((instance, _) => {
            instance.peerMap.clear();
        });

        // 关闭session socket
        this.bgpSessionMap.forEach((session, _) => {
            session.clearSession();
            session.resetSession();
        });

        // 清空sessionMap
        this.bgpSessionMap.clear();

        // 清空instanceMap
        this.bgpInstanceMap.clear();

        if (this.routeStore) {
            this.routeStore.sweepOrphanAttributes();
            this.routeStore.close();
            this.routeStore = null;
        }

        // 清空配置数据
        this.bgpConfigData = null;
        this.ipv4PeerConfigData = null;
        this.ipv6PeerConfigData = null;

        logger.info(`BGP stopped successfully`);

        // Send response using messageHandler
        this.messageHandler.sendSuccessResponse(messageId, null, 'bgp协议停止成功');
    }

    getRouteStores() {
        return [
            ...new Set(
                [this.routeStore, ...Array.from(this.bgpInstanceMap.values(), instance => instance.routeStore)].filter(
                    Boolean
                )
            )
        ];
    }

    assertUnmanagedRouteOwnership(instance, routes) {
        if (
            !instance.routeStore.listRouteGroups().some(group => {
                const { afi, safi } = getAfiAndSafi(group.addressFamily);
                return instance.afi === afi && instance.safi === safi;
            })
        )
            return;
        const definition = instance.routeStore.getInstance(instance.instanceKey);
        const candidates = (function* () {
            for (const route of routes)
                yield {
                    ...route,
                    routeKey: makeRouteLookupKey(getAddrFamilyType(instance.afi, instance.safi), route),
                    prefix: route.ip,
                    prefixLength: route.mask,
                    rd: instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST ? undefined : route.rd
                };
        })();
        instance.routeStore.assertRouteOwnership(definition, candidates);
    }

    assertLegacyAttributeRefreshAllowed(instance, changed) {
        if (!changed) return;
        if (
            instance.routeStore.listRouteGroups().some(group => {
                const { afi, safi } = getAfiAndSafi(group.addressFamily);
                return instance.afi === afi && instance.safi === safi;
            })
        )
            throw new Error('该地址族存在路由组快照，请通过路由组编辑属性');
    }

    getRouteGroupStates(messageId) {
        const groups = this.getRouteStores().flatMap(store => store.listRouteGroups());
        this.messageHandler.sendSuccessResponse(messageId, { groups }, '路由组状态查询成功');
    }

    assertRouteMutationsAvailable() {
        if (this.pendingRouteGroupMutations || this.bulkRouteMutation) {
            throw new Error('路由组生成或撤销正在进行，请完成后重试');
        }
    }

    serializeRouteGroupMutation(operation) {
        if (this.bulkRouteMutation) throw new Error('路由批量删除正在进行，请完成后重试');
        this.pendingRouteGroupMutations += 1;
        const pending = this.routeGroupMutation.then(operation, operation).finally(() => {
            this.pendingRouteGroupMutations -= 1;
        });
        this.routeGroupMutation = pending.catch(() => {});
        return pending;
    }

    async withdrawStoredGroupRoutes(rows) {
        const activeInstances = new Map(
            Array.from(this.bgpInstanceMap).filter(([, instance]) => hasEstablishedPeers(instance))
        );
        if (activeInstances.size === 0) return;
        const batches = new Map();
        for (const row of rows || []) {
            const instance = activeInstances.get(row.instanceKey);
            if (!instance) continue;
            if (!batches.has(instance)) batches.set(instance, []);
            const batch = batches.get(instance);
            const route = instance.hydrateRoute(row);
            if (row.forceWithdraw) route._forceWithdraw = true;
            if (row.label === null) route._labelAbsent = true;
            if (row.dqpn === null && instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_QP) route._dqpnAbsent = true;
            batch.push(route);
            if (batch.length === 2000) {
                await instance.withdrawRoute(batch);
                batches.set(instance, []);
            }
        }
        for (const [instance, routes] of batches) {
            if (routes.length) await instance.withdrawRoute(routes);
        }
    }

    async announceStoredGroup(instance, groupId) {
        const peers = Array.from(instance.peerMap.values()).filter(
            peer => peer.peerState === BgpConst.BGP_PEER_STATE.ESTABLISHED
        );
        if (peers.length === 0) return;
        const streams = peers.map(peer => peer.createRouteBatchStream({ abandonOnBackpressure: false }));
        let batch = [];
        const write = async () => {
            if (!batch.length) return;
            const routes = batch;
            batch = [];
            await Promise.all(streams.map(stream => stream.write(routes)));
        };
        for (const row of instance.routeStore.iterateRouteGroupRoutes(groupId, {
            batchSize: 2000,
            sharedAttributes: true,
            includeInlineAttributes: false
        })) {
            batch.push(instance.hydrateRoute(row));
            if (batch.length === 2000) await write();
        }
        await write();
        await Promise.all(streams.map(stream => stream.end()));
    }

    assertTreeRouteEncodable(instance, route) {
        for (const peer of instance.peerMap.values()) {
            if (peer.peerState !== BgpConst.BGP_PEER_STATE.ESTABLISHED) continue;
            if (route.encapsulationType === 'srv6') peer.getMpReachNextHopBytes(route);
            const builder = peer.getRouteGroupBuilder(route);
            if (!builder) continue;
            const result = builder([route], 0);
            if (result.buffer?.length > BgpConst.BGP_MAX_PKT_SIZE)
                throw new Error(`路由 ${route.routeKey} 的BGP报文超过${BgpConst.BGP_MAX_PKT_SIZE}字节上限`);
            if (!result.status || result.index !== 1 || !Buffer.isBuffer(result.buffer))
                throw new Error(`路由 ${route.routeKey} 无法编码到BGP报文`);
        }
    }

    commitGeneratedRouteGroup(messageId, config, instance, routes, context) {
        return this.serializeRouteGroupMutation(async () => {
            const stats = instance.routeStore.replaceRouteGroup(config.groupId, {
                groupName: config.groupName || config.groupId,
                addressFamily: Number(config.addressFamily),
                instanceKey: instance.instanceKey,
                resultColumns: {
                    ...(config.routeType ? { routeType: Number(config.routeType) } : {}),
                    rules: [...context.nlriRules, ...context.attributeRules].map(rule => rule.type)
                },
                routes,
                includeOldRoutes: false
            });
            await this.withdrawStoredGroupRoutes(stats.withdrawnRoutes || stats.oldRoutes);
            await this.announceStoredGroup(instance, config.groupId);
            this.messageHandler.sendSuccessResponse(
                messageId,
                {
                    added: stats.inserted,
                    updated: stats.updated,
                    unchanged: stats.unchanged,
                    deleted: stats.deleted,
                    total: instance.routeMap.size
                },
                '路由组生成成功'
            );
        });
    }

    withdrawRouteGroup(messageId, config = {}) {
        if (typeof config.groupId !== 'string' || !config.groupId.trim()) throw new Error('路由组ID不能为空');
        return this.serializeRouteGroupMutation(async () => {
            let store = null;
            let instance = null;
            for (const candidate of this.getRouteStores()) {
                const instanceKey = candidate.getRouteGroupInstanceKey(config.groupId);
                if (!instanceKey) continue;
                store = candidate;
                instance = this.bgpInstanceMap.get(instanceKey);
                break;
            }
            const result = store
                ? store.withdrawRouteGroup(
                      config.groupId,
                      hasEstablishedPeers(instance) ? { snapshot: true } : { includeRoutes: false }
                  )
                : { deleted: 0, routes: [] };
            try {
                await this.withdrawStoredGroupRoutes(result.routes);
            } finally {
                result.release?.();
            }
            this.messageHandler.sendSuccessResponse(messageId, { deleted: result.deleted }, '路由组撤销成功');
        });
    }

    generateRoutes(messageId, config) {
        if (isUnreachabilityFamily(Number(config.addressFamily)))
            return this.generateUnreachabilityRoutes(messageId, config);
        const { afi, safi } = getAfiAndSafi(config.addressFamily);
        const instance = this.bgpInstanceMap.get(BgpInstance.makeKey(0, afi, safi));
        if (!instance) {
            logger.error('实例不存在');
            this.messageHandler.sendErrorResponse(messageId, '实例不存在');
            return;
        }

        const ipType = afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 ? BgpConst.IP_TYPE.IPV4 : BgpConst.IP_TYPE.IPV6;
        const addressFamily = Number(config.addressFamily);
        const isLabelUnicast = addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST;
        const isUnicast = isUnicastAddressFamily(addressFamily);
        const managedGroup = config.groupId !== undefined;
        if (!managedGroup) this.assertRouteMutationsAvailable();
        if (managedGroup && (typeof config.groupId !== 'string' || !config.groupId.trim()))
            throw new Error('路由组ID不能为空');
        if (
            managedGroup &&
            (Array.isArray(config.routes)
                ? !config.routes.length
                : !Number.isSafeInteger(Number(config.count)) || Number(config.count) < 1)
        )
            throw new Error('路由组数量必须为正整数');
        const routeCount = Number(config.count);
        const attributeRuleContext = buildAttributeRuleContext(
            config,
            Math.random,
            Array.isArray(config.routes) ? config.routes.length : routeCount
        );
        if (managedGroup && !attributeRuleContext.enabled) throw new Error('路由组必须使用树属性配置');
        const nlriEncoding =
            attributeRuleContext.enabled || config.nlriEncoding !== undefined
                ? BgpRoute.normalizeNlriEncoding(config.nlriEncoding)
                : null;
        if (Array.isArray(config.routes)) {
            config.routes.forEach(route => {
                if (route.nlriEncoding !== undefined) BgpRoute.normalizeNlriEncoding(route.nlriEncoding);
                if (route.mpNextHop !== undefined) BgpRoute.normalizeMpNextHop(route.mpNextHop);
            });
        }
        const sequence =
            attributeRuleContext.enabled && !Array.isArray(config.routes) ? buildNlriSequence(config) : null;
        const hasLabelRule = attributeRuleContext.rules.some(rule => rule.type === 'label');
        if (hasLabelRule && !isLabelUnicast) throw new Error('MPLS Label属性仅适用于IPv4 Label地址族');
        if (
            !supportsAddPathAddressFamily(addressFamily) &&
            attributeRuleContext.rules.some(rule => rule.type === 'addPath')
        ) {
            throw new Error('ADD-PATH节点仅适用于Unicast和IPv4 Label地址族');
        }
        const labelContext =
            isLabelUnicast && !attributeRuleContext.enabled ? buildLabelGenerationContext(config) : null;
        const randomAsPathContext = attributeRuleContext.enabled
            ? { enabled: false }
            : buildRandomAsPathGenerationContext(config);
        const srv6Context = attributeRuleContext.enabled ? null : buildSrv6SidGenerationContext(config);
        const unicastInputs = () => iterateGeneratedUnicastRoutes(config, ipType);
        if (!managedGroup) {
            const ownershipInputs =
                !attributeRuleContext.enabled && isUnicast ? unicastInputs() : iterateTreeRouteInputs(config, sequence);
            this.assertUnmanagedRouteOwnership(instance, ownershipInputs);
        }
        const nextCustomAttr = config.customAttr || '';
        const nextRt = config.rt || '';
        const hasAttrChanged =
            !managedGroup &&
            !attributeRuleContext.enabled &&
            (instance.customAttr !== nextCustomAttr || instance.rt !== nextRt);
        this.assertLegacyAttributeRefreshAllowed(instance, hasAttrChanged);
        if (!managedGroup && !attributeRuleContext.enabled) {
            instance.customAttr = nextCustomAttr;
            instance.rt = nextRt;
        }
        const routeBatchStream = managedGroup || hasAttrChanged ? null : instance.createRouteBatchStream();

        let inserted = 0;
        let updated = 0;
        let unchanged = 0;
        let generatedCount = 0;
        let routeIndex = 0;
        let entries = [];
        const flush = () => {
            if (entries.length === 0) return;
            const batch = entries;
            entries = [];
            const stats = instance.upsertRouteBatch(batch);
            inserted += stats.inserted;
            updated += stats.updated;
            unchanged += stats.unchanged;
            if (stats.changed > 0 && routeBatchStream) {
                routeBatchStream.write(batch.map(entry => entry.route));
            }
        };

        const addRoute = route => {
            const rd = isUnicast ? BgpRoute.normalizeRd(route.rd ?? config.rd) : null;
            const generatedAttributes = attributeRuleContext.enabled
                ? getGeneratedAttributeValues(attributeRuleContext, routeIndex)
                : null;
            const pathId = supportsAddPathAddressFamily(addressFamily)
                ? BgpRoute.normalizePathId(generatedAttributes?.pathId ?? route.pathId)
                : null;
            const key = isLabelUnicast
                ? BgpRoute.makeLabelUnicastKey(pathId, route.ip, route.mask)
                : isUnicast
                  ? BgpRoute.makeUnicastKey(pathId, rd, route.ip, route.mask)
                  : BgpRoute.makeKey(route.ip, route.mask);
            const label = generatedAttributes ? (generatedAttributes.label ?? null) : (route.label ?? null);
            const attr = instance.makeRouteAttr(
                null,
                generatedAttributes
                    ? {
                          customAttr: '',
                          rt: '',
                          ...generatedAttributes.attr,
                          attributePolicy: 'configured',
                          configuredAttributes: attributeRuleContext.attributeRules.map(rule => rule.type)
                      }
                    : {
                          customAttr: instance.customAttr,
                          rt: instance.rt,
                          asPath:
                              route.asPath !== undefined
                                  ? route.asPath
                                  : randomAsPathContext.enabled
                                    ? getGeneratedRandomAsPath(randomAsPathContext)
                                    : undefined
                      }
            );

            if (srv6Context) applyLegacySrv6Attributes(attr, route, srv6Context, routeIndex);

            const bgpRoute = new BgpRoute(instance);
            bgpRoute.ip = route.ip;
            bgpRoute.mask = route.mask;
            if (route.nlriEncoding !== undefined || nlriEncoding !== null) {
                bgpRoute.nlriEncoding = BgpRoute.normalizeNlriEncoding(route.nlriEncoding ?? nlriEncoding);
            }
            if (generatedAttributes || route.mpNextHop !== undefined) {
                bgpRoute.mpNextHop = BgpRoute.normalizeMpNextHop(
                    generatedAttributes ? generatedAttributes.mpNextHop : route.mpNextHop
                );
            }
            if (isUnicast) {
                bgpRoute.rd = rd;
            }
            if (supportsAddPathAddressFamily(addressFamily)) bgpRoute.pathId = pathId;
            if (isLabelUnicast) bgpRoute.label = label;
            bgpRoute._routeAttr = attr;
            bgpRoute.routeKey = key;
            const entry = { routeKey: key, route: bgpRoute, attr };
            generatedCount += 1;
            routeIndex += 1;
            if (generatedAttributes) this.assertTreeRouteEncodable(instance, bgpRoute);
            if (managedGroup) {
                return { routeKey: key, ...instance.serializeRoute(bgpRoute), attr };
            }
            entries.push(entry);
            if (entries.length >= 2000) flush();
        };

        if (managedGroup) {
            const inputs = iterateTreeRouteInputs(config, sequence);
            const candidates = (function* () {
                for (const route of inputs) yield addRoute(route);
            })();
            return this.commitGeneratedRouteGroup(messageId, config, instance, candidates, attributeRuleContext);
        }
        if (Array.isArray(config.routes)) {
            config.routes.forEach(addRoute);
        } else if (attributeRuleContext.enabled) {
            for (const route of iterateTreeRouteInputs(config, sequence)) addRoute(route);
        } else if (isUnicast) {
            for (const route of unicastInputs()) addRoute(route);
        } else {
            forEachGeneratedRouteIp(ipType, config.prefix, config.mask, config.count, (route, index) => {
                addRoute({
                    ...route,
                    rd: config.rd,
                    addressFamily,
                    label: labelContext ? getGeneratedLabel(labelContext, index) : null
                });
            });
        }
        flush();
        if (routeBatchStream) routeBatchStream.end();
        if (generatedCount === 0) {
            this.messageHandler.sendSuccessResponse(
                messageId,
                { added: 0, updated: 0, unchanged: 0, total: instance.routeMap.size },
                '路由生成成功'
            );
            return;
        }

        if (hasAttrChanged) {
            updated += instance.refreshRouteAttrs(null, { customAttr: instance.customAttr, rt: instance.rt });
            instance.sendRoute();
        }

        this.messageHandler.sendSuccessResponse(
            messageId,
            { added: inserted, updated, unchanged, total: instance.routeMap.size },
            '路由生成成功'
        );
    }

    deleteRoute(messageId, config) {
        this.assertRouteMutationsAvailable();
        const { afi, safi } = getAfiAndSafi(config.addressFamily);
        const instance = this.bgpInstanceMap.get(BgpInstance.makeKey(0, afi, safi));
        if (!instance) {
            logger.error('实例不存在');
            this.messageHandler.sendErrorResponse(messageId, '实例不存在');
            return;
        }

        const ipType = afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 ? BgpConst.IP_TYPE.IPV4 : BgpConst.IP_TYPE.IPV6;
        const addressFamily = Number(config.addressFamily);
        const isUnicast = supportsAddPathAddressFamily(addressFamily);
        const isLabel = addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST;
        let withdrawnRoutes = [];
        let deleteKeys = new Set();
        let deleted = 0;
        let generatedCount = 0;
        const flush = () => {
            if (deleteKeys.size === 0) return;
            const batch = withdrawnRoutes;
            const stats = instance.deleteRouteBatch(deleteKeys);
            deleted += stats.deleted;
            deleteKeys = new Set();
            withdrawnRoutes = [];
            if (stats.deleted === 0) return;
            instance.withdrawRoute(batch);
            if (isUnicast) {
                const replacements = new Map();
                batch.forEach(route => {
                    const prefixKey = BgpRoute.makeUnicastPrefixKey(route.rd, route.ip, route.mask);
                    if (replacements.has(prefixKey)) return;
                    const replacement = instance.routeMap.queryPrefix(route.ip, {
                        prefixLength: route.mask,
                        rd: isLabel ? undefined : BgpRoute.normalizeRd(route.rd),
                        bestPathOnly: true,
                        pageSize: 1,
                        includeTotal: false
                    }).list[0];
                    if (replacement) replacements.set(prefixKey, replacement);
                });
                instance.sendRouteBatch(Array.from(replacements.values()));
            }
        };

        const queueExisting = route => {
            if (!route || deleteKeys.has(route.routeKey)) return;
            deleteKeys.add(route.routeKey);
            withdrawnRoutes.push(route);
            if (deleteKeys.size >= 2000) flush();
        };

        const deleteInput = route => {
            generatedCount += 1;
            if (isUnicast) {
                const rd = BgpRoute.normalizeRd(route.rd ?? config.rd);
                if (hasExplicitPathId(route)) {
                    queueExisting(
                        instance.routeMap.get(
                            isLabel
                                ? BgpRoute.makeLabelUnicastKey(route.pathId, route.ip, route.mask)
                                : BgpRoute.makeUnicastKey(route.pathId, rd, route.ip, route.mask)
                        )
                    );
                } else {
                    let cursor = null;
                    do {
                        const page = instance.routeMap.queryPrefix(route.ip, {
                            prefixLength: route.mask,
                            rd: isLabel ? undefined : rd,
                            pageSize: 2000,
                            afterRouteId: cursor,
                            includeTotal: false
                        });
                        page.list.forEach(queueExisting);
                        cursor = page.nextCursor;
                    } while (cursor !== null);
                }
            } else {
                queueExisting(instance.routeMap.get(makeRouteLookupKey(addressFamily, route)));
            }
        };

        if (Array.isArray(config.routes)) {
            config.routes.forEach(deleteInput);
        } else if (isUnreachabilityFamily(addressFamily)) {
            // Withdrawal keys exclude Reporter TLVs.
            const sequence = buildNlriSequence({ ...config, count: config.count ?? 1 });
            for (let i = 0; i < sequence.count; i++) deleteInput(sequence.at(i));
        } else if (safi === BgpConst.BGP_SAFI_TYPE.SAFI_SR_POLICY) {
            const sequence = buildSrPolicySequence(config);
            for (let i = 0; i < sequence.count; i++) deleteInput(sequence.at(i));
        } else if (afi === BgpConst.BGP_AFI_TYPE.AFI_BGP_LS && config.rawNlri !== undefined) {
            deleteInput(config);
        } else if (
            afi === BgpConst.BGP_AFI_TYPE.AFI_BGP_LS ||
            isMulticastSafi(safi) ||
            config.nlriPatterns ||
            config.nlriRules
        ) {
            for (const route of iterateTreeRouteInputs(config)) deleteInput(route);
        } else if (isUnicastAddressFamily(addressFamily) && isAddPathGenerationEnabled(config)) {
            for (const route of iterateGeneratedUnicastRoutes(config, ipType)) deleteInput(route);
        } else if (safi === BgpConst.BGP_SAFI_TYPE.SAFI_VPN) {
            for (const route of iterateVpnRouteInputs(config)) deleteInput({ ...route, rd: config.rd });
        } else if (safi === BgpConst.BGP_SAFI_TYPE.SAFI_EVPN) {
            // Mutable labels/VNIs and gateways are not needed to identify an EVPN NLRI.
            if (Number(config.count ?? 1) !== 1) throw new Error('EVPN批量删除请提供routes列表');
            deleteInput(config);
        } else {
            forEachGeneratedRouteIp(ipType, config.prefix, config.mask, config.count, route =>
                deleteInput({ ...route, rd: config.rd, pathId: config.pathId })
            );
        }
        flush();
        if (generatedCount === 0) {
            this.messageHandler.sendSuccessResponse(
                messageId,
                { deleted: 0, total: instance.routeMap.size },
                '路由删除成功'
            );
            return;
        }

        this.messageHandler.sendSuccessResponse(messageId, { deleted, total: instance.routeMap.size }, '路由删除成功');
    }

    deleteAllRoutesByFamily(messageId, queryInfo) {
        this.assertRouteMutationsAvailable();
        const pending = this.deleteAllRoutesByFamilyNow(messageId, queryInfo);
        this.bulkRouteMutation = pending;
        return pending.finally(() => {
            if (this.bulkRouteMutation === pending) this.bulkRouteMutation = null;
        });
    }

    async deleteAllRoutesByFamilyNow(messageId, queryInfo) {
        try {
            const { addressFamily, routeType } = queryInfo;
            const { afi, safi } = getAfiAndSafi(addressFamily);
            const instance = this.bgpInstanceMap.get(BgpInstance.makeKey(0, afi, safi));
            if (!instance) {
                logger.error('实例不存在');
                this.messageHandler.sendErrorResponse(messageId, '实例不存在');
                return;
            }

            const result = instance.routeStore.withdrawInstanceRoutes(instance.instanceKey, {
                routeType,
                ...(hasEstablishedPeers(instance) ? { snapshot: true } : { includeRoutes: false })
            });
            try {
                await this.withdrawStoredGroupRoutes(result.routes);
            } finally {
                result.release?.();
            }
            const count = result.deleted;

            logger.info(`Deleted all ${count} routes for address family ${addressFamily}`);
            this.messageHandler.sendSuccessResponse(
                messageId,
                { deleted: count, total: instance.routeMap.size },
                `成功删除所有 ${count} 条路由`
            );
        } catch (error) {
            logger.error(`删除全部BGP路由失败: ${error.message}`);
            this.messageHandler.sendErrorResponse(messageId, error.message);
        }
    }

    generateSpecialTreeRoutes(messageId, config, options = {}) {
        const { afi, safi } = getAfiAndSafi(config.addressFamily);
        const instance = this.bgpInstanceMap.get(BgpInstance.makeKey(0, afi, safi));
        if (!instance) throw new Error('实例不存在');
        const managed = config.groupId !== undefined;
        if (managed && (typeof config.groupId !== 'string' || !config.groupId.trim()))
            throw new Error('路由组ID不能为空');
        if (!managed) this.assertRouteMutationsAvailable();
        const count = Array.isArray(config.routes) ? config.routes.length : Number(config.count);
        if (!Number.isSafeInteger(count) || count < 1) throw new Error('路由组数量必须为正整数');
        const isUnreachability = safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNREACHABILITY;
        const isQp = safi === BgpConst.BGP_SAFI_TYPE.SAFI_QP;
        const isVpn = safi === BgpConst.BGP_SAFI_TYPE.SAFI_VPN;
        const isEvpn = safi === BgpConst.BGP_SAFI_TYPE.SAFI_EVPN;
        const isLinkState = afi === BgpConst.BGP_AFI_TYPE.AFI_BGP_LS;
        if (
            !isQp &&
            !isVpn &&
            !isEvpn &&
            !isLinkState &&
            !isUnreachability &&
            !isMulticastSafi(safi) &&
            safi !== BgpConst.BGP_SAFI_TYPE.SAFI_MVPN
        )
            throw new Error('当前地址族不支持专用树生成');
        const context = buildAttributeRuleContext(config, Math.random, count);
        if (!context.enabled) throw new Error('路由组必须使用树属性配置');
        if (context.rules.some(rule => rule.type === 'addPath')) throw new Error('当前地址族不支持ADD-PATH节点');
        if (isUnreachability && !context.rules.some(rule => rule.type === 'mpNextHop'))
            throw new Error('不可达路由需要MP Next Hop节点');
        if (!isVpn && !isEvpn && context.rules.some(rule => rule.type === 'label'))
            throw new Error('当前地址族不支持Label节点');
        if (isQp && context.rules.some(rule => rule.type === 'mpNextHop'))
            throw new Error('QP的MP下一跳请通过BSID节点配置');
        if ((isVpn || isEvpn) && !context.rules.some(rule => rule.type === 'mpNextHop'))
            throw new Error('VPN/EVPN路由需要MP Next Hop节点');
        if (isMulticastSafi(safi) && !context.rules.some(rule => rule.type === 'mpNextHop'))
            throw new Error('组播路由需要MP Next Hop节点');
        if (isLinkState && !context.rules.some(rule => rule.type === 'mpNextHop'))
            throw new Error('Link-State路由需要MP Next Hop节点');
        const inputs = iterateTreeRouteInputs(config);
        const validateUpdate =
            isLinkState || isUnreachability
                ? this.createMpUpdateValidator(instance, isLinkState ? 'Link-State' : 'Unreachability')
                : null;
        // A generated SAFI 81 sequence shares one Reporter list. Only a varying
        // mask can change the NLRI size. Explicit inputs may have different TLVs.
        const fixedUpdateSize =
            (isLinkState || (isUnreachability && getNlriPattern(config, 'mask').mode === 'fixed')) &&
            !Array.isArray(config.routes) &&
            context.rules.every(rule => rule.mode === 'auto' || rule.mode === 'fixed');
        const assertEncodable = route => this.assertTreeRouteEncodable(instance, route);
        const configuredAttributes = context.attributeRules.map(rule => rule.type);
        const constantPathAttributes =
            !isEvpn &&
            // Link batches increment End.X alongside the link identifiers.
            !(isLinkState && (Array.isArray(config.routes) || (Number(config.routeType) === 2 && config.endXSid))) &&
            context.attributeRules.every(rule => rule.mode === 'fixed' || rule.mode === 'auto');
        let constantAttr = null;
        const applyEvpnAttributes = (input, attr) => {
            // Custom attributes already contain their complete BGP attribute headers.
            const custom = Buffer.from(attr.customAttr || '', 'hex');
            let hasPmsi = false;
            const pmsiValues = [];
            const encapsulations = [];
            for (let offset = 0; offset + 3 <= custom.length; ) {
                const extended = (custom[offset] & BgpConst.BGP_PATH_ATTR_FLAGS.EXTENDED_LENGTH) !== 0;
                const headerLength = extended ? 4 : 3;
                if (offset + headerLength > custom.length) break;
                const length = extended ? custom.readUInt16BE(offset + 2) : custom[offset + 2];
                const end = offset + headerLength + length;
                if (end > custom.length) break;
                if (custom[offset + 1] === BgpConst.BGP_PATH_ATTR.PMSI_TUNNEL) {
                    hasPmsi = true;
                    pmsiValues.push(custom.subarray(offset + headerLength, end));
                }
                if (custom[offset + 1] === BgpConst.BGP_PATH_ATTR.EXTENDED_COMMUNITIES)
                    for (let position = offset + headerLength; position + 8 <= end; position += 8)
                        encapsulations.push(`hex:${custom.subarray(position, position + 8).toString('hex')}`);
                offset = end;
            }
            let values = attr.extendedCommunities || [];
            const descriptorValues = attr.pathAttributes
                .filter(entry => entry.type === 'extendedCommunities')
                .flatMap(entry => entry.value);
            const configuredEncapsulation = [...values, ...descriptorValues, ...encapsulations]
                .map(value => (value.startsWith('encap:') ? `hex:${extendedCommunityHex(value)}` : value))
                .filter(value => /^hex:030c[\da-f]{12}$/i.test(value));
            if (input.routeType === 4) {
                const configuredImports = [...values, ...descriptorValues, ...encapsulations].filter(value =>
                    /^hex:0602[\da-f]{12}$/i.test(value)
                );
                const expected = input.esImportRt ? `hex:0602${input.esImportRt.replace(/:/g, '')}` : '';
                if (!expected && !configuredImports.length)
                    throw new Error('EVPN Type 4的ESI类型0/4/5需要显式ES-Import RT');
                if (expected && !configuredImports.includes(expected)) {
                    values = [...values, expected];
                    attr.extendedCommunities = values;
                    const descriptor = attr.pathAttributes.find(entry => entry.type === 'extendedCommunities');
                    if (descriptor) descriptor.value = [...descriptor.value, expected];
                    else attr.pathAttributes.push({ type: 'extendedCommunities', value: [expected] });
                }
            }
            const tunnelType =
                input.encapsulationType === 'vxlan' ? '0008' : input.encapsulationType === 'srv6' ? '000e' : '000a';
            if (configuredEncapsulation.some(value => !value.toLowerCase().endsWith(tunnelType)))
                throw new Error(
                    input.encapsulationType === 'vxlan'
                        ? 'VXLAN路由的Encapsulation Extended Community必须为VXLAN（8）'
                        : input.encapsulationType === 'srv6'
                          ? 'SRv6路由的Encapsulation Extended Community必须为IPv6 Tunnel（14）'
                          : 'MPLS路由的Encapsulation Extended Community必须为MPLS（10）'
                );
            if (input.encapsulationType === 'vxlan') {
                if (!configuredEncapsulation.length) {
                    const vxlan = 'hex:030c000000000008';
                    attr.extendedCommunities = [...values, vxlan];
                    const descriptor = attr.pathAttributes.find(entry => entry.type === 'extendedCommunities');
                    if (descriptor) descriptor.value = [...descriptor.value, vxlan];
                    else attr.pathAttributes.push({ type: 'extendedCommunities', value: [vxlan] });
                }
            }
            if (input.encapsulationType === 'srv6' && isEvpnPerEs(input)) {
                const esiLabel = 'hex:0601000000000030';
                const configuredEsiLabels = [...values, ...descriptorValues, ...encapsulations].filter(value =>
                    /^hex:0601[\da-f]{12}$/i.test(value)
                );
                if (configuredEsiLabels.some(value => value.toLowerCase() !== esiLabel))
                    throw new Error(
                        'EVPN SRv6 per-ES Local Bias的ESI Label Extended Community必须为all-active、Implicit NULL（3）'
                    );
                if (!configuredEsiLabels.length) {
                    attr.extendedCommunities = [...(attr.extendedCommunities || []), esiLabel];
                    const descriptor = attr.pathAttributes.find(entry => entry.type === 'extendedCommunities');
                    if (descriptor) descriptor.value = [...descriptor.value, esiLabel];
                    else attr.pathAttributes.push({ type: 'extendedCommunities', value: [esiLabel] });
                }
            }
            if (
                input.encapsulationType === 'srv6' &&
                input.routeType === 3 &&
                pmsiValues.some(
                    value =>
                        ![9, 21].includes(value.length) ||
                        value[0] !== 0 ||
                        value[1] !== 6 ||
                        value.subarray(2, 5).some(byte => byte !== 0)
                )
            )
                throw new Error(
                    'EVPN SRv6 Type 3的PMSI必须为Ingress Replication（6）、Flags和Label为0，Tunnel Identifier为PE IP地址'
                );
            if (input.routeType === 3 && !hasPmsi) {
                const tunnelId = Buffer.from(ipaddr.parse(input.originatingRouterIp).toByteArray());
                const label =
                    input.encapsulationType === 'vxlan'
                        ? input.vni
                        : input.encapsulationType === 'srv6'
                          ? 0
                          : input.label * 16;
                const value = Buffer.from([0, 6, (label >>> 16) & 255, (label >>> 8) & 255, label & 255]);
                const pmsi = Buffer.concat([
                    Buffer.from([
                        OPTIONAL_TRANSITIVE,
                        BgpConst.BGP_PATH_ATTR.PMSI_TUNNEL,
                        value.length + tunnelId.length
                    ]),
                    value,
                    tunnelId
                ]).toString('hex');
                attr.customAttr = (attr.customAttr || '') + pmsi;
                attr.pathAttributes.push({ type: 'custom', value: pmsi });
            }
            return attr;
        };
        const candidates = (function* () {
            let index = 0;
            for (const input of inputs) {
                if (isLinkState && Array.isArray(config.routes)) validateSidAdvertisement(input);
                const generated = getGeneratedAttributeValues(context, index);
                const nlri = isEvpn ? applyGeneratedEvpnNlri(input, generated) : input;
                const route = new BgpRoute(instance);
                instance.copyRouteNlriFields(route, nlri);
                if (isVpn) {
                    if (generated.rd !== undefined) route.rd = generated.rd;
                    if (generated.label !== undefined) route.label = generated.label;
                }
                route.nlriEncoding = BgpRoute.normalizeNlriEncoding(config.nlriEncoding);
                route.mpNextHop = BgpRoute.normalizeMpNextHop(generated.mpNextHop);
                if (
                    isMulticastSafi(safi) &&
                    afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 &&
                    route.mpNextHop &&
                    !net.isIPv4(route.mpNextHop)
                )
                    throw new Error('IPv4 组播路由需要 IPv4 MP Next Hop');
                if (
                    isUnreachability &&
                    route.mpNextHop &&
                    net.isIP(route.mpNextHop) !== (afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 ? 4 : 6)
                )
                    throw new Error('不可达路由的 MP Next Hop 必须与前缀同族');
                if (isQp) route.dqpn = generated.dqpn ?? null;
                if (
                    isEvpn &&
                    nlri.encapsulationType === 'srv6' &&
                    generated.mpNextHop &&
                    ipaddr.parse(generated.mpNextHop).kind() !== 'ipv6'
                )
                    throw new Error('EVPN SRv6的MP Next Hop必须为IPv6地址');
                const generatedAttr = isEvpn ? applyEvpnAttributes(nlri, generated.attr) : generated.attr;
                if (isLinkState && nlri.bgpLs?.length) generatedAttr.bgpLs = nlri.bgpLs;
                let attr =
                    constantAttr ||
                    instance.makeRouteAttr(null, {
                        customAttr: '',
                        rt: '',
                        ...generatedAttr,
                        attributePolicy: options.legacyAttributes ? 'legacy' : 'configured',
                        configuredAttributes
                    });
                if (constantPathAttributes && !constantAttr) constantAttr = freezeCanonicalAttr(attr);
                if (constantAttr) attr = constantAttr;
                route._routeAttr = attr;
                route.routeKey = makeRouteLookupKey(Number(config.addressFamily), route);
                if (validateUpdate && (index === 0 || !fixedUpdateSize)) validateUpdate(route);
                assertEncodable(route);
                index += 1;
                yield { routeKey: route.routeKey, ...instance.serializeRoute(route), attr };
            }
        })();
        return this.commitSpecialRouteCandidates(messageId, config, instance, candidates, context);
    }

    commitSpecialRouteCandidates(messageId, config, instance, candidates, context) {
        if (config.groupId !== undefined)
            return this.commitGeneratedRouteGroup(messageId, config, instance, candidates, context);
        const entries = Array.from(candidates, entry => ({
            routeKey: entry.routeKey,
            route: instance.hydrateRoute({ ...entry.route, routeKey: entry.routeKey, routeAttr: entry.attr }),
            attr: entry.attr
        }));
        this.assertUnmanagedRouteOwnership(
            instance,
            entries.map(entry => entry.route)
        );
        let inserted = 0;
        let updated = 0;
        let unchanged = 0;
        const stream = instance.createRouteBatchStream();
        for (let index = 0; index < entries.length; index += 2000) {
            const batch = entries.slice(index, index + 2000);
            const stats = instance.upsertRouteBatch(batch);
            inserted += stats.inserted;
            updated += stats.updated;
            unchanged += stats.unchanged;
            if (stats.changed || instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNREACHABILITY)
                stream.write(batch.map(entry => entry.route));
        }
        stream.end();
        this.messageHandler.sendSuccessResponse(
            messageId,
            { added: inserted, updated, unchanged, total: instance.routeMap.size },
            '路由生成成功'
        );
    }

    generateIpv4SrPolicyRoutes(messageId, config) {
        return this.generateSrPolicyRoutes(messageId, {
            ...config,
            addressFamily: BgpConst.BGP_ADDR_FAMILY.IPV4_SR_POLICY
        });
    }

    generateIpv6SrPolicyRoutes(messageId, config) {
        return this.generateSrPolicyRoutes(messageId, {
            ...config,
            addressFamily: BgpConst.BGP_ADDR_FAMILY.IPV6_SR_POLICY
        });
    }

    generateSrPolicyRoutes(messageId, config) {
        const { addressFamily } = config;
        const { afi, safi } = getAfiAndSafi(addressFamily);
        const instance = this.bgpInstanceMap.get(BgpInstance.makeKey(0, afi, safi));
        if (!instance) throw new Error('实例不存在');
        if (config.groupId === undefined) this.assertRouteMutationsAvailable();
        const sequence = Array.isArray(config.routes) ? null : buildSrPolicySequence(config);
        const count = sequence?.count ?? config.routes.length;
        const rules = buildAttributeRuleContext(
            {
                ...config,
                addressFamily,
                nlriRules: config.nlriRules ?? [
                    { type: 'mpNextHop', mode: config.mpNextHop ? 'fixed' : 'auto', value: config.mpNextHop }
                ]
            },
            Math.random,
            count
        );
        const candidates = this.iterateSrPolicyCandidates(instance, config, rules, sequence);
        return this.commitSpecialRouteCandidates(messageId, { ...config, addressFamily }, instance, candidates, rules);
    }

    // Check the complete UPDATE even if the session has not been established yet.
    createMpUpdateValidator(instance, familyName) {
        const probeSession = new BgpSession(0, '::1', this.bgpInstanceMap, this.messageHandler);
        probeSession.localIp = '::1';
        probeSession.routerId = this.bgpConfigData?.routerId || '192.0.2.1';
        probeSession.localAs = this.bgpConfigData?.localAs || 65000;
        probeSession.localCapFlags = BgpConst.BGP_CAP_FLAGS.FOUR_OCTET_AS;
        const probePeer = new BgpPeer(probeSession, instance);
        const types = BgpConst.BGP_PEER_TYPE;
        const confederation = this.bgpConfigData?.confederation;
        const peerTypes = confederation?.enabled
            ? [types.PEER_TYPE_CONFED_IBGP, types.PEER_TYPE_EBGP]
            : [types.PEER_TYPE_IBGP, types.PEER_TYPE_EBGP];
        if (confederation?.enabled && confederation.peers.length) peerTypes.push(types.PEER_TYPE_CONFED_EBGP);
        probeSession.confederationId = confederation?.enabled ? confederation.identifier : 0;
        const requireInternalAs4 = confederation?.enabled && membersRequireAs4(probeSession.localAs, confederation);
        return route => {
            // Inter-member updates can carry both LOCAL_PREF and an AS_CONFED_SEQUENCE.
            for (const peerType of peerTypes) {
                probeSession.peerType = peerType;
                probeSession.advertisedAs =
                    probeSession.confederationId && peerType === types.PEER_TYPE_EBGP
                        ? probeSession.confederationId
                        : probeSession.localAs;
                // Either representation can be larger. Legacy peers may need a second AS4_PATH.
                for (const capabilities of [0, BgpConst.BGP_CAP_FLAGS.FOUR_OCTET_AS]) {
                    if (requireInternalAs4 && peerType !== types.PEER_TYPE_EBGP && !capabilities) continue;
                    probeSession.peerCapFlags = capabilities;
                    if (probePeer.buildUpdateMpMsg([route], 0).index !== 1)
                        throw new Error(`${familyName} 无法编码到 ${BgpConst.BGP_MAX_PKT_SIZE} 字节的 BGP UPDATE 中`);
                }
            }
        };
    }

    *iterateSrPolicyCandidates(instance, config, rules, sequence) {
        const validateUpdate = this.createMpUpdateValidator(instance, 'SR Policy');
        const constant =
            !Array.isArray(config.routes) && rules.rules.every(rule => ['auto', 'fixed'].includes(rule.mode));
        let fixedAttr;
        let index = 0;
        for (const { distinguisher, color, endpoint, ...path } of iterateSrPolicyRoutes(config, sequence)) {
            const { attr, mpNextHop } = getGeneratedAttributeValues(rules, index++);
            const route = new BgpRoute(instance);
            Object.assign(route, { distinguisher, color, endpoint, mpNextHop: BgpRoute.normalizeMpNextHop(mpNextHop) });
            route.routeKey = makeSrPolicyRouteKey(route, instance.afi);
            if (fixedAttr) {
                route._routeAttr = fixedAttr;
            } else {
                applySrPolicyPathAttributes(attr, path);
                route._routeAttr = instance.makeRouteAttr(null, attr);
                validateUpdate(route);
                this.assertTreeRouteEncodable(instance, route);
                // Within one AFI all SR Policy NLRIs have the same wire length.
                if (constant) fixedAttr = route._routeAttr = freezeCanonicalAttr(route._routeAttr);
            }
            yield { routeKey: route.routeKey, ...instance.serializeRoute(route) };
        }
    }

    generateUnreachabilityRoutes(messageId, config) {
        const addressFamily = Number(config.addressFamily);
        if (!isUnreachabilityFamily(addressFamily)) throw new Error('当前地址族不支持不可达路由生成');
        return this.generateMpTreeRoutes(messageId, {
            ...config,
            addressFamily,
            routerId: this.bgpConfigData?.routerId,
            localAs: this.bgpConfigData?.localAs,
            nlriEncoding: 'mpReach'
        });
    }

    generateMulticastRoutes(messageId, config) {
        const addressFamily = Number(config.addressFamily);
        if (!isMulticastSafi(getAfiAndSafi(addressFamily).safi)) throw new Error('当前地址族不支持组播路由生成');
        return this.generateMpTreeRoutes(messageId, { ...config, addressFamily, nlriEncoding: 'mpReach' });
    }

    generateLinkStateRoutes(messageId, config) {
        const addressFamily = Number(config.addressFamily);
        if (![BgpConst.BGP_ADDR_FAMILY.LINK_STATE, BgpConst.BGP_ADDR_FAMILY.LINK_STATE_VPN].includes(addressFamily))
            throw new Error('当前地址族不支持Link-State路由生成');
        return this.generateMpTreeRoutes(messageId, { ...config, addressFamily });
    }

    generateMpTreeRoutes(messageId, config) {
        return this.generateSpecialTreeRoutes(messageId, withMpRouteDefaults(config));
    }

    generateVpnEvpnRoutes(messageId, config) {
        const family = Number(config.addressFamily);
        if (
            ![
                BgpConst.BGP_ADDR_FAMILY.VPNV4,
                BgpConst.BGP_ADDR_FAMILY.VPNV6,
                BgpConst.BGP_ADDR_FAMILY.L2VPN_EVPN
            ].includes(family)
        )
            throw new Error('当前地址族不支持VPN/EVPN路由生成');
        if (config.attributeRules !== undefined || config.nlriRules !== undefined || config.groupId !== undefined)
            return this.generateSpecialTreeRoutes(messageId, config);
        const attributes = [
            { type: 'origin', value: config.origin ?? BgpConst.BGP_ORIGIN_TYPE.IGP },
            { type: 'asPath', value: config.asPath ?? '' },
            { type: 'med', value: config.med ?? 0 },
            { type: 'localPref', value: config.localPref ?? 100 }
        ];
        if (config.communities) attributes.push({ type: 'communities', value: config.communities });
        if (config.extendedCommunities)
            attributes.push({ type: 'extendedCommunities', value: config.extendedCommunities });
        if (config.rt) {
            const targets = String(config.rt)
                .trim()
                .split(/\s+/)
                .filter(Boolean)
                .map(value => `rt:${value}`);
            const communities = attributes.find(rule => rule.type === 'extendedCommunities');
            if (communities)
                communities.value = [
                    ...(Array.isArray(communities.value) ? communities.value : [communities.value]),
                    ...targets
                ];
            else attributes.push({ type: 'extendedCommunities', value: targets });
        }
        if (config.customAttr) attributes.push({ type: 'custom', value: config.customAttr });
        return this.generateSpecialTreeRoutes(
            messageId,
            {
                ...config,
                count: config.count ?? 1,
                attributeRules: attributes,
                nlriRules: [
                    ...(!Array.isArray(config.routes)
                        ? [{ type: 'rd', mode: 'fixed', value: config.rd ?? '0:0' }]
                        : []),
                    ...(!Array.isArray(config.routes) &&
                    (family !== BgpConst.BGP_ADDR_FAMILY.L2VPN_EVPN || [1, 2, 3, 5].includes(Number(config.routeType)))
                        ? [
                              {
                                  type: config.encapsulationType === 'vxlan' ? 'vni' : 'label',
                                  mode: 'fixed',
                                  value:
                                      config.encapsulationType === 'vxlan'
                                          ? (config.vni ?? 1000)
                                          : (config.label ?? config.labelStart ?? 16)
                              }
                          ]
                        : []),
                    ...(family === BgpConst.BGP_ADDR_FAMILY.L2VPN_EVPN &&
                    Number(config.routeType) === 2 &&
                    (config.label2 !== undefined || config.vni2 !== undefined)
                        ? [
                              {
                                  type: config.encapsulationType === 'vxlan' ? 'vni2' : 'label2',
                                  mode: 'fixed',
                                  value: config.encapsulationType === 'vxlan' ? config.vni2 : config.label2
                              }
                          ]
                        : []),
                    {
                        type: 'mpNextHop',
                        mode: config.mpNextHop || config.nextHop ? 'fixed' : 'auto',
                        value: config.mpNextHop || config.nextHop || ''
                    }
                ]
            },
            { legacyAttributes: true }
        );
    }

    generateQpRoutes(messageId, config) {
        if (config.attributeRules !== undefined || config.nlriRules !== undefined || config.groupId !== undefined)
            return this.generateSpecialTreeRoutes(messageId, config);
        this.assertRouteMutationsAvailable();
        try {
            validateQpIpGenerationMode(config);
            if (config.ipGenerationMode === 'rangeIncrement')
                throw new Error('指定范围递增QP路由请使用树属性和NLRI规则');
            const { afi, safi } = getAfiAndSafi(config.addressFamily);
            const instance = this.bgpInstanceMap.get(BgpInstance.makeKey(0, afi, safi));
            if (!instance) {
                logger.error('实例不存在');
                this.messageHandler.sendErrorResponse(messageId, '实例不存在');
                return;
            }

            const nextCustomAttr = config.customAttr || '';
            const randomAsPathContext = buildRandomAsPathGenerationContext(config);
            const hasAttrChanged = instance.customAttr !== nextCustomAttr;
            this.assertLegacyAttributeRefreshAllowed(instance, hasAttrChanged);
            if (
                instance.routeStore
                    .listRouteGroups()
                    .some(group => group.addressFamily === Number(config.addressFamily))
            ) {
                const ipType = afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 ? BgpConst.IP_TYPE.IPV4 : BgpConst.IP_TYPE.IPV6;
                forEachQpGeneratedRoute(config, ipType, route => this.assertUnmanagedRouteOwnership(instance, [route]));
            }
            if (hasAttrChanged) {
                instance.customAttr = nextCustomAttr;
            }
            const routeBatchStream = hasAttrChanged ? null : instance.createRouteBatchStream();

            // 生成路由：IPv4 QP 使用 IPv4 前缀格式，IPv6 QP 使用 IPv6 前缀格式
            const ipType =
                config.addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_QP
                    ? BgpConst.IP_TYPE.IPV4
                    : BgpConst.IP_TYPE.IPV6;
            let inserted = 0;
            let updated = 0;
            let unchanged = 0;
            let entries = [];
            const flush = () => {
                if (entries.length === 0) return;
                const batch = entries;
                entries = [];
                const stats = instance.upsertRouteBatch(batch);
                inserted += stats.inserted;
                updated += stats.updated;
                unchanged += stats.unchanged;
                if (stats.changed > 0 && routeBatchStream) routeBatchStream.write(batch.map(entry => entry.route));
            };
            const generatedCount = forEachQpGeneratedRoute(config, ipType, route => {
                const key = BgpRoute.makeQpKey(route.dqpn, route.ip, route.mask);
                const generatedAsPath = randomAsPathContext.enabled
                    ? getGeneratedRandomAsPath(randomAsPathContext)
                    : undefined;
                const bgpRoute = new BgpRoute(instance);
                bgpRoute.ip = route.ip;
                bgpRoute.mask = route.mask;
                bgpRoute.dqpn = route.dqpn;
                const attr = instance.makeRouteAttr(null, {
                    nextHop: route.bsid,
                    customAttr: instance.customAttr,
                    asPath: generatedAsPath
                });
                bgpRoute._routeAttr = attr;
                entries.push({ routeKey: key, route: bgpRoute, attr });
                if (entries.length >= 2000) flush();
            });
            flush();
            if (routeBatchStream) routeBatchStream.end();
            if (generatedCount === 0) {
                this.messageHandler.sendSuccessResponse(
                    messageId,
                    { added: 0, updated: 0, unchanged: 0, total: instance.routeMap.size },
                    'QP路由生成成功'
                );
                return;
            }

            if (hasAttrChanged) {
                updated += instance.refreshRouteAttrs(null, { customAttr: instance.customAttr });
                instance.sendRoute();
            }

            this.messageHandler.sendSuccessResponse(
                messageId,
                { added: inserted, updated, unchanged, total: instance.routeMap.size },
                'QP路由生成成功'
            );
        } catch (error) {
            logger.error(`QP路由生成失败: ${error.message}`);
            this.messageHandler.sendErrorResponse(messageId, error.message);
        }
    }

    deleteQpRoute(messageId, config) {
        if (Array.isArray(config.routes) || config.nlriPatterns) return this.deleteRoute(messageId, config);
        if (Object.hasOwn(config, 'dqpn') || config.startDqpn === null)
            return this.deleteRoute(messageId, {
                ...config,
                routes: [
                    {
                        ip: config.ip ?? config.prefix,
                        mask: config.mask,
                        dqpn: Object.hasOwn(config, 'dqpn') ? config.dqpn : config.startDqpn
                    }
                ]
            });
        this.assertRouteMutationsAvailable();
        try {
            validateQpIpGenerationMode(config);
            if (config.ipGenerationMode === 'rangeIncrement')
                throw new Error('指定范围递增QP路由请通过已生成路由快照或路由组撤销');
            const { afi, safi } = getAfiAndSafi(config.addressFamily);
            const instance = this.bgpInstanceMap.get(BgpInstance.makeKey(0, afi, safi));
            if (!instance) {
                logger.error('实例不存在');
                this.messageHandler.sendErrorResponse(messageId, '实例不存在');
                return;
            }

            const ipType =
                config.addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_QP
                    ? BgpConst.IP_TYPE.IPV4
                    : BgpConst.IP_TYPE.IPV6;
            let withdrawnRoutes = [];
            let deleteKeys = [];
            let deleted = 0;
            const flush = () => {
                if (deleteKeys.length === 0) return;
                const stats = instance.deleteRouteBatch(deleteKeys);
                deleted += stats.deleted;
                deleteKeys = [];
                if (stats.deleted > 0) instance.withdrawRoute(withdrawnRoutes);
                withdrawnRoutes = [];
            };
            const generatedCount = forEachQpGeneratedRoute(
                config,
                ipType,
                route => {
                    const key = BgpRoute.makeQpKey(route.dqpn, route.ip, route.mask);
                    const bgpRoute = instance.routeMap.get(key);
                    if (bgpRoute) {
                        withdrawnRoutes.push(bgpRoute);
                        deleteKeys.push(key);
                        if (deleteKeys.length >= 2000) flush();
                    }
                },
                { requireBsid: false }
            );
            flush();
            if (generatedCount === 0) {
                this.messageHandler.sendSuccessResponse(
                    messageId,
                    { deleted: 0, total: instance.routeMap.size },
                    'QP路由删除成功'
                );
                return;
            }

            this.messageHandler.sendSuccessResponse(
                messageId,
                { deleted, total: instance.routeMap.size },
                'QP路由删除成功'
            );
        } catch (error) {
            logger.error(`QP路由删除失败: ${error.message}`);
            this.messageHandler.sendErrorResponse(messageId, error.message);
        }
    }

    deletePeer(messageId, peerRecord) {
        // 查询实例是否存在
        const { afi, safi } = getAfiAndSafi(peerRecord.addressFamily);
        const instance = this.bgpInstanceMap.get(BgpInstance.makeKey(0, afi, safi));
        if (!instance) {
            logger.error('实例不存在');
            this.messageHandler.sendErrorResponse(messageId, '实例不存在');
            return;
        }

        // 查询session是否存在
        const sessionKey = BgpSession.makeKey(0, peerRecord.peerIp);
        const session = this.bgpSessionMap.get(sessionKey);
        if (!session) {
            logger.error('session不存在');
            this.messageHandler.sendErrorResponse(messageId, 'session不存在');
            return;
        }

        // 查询peer是否存在
        const peer = instance.peerMap.get(peerRecord.peerIp);
        if (!peer) {
            logger.error('peer不存在');
            this.messageHandler.sendErrorResponse(messageId, 'peer不存在');
            return;
        }

        // 删除peer
        instance.peerMap.delete(peerRecord.peerIp);
        const addressFamilyFlag = getAddressFamilyFlag(peerRecord.addressFamily);
        if (addressFamilyFlag) {
            session.localAddrFamilyFlags = CommonUtils.BIT_RESET(session.localAddrFamilyFlags, addressFamilyFlag);
        }
        // 查询是否还有其他实例使用该Session
        let hasOtherInstance = false;
        this.bgpInstanceMap.forEach((tempInstance, _) => {
            if (tempInstance.peerMap.size > 0) {
                tempInstance.peerMap.forEach((tempPeer, _) => {
                    const peerSessionKey = BgpSession.makeKey(0, tempPeer.session.peerIp);
                    if (peerSessionKey === sessionKey) {
                        hasOtherInstance = true;
                    }
                });
            }
        });

        if (!hasOtherInstance) {
            // 删除session
            session.clearSession();
            session.resetSession();
            this.bgpSessionMap.delete(sessionKey);
        } else {
            // 更新session的peerMap
            session.resetSession();
        }

        this.messageHandler.sendSuccessResponse(messageId, null, 'peer删除成功');
    }

    getRoutes(messageId, queryInfo) {
        const { addressFamily, page, pageSize, routeType } = queryInfo;
        const { afi, safi } = getAfiAndSafi(addressFamily);
        const instance = this.bgpInstanceMap.get(BgpInstance.makeKey(0, afi, safi));
        if (!instance) {
            logger.error('实例不存在');
            this.messageHandler.sendErrorResponse(messageId, '实例不存在');
            return;
        }

        const result = instance.queryRoutePage({ page, pageSize, routeType });
        this.messageHandler.sendSuccessResponse(messageId, { list: result.list, total: result.total }, '路由查询成功');
    }

    getRouteDetail(messageId, queryInfo) {
        const { addressFamily, route } = queryInfo;
        const { afi, safi } = getAfiAndSafi(addressFamily);
        const instance = this.bgpInstanceMap.get(BgpInstance.makeKey(0, afi, safi));
        if (!instance) {
            logger.error('实例不存在');
            this.messageHandler.sendErrorResponse(messageId, '实例不存在');
            return;
        }

        const key = makeRouteLookupKey(addressFamily, route);
        const bgpRoute = instance.routeMap.get(key);
        if (!bgpRoute) {
            logger.error(`路由不存在: ${key}`);
            this.messageHandler.sendErrorResponse(messageId, '路由不存在');
            return;
        }

        const routeInfo = bgpRoute.getRouteInfo(instance.getRouteAttr(bgpRoute));
        const decoded = decodeCustomRouteAttributes(routeInfo);
        if (Object.keys(decoded).length) routeInfo.decodedCustomAttributes = decoded;
        const attrEntry = instance.getRouteAttrEntry(bgpRoute);
        routeInfo.attrId = bgpRoute.attrId || '';
        routeInfo.attrRefCount = attrEntry?.refCount || 0;

        this.messageHandler.sendSuccessResponse(messageId, routeInfo, '路由详情查询成功');
    }

    generateMvpnRoutes(messageId, config) {
        if (config.attributeRules !== undefined || config.nlriRules !== undefined || config.groupId !== undefined)
            return this.generateSpecialTreeRoutes(messageId, config);
        this.assertRouteMutationsAvailable();
        const { afi, safi } = getAfiAndSafi(config.addressFamily);
        const instance = this.bgpInstanceMap.get(BgpInstance.makeKey(0, afi, safi));
        if (!instance) {
            this.messageHandler.sendErrorResponse(messageId, '实例不存在');
            return;
        }

        const randomAsPathContext = buildRandomAsPathGenerationContext(config);
        const nextRt = config.rt || '';
        const hasAttrChanged = instance.rt !== nextRt;
        this.assertLegacyAttributeRefreshAllowed(instance, hasAttrChanged);
        if (instance.routeStore.listRouteGroups().some(group => group.addressFamily === Number(config.addressFamily))) {
            forEachMvpnGeneratedRoute(config, route => this.assertUnmanagedRouteOwnership(instance, [route]));
        }
        const routeBatchStream = hasAttrChanged ? null : instance.createRouteBatchStream();
        let inserted = 0;
        let updated = 0;
        let unchanged = 0;
        let entries = [];
        const flush = () => {
            if (entries.length === 0) return;
            const batch = entries;
            entries = [];
            const stats = instance.upsertRouteBatch(batch);
            inserted += stats.inserted;
            updated += stats.updated;
            unchanged += stats.unchanged;
            if (stats.changed > 0 && routeBatchStream) routeBatchStream.write(batch.map(entry => entry.route));
        };

        const generatedCount = forEachMvpnGeneratedRoute(config, route => {
            const routeKey = makeMvpnRouteKey(route);
            const bgpRoute = new BgpRoute(instance);
            instance.copyRouteNlriFields(bgpRoute, route);
            const attr = instance.makeRouteAttr(null, {
                rt: nextRt,
                asPath: randomAsPathContext.enabled ? getGeneratedRandomAsPath(randomAsPathContext) : undefined
            });
            bgpRoute._routeAttr = attr;
            entries.push({ routeKey, route: bgpRoute, attr });
            if (entries.length >= 2000) flush();
        });
        flush();
        instance.rt = nextRt;
        if (routeBatchStream) routeBatchStream.end();
        if (hasAttrChanged) {
            updated += instance.refreshRouteAttrs(null, { rt: instance.rt });
            instance.sendRoute();
        }
        this.messageHandler.sendSuccessResponse(
            messageId,
            { added: inserted, updated, unchanged, total: instance.routeMap.size },
            `MVPN路由生成成功，共${generatedCount}条`
        );
    }

    deleteMvpnRoutes(messageId, config) {
        if (Array.isArray(config.routes) || config.nlriPatterns || config.nlriRules)
            return this.deleteRoute(messageId, config);
        if (Number(config.routeType) === BgpConst.BGP_MVPN_ROUTE_TYPE.LEAF_AD && config.leafRouteKey)
            return this.deleteRoute(messageId, { ...config, routes: [config] });
        this.assertRouteMutationsAvailable();
        const { afi, safi } = getAfiAndSafi(config.addressFamily);
        const instance = this.bgpInstanceMap.get(BgpInstance.makeKey(0, afi, safi));
        if (!instance) {
            logger.error('实例不存在');
            this.messageHandler.sendErrorResponse(messageId, '实例不存在');
            return;
        }

        let withdrawnRoutes = [];
        let deleteKeys = [];
        let deleted = 0;
        const flush = () => {
            if (deleteKeys.length === 0) return;
            const stats = instance.deleteRouteBatch(deleteKeys);
            deleted += stats.deleted;
            deleteKeys = [];
            if (stats.deleted > 0) instance.withdrawRoute(withdrawnRoutes);
            withdrawnRoutes = [];
        };
        const generatedCount = forEachMvpnGeneratedRoute(config, route => {
            const routeKey = makeMvpnRouteKey(route);
            const bgpRoute = instance.routeMap.get(routeKey);
            if (bgpRoute) {
                withdrawnRoutes.push(bgpRoute);
                deleteKeys.push(routeKey);
                if (deleteKeys.length >= 2000) flush();
            }
        });
        flush();
        this.messageHandler.sendSuccessResponse(
            messageId,
            { deleted, total: instance.routeMap.size },
            generatedCount === 0 ? '路由删除成功' : 'MVPN路由删除成功'
        );
    }

    importRoutes(messageId, config) {
        this.assertRouteMutationsAvailable();
        const { addressFamily, routes, announce = true, instanceAttrs = {} } = config;
        const routeList = Array.isArray(routes) ? routes : [];
        const { afi, safi } = getAfiAndSafi(addressFamily);
        const instance = this.bgpInstanceMap.get(BgpInstance.makeKey(0, afi, safi));
        if (!instance) {
            logger.error('实例不存在');
            this.messageHandler.sendErrorResponse(messageId, '实例不存在');
            return;
        }

        if (instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNREACHABILITY) {
            for (const route of routeList) {
                assertNoAddPath(route);
                route.reporters = normalizeReporters(route.reporters);
            }
        }

        const hasInstanceAttrChanged =
            (instanceAttrs.customAttr !== undefined && instance.customAttr !== (instanceAttrs.customAttr || '')) ||
            (instanceAttrs.rt !== undefined && instance.rt !== (instanceAttrs.rt || ''));

        this.assertUnmanagedRouteOwnership(instance, routeList);
        this.assertLegacyAttributeRefreshAllowed(instance, hasInstanceAttrChanged);
        if (instanceAttrs.customAttr !== undefined) {
            instance.customAttr = instanceAttrs.customAttr || '';
        }
        if (instanceAttrs.rt !== undefined) {
            instance.rt = instanceAttrs.rt || '';
        }
        if (hasInstanceAttrChanged) {
            const attrOverrides = {};
            if (instanceAttrs.customAttr !== undefined) {
                attrOverrides.customAttr = instance.customAttr;
            }
            if (instanceAttrs.rt !== undefined) {
                attrOverrides.rt = instance.rt;
            }
            instance.refreshRouteAttrs(null, attrOverrides);
        }

        const entries = [];
        routeList.forEach(route => {
            let key;
            if (Number(addressFamily) === BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST) {
                route.pathId = BgpRoute.normalizePathId(route.pathId);
                key = BgpRoute.makeLabelUnicastKey(route.pathId, route.ip, route.mask);
            } else if (isUnicastAddressFamily(addressFamily)) {
                route.rd = BgpRoute.normalizeRd(route.rd);
                route.pathId = BgpRoute.normalizePathId(route.pathId);
                key = BgpRoute.makeUnicastKey(route.pathId, route.rd, route.ip, route.mask);
            } else if (instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_SR_POLICY) {
                key = makeSrPolicyRouteKey(route, instance.afi);
            } else if (instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_MDT) {
                key = makeMdtRouteKey(route);
            } else if (instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_MVPN) {
                key = makeMvpnRouteKey(route);
            } else if (
                addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_QP ||
                addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV6_QP
            ) {
                key = BgpRoute.makeQpKey(route.dqpn, route.ip, route.mask);
            } else {
                key = BgpRoute.makeKey(route.ip, route.mask);
            }

            const bgpRoute = new BgpRoute(instance);
            instance.copyRouteNlriFields(bgpRoute, route);
            const attr = instance.makeRouteAttr(null, getImportedRouteAttr(instance, route));
            bgpRoute._routeAttr = attr;
            entries.push({ routeKey: key, route: bgpRoute, attr });
        });

        const stats = instance.upsertRouteBatch(entries);
        if (announce && stats.changed > 0) {
            instance.sendRouteBatch(entries.map(entry => entry.route));
        }
        if (announce && hasInstanceAttrChanged) {
            instance.sendRoute();
        }

        this.messageHandler.sendSuccessResponse(
            messageId,
            {
                added: stats.inserted,
                updated: stats.updated,
                unchanged: stats.unchanged,
                total: stats.total
            },
            '路由导入成功'
        );
    }
}

if (require.main === module) {
    new BgpWorker(); // 启动监听
}

module.exports = BgpWorker;
module.exports.formatBgpListenError = formatBgpListenError;
