const BgpConst = require('../../const/bgpConst');
const ipaddr = require('ipaddr.js');
const { writeUInt16, writeUInt32, ipToBytes } = require('../../utils/ipUtils');
const { getAddrFamilyType, getAfiAndSafi, getAddressFamilyFlag } = require('../../utils/bgp/bgpUtils');
const { parseBgpPacket, getBgpPacketSummary } = require('../../utils/bgp/bgpPacketParser');
const { parseBgpRawPacket } = require('../../utils/bgp/bgpRawPacket');
const logger = require('../../log/logger');
const CommonUtils = require('../../utils/commonUtils');
const BgpInstance = require('./bgpInstance');

const unreachabilityFlags =
    BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV4_UNREACHABILITY |
    BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV6_UNREACHABILITY;
// Families that require both local and remote MP capabilities before sending routes.
const negotiatedFamilies = [
    BgpConst.BGP_ADDR_FAMILY.IPV4_UNREACHABILITY,
    BgpConst.BGP_ADDR_FAMILY.IPV6_UNREACHABILITY,
    BgpConst.BGP_ADDR_FAMILY.IPV4_MULTICAST,
    BgpConst.BGP_ADDR_FAMILY.IPV6_MULTICAST,
    BgpConst.BGP_ADDR_FAMILY.IPV4_MDT,
    BgpConst.BGP_ADDR_FAMILY.VPNV4,
    BgpConst.BGP_ADDR_FAMILY.VPNV6,
    BgpConst.BGP_ADDR_FAMILY.IPV4_SR_POLICY,
    BgpConst.BGP_ADDR_FAMILY.IPV6_SR_POLICY,
    BgpConst.BGP_ADDR_FAMILY.L2VPN_EVPN,
    BgpConst.BGP_ADDR_FAMILY.LINK_STATE,
    BgpConst.BGP_ADDR_FAMILY.LINK_STATE_VPN
];

class BgpSession {
    constructor(vrfIndex, peerIp, instanceMap, messageHandler) {
        this.socket = null;
        this.packetBuffer = Buffer.alloc(0); // 添加缓冲区用于存储不完整的报文
        this.messageHandler = messageHandler;
        this.vrfIndex = vrfIndex;
        this.localIp = this.socket ? this.socket.localAddress : 'N/A';
        this.peerIp = peerIp;
        this.instanceMap = instanceMap;
        // 本地能力标志 - 使用整数存储位标志
        this.localCapFlags = 0;
        // 远端能力标志 - 使用整数存储位标志
        this.peerCapFlags = 0;
        // 本地使能的地址族
        this.localAddrFamilyFlags = 0;
        this.advertisedAddrFamilyFlags = 0;
        // 远端使能的地址族
        this.peerAddrFamilyFlags = 0;
        // 本地角色
        this.localRole = BgpConst.BGP_ROLE_TYPE.ROLE_INVALID;
        // 远端角色
        this.peerRole = BgpConst.BGP_ROLE_TYPE.ROLE_INVALID;
        // 远端open报文可选参数
        this.openCapCustom = '';
        this.unreachabilityCapability = null;
        // Peer Type
        this.peerType = BgpConst.BGP_PEER_TYPE.PEER_TYPE_INVALID;
        this.localAddPathMap = new Map();
        this.peerAddPathMap = new Map();
        this.peerExtendedNextHopFamilies = new Set();

        this.sessState = BgpConst.BGP_PEER_STATE.IDLE;
        this.holdTime = 0;
        this.holdTimer = null;
    }

    // 更新session状态
    changeSessionFsmState(sessionState) {
        // 更新peer状态
        this.instanceMap.forEach((instance, _) => {
            this.changePeerState(instance, sessionState);
        });

        // 更新状态
        this.sessState = sessionState;
    }

    changePeerState(instance, sessionState) {
        instance.changePeerState(this.peerIp, sessionState);
    }

    recvMsg(data) {
        this.handleBgpPacket(data);
    }

    tcpConnectSuccess(socket) {
        this.socket = socket;
        this.packetBuffer = Buffer.alloc(0);
        this.peerCapFlags = 0;
        this.peerAddrFamilyFlags = 0;
        this.peerAddPathMap.clear();
        this.peerExtendedNextHopFamilies.clear();
        this.peerRole = BgpConst.BGP_ROLE_TYPE.ROLE_INVALID;

        // 更新peer的localIp
        this.localIp = this.socket ? this.socket.localAddress : 'N/A';

        this.changeSessionFsmState(BgpConst.BGP_PEER_STATE.CONNECT);
        // 连接建立成功之后就发送open报文
        this.sendOpenMsg();
        this.changeSessionFsmState(BgpConst.BGP_PEER_STATE.OPEN_SENT);
        this.startHoldTimer();
    }

    clearSession() {
        this.clearHoldTimer();
        this.packetBuffer = Buffer.alloc(0);
        this.peerCapFlags = 0;
        this.peerAddrFamilyFlags = 0;
        this.peerRole = BgpConst.BGP_ROLE_TYPE.ROLE_INVALID;
        this.openCapCustom = '';
        this.unreachabilityCapability = null;
        this.localCapFlags = 0;
        this.localAddrFamilyFlags = 0;
        this.advertisedAddrFamilyFlags = 0;
        this.localRole = BgpConst.BGP_ROLE_TYPE.ROLE_INVALID;
        this.localAddPathMap.clear();
        this.peerAddPathMap.clear();
        this.peerExtendedNextHopFamilies.clear();
    }

    isExtendedNextHopEnabled(afi, safi, nextHopAfi) {
        return (
            CommonUtils.BIT_TEST(this.localCapFlags, BgpConst.BGP_CAP_FLAGS.EXTENDED_NEXT_HOP_ENCODING) &&
            this.peerExtendedNextHopFamilies.has(`${Number(afi)}|${Number(safi)}|${Number(nextHopAfi)}`)
        );
    }

    static makeAfiSafiKey(afi, safi) {
        return `${afi}|${safi}`;
    }

    setLocalAddPath(afi, safi, mode = BgpConst.BGP_ADD_PATH_TYPE.SEND_RECEIVE) {
        this.localAddPathMap.set(BgpSession.makeAfiSafiKey(afi, safi), Number(mode));
    }

    setPeerAddPath(afi, safi, mode) {
        this.peerAddPathMap.set(BgpSession.makeAfiSafiKey(afi, safi), Number(mode));
    }

    canSendAddPath(mode) {
        return mode === BgpConst.BGP_ADD_PATH_TYPE.SEND_ONLY || mode === BgpConst.BGP_ADD_PATH_TYPE.SEND_RECEIVE;
    }

    canReceiveAddPath(mode) {
        return mode === BgpConst.BGP_ADD_PATH_TYPE.RECEIVE_ONLY || mode === BgpConst.BGP_ADD_PATH_TYPE.SEND_RECEIVE;
    }

    isAddPathSendEnabled(afi, safi) {
        const key = BgpSession.makeAfiSafiKey(afi, safi);
        return (
            this.canSendAddPath(this.localAddPathMap.get(key)) && this.canReceiveAddPath(this.peerAddPathMap.get(key))
        );
    }

    isAddPathReceiveEnabled(afi, safi) {
        const key = BgpSession.makeAfiSafiKey(afi, safi);
        return (
            this.canSendAddPath(this.peerAddPathMap.get(key)) && this.canReceiveAddPath(this.localAddPathMap.get(key))
        );
    }

    getAddPathReceiveInfo(afi, safi) {
        return { enabled: this.isAddPathReceiveEnabled(afi, safi) };
    }

    getAddPathSendParseContext() {
        return {
            unreachabilityCapability: this.unreachabilityCapability,
            getAddPathReceiveInfo: (afi, safi) => ({ enabled: this.isAddPathSendEnabled(afi, safi) }),
            isAddPathReceiveEnabled: (afi, safi) => this.isAddPathSendEnabled(afi, safi)
        };
    }

    resetSession() {
        this.clearHoldTimer();
        if (this.socket) {
            this.changeSessionFsmState(BgpConst.BGP_PEER_STATE.IDLE);
            this.sendNotification(
                BgpConst.BGP_ERROR_CODE.CONNECTION_REJECTED,
                BgpConst.BGP_ERROR_CONNECTION_REJECTED_SUBCODE.OTHER_CONFIGURATION_CHANGE
            );
            this.socket.destroy();
            this.socket = null;
        }
    }

    getHoldTimeMs() {
        const holdTimeSeconds = Number(this.holdTime);
        if (!Number.isFinite(holdTimeSeconds) || holdTimeSeconds <= 0) {
            return 0;
        }

        return Math.floor(holdTimeSeconds) * 1000;
    }

    clearHoldTimer() {
        if (this.holdTimer) {
            clearTimeout(this.holdTimer);
            this.holdTimer = null;
        }
    }

    startHoldTimer() {
        const holdTimeMs = this.getHoldTimeMs();
        this.clearHoldTimer();

        if (!this.socket || this.socket.destroyed || holdTimeMs <= 0) {
            return;
        }

        this.holdTimer = setTimeout(() => {
            this.handleHoldTimerExpired();
        }, holdTimeMs);
        if (typeof this.holdTimer.unref === 'function') {
            this.holdTimer.unref();
        }
    }

    refreshHoldTimer() {
        this.startHoldTimer();
    }

    handleHoldTimerExpired() {
        if (!this.socket || this.socket.destroyed) {
            this.clearHoldTimer();
            return;
        }

        logger.warn(`${this.peerIp} hold timer expired`);
        this.clearHoldTimer();
        this.changeSessionFsmState(BgpConst.BGP_PEER_STATE.IDLE);
        this.sendNotification(BgpConst.BGP_ERROR_CODE.HOLD_TIMER_EXPIRED, 0);
        this.socket.destroy();
        this.socket = null;
        this.packetBuffer = Buffer.alloc(0);
    }

    handleSocketClosed(socket) {
        if (this.socket !== socket) {
            return;
        }

        this.clearHoldTimer();
        this.socket = null;
        this.packetBuffer = Buffer.alloc(0);
        this.changeSessionFsmState(BgpConst.BGP_PEER_STATE.IDLE);
    }

    static makeKey(vrfIndex, peerIp) {
        // Socket addresses use compressed IPv6 even when the configured peer does not.
        const address =
            typeof peerIp === 'string' && peerIp.includes(':') && ipaddr.isValid(peerIp)
                ? ipaddr.parse(peerIp).toString()
                : peerIp;
        return `${vrfIndex}|${address}`;
    }

    static parseKey(key) {
        const [vrfIndex, peerIp] = key.split('|');
        return { vrfIndex: parseInt(vrfIndex), peerIp };
    }

    parseBgpHeader(buffer) {
        if (buffer.length < BgpConst.BGP_HEAD_LEN) {
            return null;
        }

        const marker = buffer.subarray(0, 16).toString('hex');
        const length = buffer.readUInt16BE(16);
        const type = buffer.readUInt8(18);

        return { marker, length, type };
    }

    sendOpenMsg() {
        const buf = this.buildOpenMsg();
        this.socket.write(buf);
        const parsedPacket = parseBgpPacket(buf, this);
        // Use the capabilities actually sent, including any custom OPEN parameters.
        this.advertisedAddrFamilyFlags = 0;
        for (const cap of parsedPacket.capabilities || []) {
            if (cap.code === BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS) {
                this.advertisedAddrFamilyFlags |= getAddressFamilyFlag(getAddrFamilyType(cap.afi, cap.safi));
            }
        }
        logger.info(`${this.peerIp} send open msg ${getBgpPacketSummary(parsedPacket)}`);
    }

    resetPeer() {
        this.instanceMap.forEach((instance, _) => {
            instance.resetPeer(this.peerIp);
        });
    }

    rejectOpen(subcode, data) {
        const socket = this.socket;
        this.sendNotification(BgpConst.BGP_ERROR_CODE.OPEN_MESSAGE_ERROR, subcode, data);
        socket?.destroy();
        this.handleSocketClosed(socket);
        return false;
    }

    acceptOpenPeer(packet) {
        if (!packet.valid) return this.rejectOpen(0);
        // RFC 6793: negotiated AS4 carries the peer's actual ASN in place of My AS.
        const as4Capability =
            CommonUtils.BIT_TEST(this.localCapFlags, BgpConst.BGP_CAP_FLAGS.FOUR_OCTET_AS) &&
            packet.capabilities.find(cap => cap.code === BgpConst.BGP_OPEN_CAP_CODE.FOUR_OCTET_AS);
        const peerAs = as4Capability ? as4Capability.as4 : packet.asn;
        if (!this.confederationId) {
            this.peerType =
                Number(this.localAs) === peerAs
                    ? BgpConst.BGP_PEER_TYPE.PEER_TYPE_IBGP
                    : BgpConst.BGP_PEER_TYPE.PEER_TYPE_EBGP;
            return true;
        }

        // The configured confederation relationship already determined our outbound OPEN.
        if (Number(this.peerAs) !== peerAs) {
            logger.warn(`${this.peerIp} expected peer AS ${this.peerAs}, received ${peerAs}`);
            return this.rejectOpen(BgpConst.BGP_ERROR_OPEN_MESSAGE_SUBCODE.BAD_PEER_AS);
        }
        if (this.requiresConfedAs4 && !as4Capability) {
            // RFC 5492 section 5: include the missing capability TLV in the NOTIFICATION.
            return this.rejectOpen(BgpConst.BGP_ERROR_OPEN_MESSAGE_SUBCODE.UNSUPPORTED_CAPABILITY, [
                BgpConst.BGP_OPEN_CAP_CODE.FOUR_OCTET_AS,
                4,
                ...writeUInt32(this.advertisedAs)
            ]);
        }
        return true;
    }

    handleBgpPacket(buffer) {
        // 将新接收的数据追加到缓冲区
        this.packetBuffer = Buffer.concat([this.packetBuffer, buffer]);

        // 循环处理缓冲区中的完整报文
        while (this.packetBuffer.length >= BgpConst.BGP_HEAD_LEN) {
            const header = this.parseBgpHeader(this.packetBuffer);

            // 如果缓冲区中的数据不足以构成一个完整的报文，等待更多数据
            if (this.packetBuffer.length < header.length) {
                break;
            }

            // 提取完整的报文
            const packet = this.packetBuffer.subarray(0, header.length);
            const parsedPacket = parseBgpPacket(packet, this);
            this.refreshHoldTimer();

            if (header.type === BgpConst.BGP_PACKET_TYPE.OPEN) {
                logger.info(`${this.peerIp} recv open message ${JSON.stringify(parsedPacket)}`);
                logger.info(`${this.peerIp} recv open message ${getBgpPacketSummary(parsedPacket)}`);
                if (!this.acceptOpenPeer(parsedPacket)) return;

                // 解析远端能力并设置位标志
                parsedPacket.capabilities.forEach(cap => {
                    if (cap.code === BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS) {
                        const addrFamilyType = getAddrFamilyType(cap.afi, cap.safi);
                        this.peerCapFlags = CommonUtils.BIT_SET(
                            this.peerCapFlags,
                            BgpConst.BGP_CAP_FLAGS.MULTIPROTOCOL_EXTENSIONS
                        );
                        const addrFamilyFlag = getAddressFamilyFlag(addrFamilyType);
                        if (addrFamilyFlag) {
                            this.peerAddrFamilyFlags = CommonUtils.BIT_SET(this.peerAddrFamilyFlags, addrFamilyFlag);
                        }
                    } else if (cap.code === BgpConst.BGP_OPEN_CAP_CODE.ROUTE_REFRESH) {
                        this.peerCapFlags = CommonUtils.BIT_SET(
                            this.peerCapFlags,
                            BgpConst.BGP_CAP_FLAGS.ROUTE_REFRESH
                        );
                    } else if (cap.code === BgpConst.BGP_OPEN_CAP_CODE.FOUR_OCTET_AS) {
                        this.peerCapFlags = CommonUtils.BIT_SET(
                            this.peerCapFlags,
                            BgpConst.BGP_CAP_FLAGS.FOUR_OCTET_AS
                        );
                    } else if (cap.code === BgpConst.BGP_OPEN_CAP_CODE.BGP_ROLE) {
                        this.peerCapFlags = CommonUtils.BIT_SET(this.peerCapFlags, BgpConst.BGP_CAP_FLAGS.BGP_ROLE);
                        this.peerRole = cap.role;
                    } else if (cap.code === BgpConst.BGP_OPEN_CAP_CODE.EXTENDED_NEXT_HOP_ENCODING) {
                        this.peerCapFlags = CommonUtils.BIT_SET(
                            this.peerCapFlags,
                            BgpConst.BGP_CAP_FLAGS.EXTENDED_NEXT_HOP_ENCODING
                        );
                        (cap.nextHops || []).forEach(tuple => {
                            this.peerExtendedNextHopFamilies.add(`${tuple.afi}|${tuple.safi}|${tuple.ipType}`);
                        });
                    } else if (cap.code === BgpConst.BGP_OPEN_CAP_CODE.ADD_PATH) {
                        this.peerCapFlags = CommonUtils.BIT_SET(this.peerCapFlags, BgpConst.BGP_CAP_FLAGS.ADD_PATH);
                        if (Array.isArray(cap.addPaths)) {
                            cap.addPaths.forEach(addPath => {
                                this.setPeerAddPath(addPath.afi, addPath.safi, addPath.sendReceive);
                            });
                        }
                    }
                });

                // 如果本地没使能的地址族，而远端使能了，更新该peer状态为NO_NEG
                if (
                    !CommonUtils.BIT_TEST(
                        this.peerAddrFamilyFlags,
                        BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV4_UNC
                    )
                ) {
                    const { afi, safi } = getAfiAndSafi(BgpConst.BGP_ADDR_FAMILY.IPV4_UNC);
                    const instance = this.instanceMap.get(BgpInstance.makeKey(0, afi, safi));
                    if (instance) {
                        this.changePeerState(instance, BgpConst.BGP_PEER_STATE.NO_NEG);
                    }
                }

                // 同样检查IPv6单播地址族
                if (
                    !CommonUtils.BIT_TEST(
                        this.peerAddrFamilyFlags,
                        BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV6_UNC
                    )
                ) {
                    const { afi, safi } = getAfiAndSafi(BgpConst.BGP_ADDR_FAMILY.IPV6_UNC);
                    const instance = this.instanceMap.get(BgpInstance.makeKey(0, afi, safi));
                    if (instance) {
                        this.changePeerState(instance, BgpConst.BGP_PEER_STATE.NO_NEG);
                    }
                }

                // 同样检查IPv4 MVPN地址族
                if (
                    !CommonUtils.BIT_TEST(
                        this.peerAddrFamilyFlags,
                        BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV4_MVPN
                    )
                ) {
                    const { afi, safi } = getAfiAndSafi(BgpConst.BGP_ADDR_FAMILY.IPV4_MVPN);
                    const instance = this.instanceMap.get(BgpInstance.makeKey(0, afi, safi));
                    if (instance) {
                        this.changePeerState(instance, BgpConst.BGP_PEER_STATE.NO_NEG);
                    }
                }

                // 同样检查IPv4 Label地址族
                if (
                    !CommonUtils.BIT_TEST(
                        this.peerAddrFamilyFlags,
                        BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV4_LABEL_UNICAST
                    )
                ) {
                    const { afi, safi } = getAfiAndSafi(BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST);
                    const instance = this.instanceMap.get(BgpInstance.makeKey(0, afi, safi));
                    if (instance) {
                        this.changePeerState(instance, BgpConst.BGP_PEER_STATE.NO_NEG);
                    }
                }

                // 同样检查IPv6 MVPN地址族
                if (
                    !CommonUtils.BIT_TEST(
                        this.peerAddrFamilyFlags,
                        BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV6_MVPN
                    )
                ) {
                    const { afi, safi } = getAfiAndSafi(BgpConst.BGP_ADDR_FAMILY.IPV6_MVPN);
                    const instance = this.instanceMap.get(BgpInstance.makeKey(0, afi, safi));
                    if (instance) {
                        this.changePeerState(instance, BgpConst.BGP_PEER_STATE.NO_NEG);
                    }
                }

                // 同样检查IPv4 QP地址族
                if (
                    !CommonUtils.BIT_TEST(this.peerAddrFamilyFlags, BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV4_QP)
                ) {
                    const { afi, safi } = getAfiAndSafi(BgpConst.BGP_ADDR_FAMILY.IPV4_QP);
                    const instance = this.instanceMap.get(BgpInstance.makeKey(0, afi, safi));
                    if (instance) {
                        this.changePeerState(instance, BgpConst.BGP_PEER_STATE.NO_NEG);
                    }
                }

                // 同样检查IPv6 QP地址族
                if (
                    !CommonUtils.BIT_TEST(this.peerAddrFamilyFlags, BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV6_QP)
                ) {
                    const { afi, safi } = getAfiAndSafi(BgpConst.BGP_ADDR_FAMILY.IPV6_QP);
                    const instance = this.instanceMap.get(BgpInstance.makeKey(0, afi, safi));
                    if (instance) {
                        this.changePeerState(instance, BgpConst.BGP_PEER_STATE.NO_NEG);
                    }
                }

                negotiatedFamilies.forEach(addressFamily => {
                    const negotiatedFlags = this.advertisedAddrFamilyFlags & this.peerAddrFamilyFlags;
                    if (!CommonUtils.BIT_TEST(negotiatedFlags, getAddressFamilyFlag(addressFamily))) {
                        const { afi, safi } = getAfiAndSafi(addressFamily);
                        const instance = this.instanceMap.get(BgpInstance.makeKey(this.vrfIndex, afi, safi));
                        if (instance) this.changePeerState(instance, BgpConst.BGP_PEER_STATE.NO_NEG);
                    }
                });

                this.sendKeepAliveMsg();
                this.changeSessionFsmState(BgpConst.BGP_PEER_STATE.OPEN_CONFIRM);
            } else if (header.type === BgpConst.BGP_PACKET_TYPE.KEEPALIVE) {
                if (this.sessState !== BgpConst.BGP_PEER_STATE.ESTABLISHED) {
                    logger.info(`${this.peerIp} recv keepalive message ${getBgpPacketSummary(parsedPacket)}`);
                }
                this.sendKeepAliveMsg();
                if (this.sessState === BgpConst.BGP_PEER_STATE.OPEN_CONFIRM) {
                    this.changeSessionFsmState(BgpConst.BGP_PEER_STATE.ESTABLISHED);

                    const sessionKey = BgpSession.makeKey(0, this.peerIp);
                    this.instanceMap.forEach((instance, _) => {
                        instance.peerMap.forEach((peer, _) => {
                            const peerSessionKey = BgpSession.makeKey(0, peer.session.peerIp);
                            if (peerSessionKey === sessionKey) {
                                peer.sendRoute();
                            }
                        });
                    });
                }
            } else if (header.type === BgpConst.BGP_PACKET_TYPE.NOTIFICATION) {
                logger.info(`${this.peerIp} recv notification message ${getBgpPacketSummary(parsedPacket)}`);
                this.clearHoldTimer();
                this.resetPeer();
                if (this.socket) {
                    this.socket.destroy();
                    this.socket = null;
                }
            } else if (header.type === BgpConst.BGP_PACKET_TYPE.ROUTE_REFRESH) {
                logger.info(`${this.peerIp} recv route-refresh message ${getBgpPacketSummary(parsedPacket)}`);
                const instance = this.instanceMap.get(BgpInstance.makeKey(0, parsedPacket.afi, parsedPacket.safi));
                if (instance) {
                    const peer = instance.peerMap.get(this.peerIp);
                    if (peer) {
                        peer.sendRoute();
                    }
                }
            } else if (header.type === BgpConst.BGP_PACKET_TYPE.UPDATE) {
                logger.info(`${this.peerIp} recv update message ${getBgpPacketSummary(parsedPacket)}`);
            }

            // 从缓冲区中移除已处理的报文
            this.packetBuffer = this.packetBuffer.subarray(header.length);
        }
    }

    processCustomPkt(customPkt) {
        // Remove all spaces and newlines
        const cleanHex = customPkt.replace(/\s+/g, '');
        // Convert 0xff format to pure hex string
        const pureHex = cleanHex.replace(/0x/g, '');
        // Convert hex string to buffer
        const buffer = Buffer.from(pureHex, 'hex');
        return buffer;
    }

    buildBgpCapability(optType, optLength, capType, capLength, capInfo) {
        const capability = [];
        capability.push(optType); // 可选参数类型
        capability.push(optLength); // 可选参数长度
        capability.push(capType); // 能力代码
        capability.push(capLength); // 能力长度
        capability.push(...capInfo); // 能力信息
        return capability;
    }

    buildOpenMessageOptionalParams(advertisedAs) {
        const optParams = [];

        if (CommonUtils.BIT_TEST(this.localCapFlags, BgpConst.BGP_CAP_FLAGS.MULTIPROTOCOL_EXTENSIONS)) {
            // One speaker-wide capability covers both AFIs. The high bit is A, all other bits are reserved.
            if (this.localAddrFamilyFlags & unreachabilityFlags && this.unreachabilityCapability) {
                const { code, aggregation } = this.unreachabilityCapability;
                optParams.push(
                    ...this.buildBgpCapability(BgpConst.BGP_OPEN_OPT_TYPE.OPT_TYPE, 3, code, 1, [
                        aggregation ? 0x80 : 0
                    ])
                );
            }
            negotiatedFamilies.forEach(addressFamily => {
                if (CommonUtils.BIT_TEST(this.localAddrFamilyFlags, getAddressFamilyFlag(addressFamily))) {
                    const { afi, safi } = getAfiAndSafi(addressFamily);
                    optParams.push(
                        ...this.buildBgpCapability(
                            BgpConst.BGP_OPEN_OPT_TYPE.OPT_TYPE,
                            0x06,
                            BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS,
                            0x04,
                            [...writeUInt16(afi), 0x00, safi]
                        )
                    );
                }
            });
            if (CommonUtils.BIT_TEST(this.localAddrFamilyFlags, BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV4_UNC)) {
                optParams.push(
                    ...this.buildBgpCapability(
                        BgpConst.BGP_OPEN_OPT_TYPE.OPT_TYPE,
                        0x06,
                        BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS,
                        0x04,
                        [
                            ...writeUInt16(BgpConst.BGP_AFI_TYPE.AFI_IPV4),
                            ...writeUInt16(BgpConst.BGP_SAFI_TYPE.SAFI_UNICAST)
                        ]
                    )
                );
            }
            if (
                CommonUtils.BIT_TEST(
                    this.localAddrFamilyFlags,
                    BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV4_LABEL_UNICAST
                )
            ) {
                optParams.push(
                    ...this.buildBgpCapability(
                        BgpConst.BGP_OPEN_OPT_TYPE.OPT_TYPE,
                        0x06,
                        BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS,
                        0x04,
                        [
                            ...writeUInt16(BgpConst.BGP_AFI_TYPE.AFI_IPV4),
                            ...writeUInt16(BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST)
                        ]
                    )
                );
            }
            if (CommonUtils.BIT_TEST(this.localAddrFamilyFlags, BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV6_UNC)) {
                optParams.push(
                    ...this.buildBgpCapability(
                        BgpConst.BGP_OPEN_OPT_TYPE.OPT_TYPE,
                        0x06,
                        BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS,
                        0x04,
                        [
                            ...writeUInt16(BgpConst.BGP_AFI_TYPE.AFI_IPV6),
                            ...writeUInt16(BgpConst.BGP_SAFI_TYPE.SAFI_UNICAST)
                        ]
                    )
                );
            }
            if (
                CommonUtils.BIT_TEST(this.localAddrFamilyFlags, BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV4_MVPN)
            ) {
                optParams.push(
                    ...this.buildBgpCapability(
                        BgpConst.BGP_OPEN_OPT_TYPE.OPT_TYPE,
                        0x06,
                        BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS,
                        0x04,
                        [
                            ...writeUInt16(BgpConst.BGP_AFI_TYPE.AFI_IPV4),
                            ...writeUInt16(BgpConst.BGP_SAFI_TYPE.SAFI_MVPN)
                        ]
                    )
                );
            }
            if (
                CommonUtils.BIT_TEST(this.localAddrFamilyFlags, BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV6_MVPN)
            ) {
                optParams.push(
                    ...this.buildBgpCapability(
                        BgpConst.BGP_OPEN_OPT_TYPE.OPT_TYPE,
                        0x06,
                        BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS,
                        0x04,
                        [
                            ...writeUInt16(BgpConst.BGP_AFI_TYPE.AFI_IPV6),
                            ...writeUInt16(BgpConst.BGP_SAFI_TYPE.SAFI_MVPN)
                        ]
                    )
                );
            }
            if (CommonUtils.BIT_TEST(this.localAddrFamilyFlags, BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV4_QP)) {
                optParams.push(
                    ...this.buildBgpCapability(
                        BgpConst.BGP_OPEN_OPT_TYPE.OPT_TYPE,
                        0x06,
                        BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS,
                        0x04,
                        [...writeUInt16(BgpConst.BGP_AFI_TYPE.AFI_IPV4), ...writeUInt16(BgpConst.BGP_SAFI_TYPE.SAFI_QP)]
                    )
                );
            }
            if (CommonUtils.BIT_TEST(this.localAddrFamilyFlags, BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV6_QP)) {
                optParams.push(
                    ...this.buildBgpCapability(
                        BgpConst.BGP_OPEN_OPT_TYPE.OPT_TYPE,
                        0x06,
                        BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS,
                        0x04,
                        [...writeUInt16(BgpConst.BGP_AFI_TYPE.AFI_IPV6), ...writeUInt16(BgpConst.BGP_SAFI_TYPE.SAFI_QP)]
                    )
                );
            }
        }

        if (CommonUtils.BIT_TEST(this.localCapFlags, BgpConst.BGP_CAP_FLAGS.ROUTE_REFRESH)) {
            optParams.push(
                ...this.buildBgpCapability(
                    BgpConst.BGP_OPEN_OPT_TYPE.OPT_TYPE,
                    0x02,
                    BgpConst.BGP_OPEN_CAP_CODE.ROUTE_REFRESH,
                    0x00,
                    []
                )
            );
        }
        if (CommonUtils.BIT_TEST(this.localCapFlags, BgpConst.BGP_CAP_FLAGS.FOUR_OCTET_AS)) {
            optParams.push(
                ...this.buildBgpCapability(
                    BgpConst.BGP_OPEN_OPT_TYPE.OPT_TYPE,
                    0x06,
                    BgpConst.BGP_OPEN_CAP_CODE.FOUR_OCTET_AS,
                    0x04,
                    writeUInt32(advertisedAs)
                )
            );
        }
        if (CommonUtils.BIT_TEST(this.localCapFlags, BgpConst.BGP_CAP_FLAGS.BGP_ROLE)) {
            optParams.push(
                ...this.buildBgpCapability(
                    BgpConst.BGP_OPEN_OPT_TYPE.OPT_TYPE,
                    0x03,
                    BgpConst.BGP_OPEN_CAP_CODE.BGP_ROLE,
                    0x01,
                    [this.localRole]
                )
            );
        }

        if (CommonUtils.BIT_TEST(this.localCapFlags, BgpConst.BGP_CAP_FLAGS.ADD_PATH)) {
            const capInfo = [];
            this.localAddPathMap.forEach((mode, key) => {
                const [afi, safi] = key.split('|').map(value => Number(value));
                capInfo.push(...writeUInt16(afi), safi, mode);
            });

            if (capInfo.length > 0) {
                optParams.push(
                    ...this.buildBgpCapability(
                        BgpConst.BGP_OPEN_OPT_TYPE.OPT_TYPE,
                        capInfo.length + 2,
                        BgpConst.BGP_OPEN_CAP_CODE.ADD_PATH,
                        capInfo.length,
                        capInfo
                    )
                );
            }
        }

        // 按已启用的 IPv4 地址族逐条追加扩展下一跳能力
        if (CommonUtils.BIT_TEST(this.localCapFlags, BgpConst.BGP_CAP_FLAGS.EXTENDED_NEXT_HOP_ENCODING)) {
            const extNextHopFamilies = [];

            if (CommonUtils.BIT_TEST(this.localAddrFamilyFlags, BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV4_UNC)) {
                extNextHopFamilies.push(BgpConst.BGP_SAFI_TYPE.SAFI_UNICAST);
            }
            if (
                CommonUtils.BIT_TEST(
                    this.localAddrFamilyFlags,
                    BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV4_LABEL_UNICAST
                )
            ) {
                extNextHopFamilies.push(BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST);
            }
            if (
                CommonUtils.BIT_TEST(this.localAddrFamilyFlags, BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV4_MVPN)
            ) {
                extNextHopFamilies.push(BgpConst.BGP_SAFI_TYPE.SAFI_MVPN);
            }
            if (CommonUtils.BIT_TEST(this.localAddrFamilyFlags, BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.IPV4_QP)) {
                extNextHopFamilies.push(BgpConst.BGP_SAFI_TYPE.SAFI_QP);
            }
            if (CommonUtils.BIT_TEST(this.localAddrFamilyFlags, BgpConst.BGP_MULTIPROTOCOL_EXTENSIONS_FLAGS.VPNV4)) {
                extNextHopFamilies.push(BgpConst.BGP_SAFI_TYPE.SAFI_VPN);
            }

            if (extNextHopFamilies.length > 0) {
                const capInfo = [];
                extNextHopFamilies.forEach(safi => {
                    capInfo.push(
                        ...writeUInt16(BgpConst.BGP_AFI_TYPE.AFI_IPV4),
                        ...writeUInt16(safi),
                        ...writeUInt16(BgpConst.IP_TYPE.IPV6)
                    );
                });

                optParams.push(
                    ...this.buildBgpCapability(
                        BgpConst.BGP_OPEN_OPT_TYPE.OPT_TYPE,
                        capInfo.length + 2,
                        BgpConst.BGP_OPEN_CAP_CODE.EXTENDED_NEXT_HOP_ENCODING,
                        capInfo.length,
                        capInfo
                    )
                );
            }
        }

        if (this.openCapCustom && this.openCapCustom.trim() !== '') {
            try {
                const customCapBuffer = this.processCustomPkt(this.openCapCustom);
                optParams.push(...customCapBuffer);
            } catch (error) {
                logger.error(`Error processing custom capability: ${error.message}`);
            }
        }

        return optParams;
    }

    buildBgpMessageHeader(totalLength, type) {
        const header = Buffer.alloc(BgpConst.BGP_HEAD_LEN);
        header.fill(0xff, 0, BgpConst.BGP_MARKER_LEN);
        header.writeUInt16BE(totalLength, BgpConst.BGP_MARKER_LEN);
        header.writeUInt8(type, BgpConst.BGP_MARKER_LEN + 2);
        return header;
    }

    buildOpenMsg() {
        const openHeadMsg = [];
        // 版本号
        openHeadMsg.push(BgpConst.BGP_VERSION);
        // 四字节 ASN 在两字节字段中使用 AS_TRANS，真实值由 AS4 能力携带。
        const advertisedAs = Number(this.confederationId ? this.advertisedAs : this.localAs);
        const openAs = advertisedAs > 0xffff ? BgpConst.BGP_AS_TRANS : advertisedAs;
        openHeadMsg.push(...writeUInt16(openAs));
        // holdTime
        openHeadMsg.push(...writeUInt16(this.holdTime));
        // routerID
        openHeadMsg.push(...ipToBytes(this.routerId));

        const openHeadMsgBuf = Buffer.alloc(openHeadMsg.length);
        openHeadMsgBuf.set(openHeadMsg, 0);

        // 构建可选参数
        const optParams = this.buildOpenMessageOptionalParams(advertisedAs);
        const optParamsBuf = Buffer.alloc(optParams.length + 1);
        optParamsBuf.writeUInt8(optParams.length, 0);
        optParamsBuf.set(optParams, 1);

        const header = this.buildBgpMessageHeader(
            BgpConst.BGP_HEAD_LEN + openHeadMsgBuf.length + optParamsBuf.length,
            BgpConst.BGP_PACKET_TYPE.OPEN
        );
        const buffer = Buffer.concat([header, openHeadMsgBuf, optParamsBuf]);

        return buffer;
    }

    buildNotificationMsg(errorCode, errorSubcode, data = []) {
        const body = Buffer.from([errorCode, errorSubcode, ...data]);
        const header = this.buildBgpMessageHeader(
            BgpConst.BGP_HEAD_LEN + body.length,
            BgpConst.BGP_PACKET_TYPE.NOTIFICATION
        );
        return Buffer.concat([header, body]);
    }

    buildKeepAliveMsg() {
        const buffer = Buffer.alloc(BgpConst.BGP_HEAD_LEN);

        // 填充 Marker（16 字节 0xff）
        buffer.fill(0xff, 0, BgpConst.BGP_MARKER_LEN);
        // Length (2 bytes)
        buffer.writeUInt16BE(BgpConst.BGP_HEAD_LEN, BgpConst.BGP_MARKER_LEN);
        // Type (1 byte)
        buffer.writeUInt8(BgpConst.BGP_PACKET_TYPE.KEEPALIVE, BgpConst.BGP_MARKER_LEN + 2);

        return buffer;
    }

    sendKeepAliveMsg() {
        const buf = this.buildKeepAliveMsg();
        this.socket.write(buf);
        if (this.sessState !== BgpConst.BGP_PEER_STATE.ESTABLISHED) {
            const parsedPacket = parseBgpPacket(buf);
            logger.info(`${this.peerIp} send keepalive msg ${getBgpPacketSummary(parsedPacket)}`);
        }
    }

    sendNotification(errorCode, errorSubcode, data) {
        if (!this.socket || this.socket.destroyed) {
            return;
        }

        const buffer = this.buildNotificationMsg(errorCode, errorSubcode, data);
        this.socket.write(buffer);
        const parsedPacket = parseBgpPacket(buffer);
        logger.info(`${this.peerIp} send notification msg ${getBgpPacketSummary(parsedPacket)}`);
    }

    sendRoute(buffer) {
        if (!this.socket || this.socket.destroyed) {
            return null;
        }
        const socket = this.socket;
        const accepted = socket.write(buffer);
        const parsedPacket = parseBgpPacket(buffer, this.getAddPathSendParseContext());
        logger.debug(`${this.peerIp} send route msg ${getBgpPacketSummary(parsedPacket)}`);
        if (accepted !== false) {
            return null;
        }
        return new Promise((resolve, reject) => {
            const cleanup = () => {
                socket.off('drain', onDrain);
                socket.off('close', onClose);
                socket.off('error', onError);
            };
            const onDrain = () => {
                cleanup();
                resolve();
            };
            const onClose = () => {
                cleanup();
                reject(new Error('BGP socket closed while waiting for route backpressure'));
            };
            const onError = error => {
                cleanup();
                reject(error);
            };
            socket.once('drain', onDrain);
            socket.once('close', onClose);
            socket.once('error', onError);
        });
    }

    assertRawPacketSocket(socket) {
        if (this.sessState !== BgpConst.BGP_PEER_STATE.ESTABLISHED) {
            throw new Error('BGP 会话尚未 Established，不能发送原始报文');
        }
        if (
            !socket ||
            this.socket !== socket ||
            socket.destroyed ||
            socket.connecting ||
            socket.writable !== true ||
            socket.writableEnded ||
            socket.writableFinished ||
            socket.readableEnded
        ) {
            throw new Error('BGP 连接已断开或不可写，不能发送原始报文');
        }
    }

    async sendRawPacket(packetHex) {
        const socket = this.socket;
        this.assertRawPacketSocket(socket);
        const { buffer, byteLength, packetCount } = parseBgpRawPacket(packetHex);

        await new Promise((resolve, reject) => {
            let settled = false;
            let timer;
            const cleanup = () => {
                clearTimeout(timer);
                socket.off('close', onClose);
                socket.off('end', onClose);
                socket.off('error', onError);
            };
            const finish = error => {
                if (settled) return;
                settled = true;
                cleanup();
                if (error) reject(error);
                else resolve();
            };
            const onClose = () => finish(new Error('发送原始报文时 BGP 连接已断开'));
            const onError = error => finish(new Error(`BGP 原始报文发送失败：${error.message}`));
            socket.once('close', onClose);
            socket.once('end', onClose);
            socket.once('error', onError);
            timer = setTimeout(() => {
                socket.destroy();
                finish(new Error('BGP 原始报文写入超时，连接已关闭'));
            }, 10000);

            try {
                // Recheck the live session at the actual write, never queue for a future session.
                this.assertRawPacketSocket(socket);
                // A false return only signals backpressure. The callback confirms completion.
                socket.write(buffer, error => {
                    if (error) {
                        onError(error);
                        return;
                    }
                    try {
                        this.assertRawPacketSocket(socket);
                        finish();
                    } catch (writeError) {
                        finish(writeError);
                    }
                });
            } catch (error) {
                finish(error);
            }
        });

        logger.info(`${this.peerIp} send raw BGP packet: ${packetCount} messages, ${byteLength} bytes`);
        return { peerIp: this.peerIp, byteLength, packetCount };
    }

    withdrawRoute(buffer) {
        if (!this.socket || this.socket.destroyed) {
            return null;
        }
        const accepted = this.socket.write(buffer);
        const parsedPacket = parseBgpPacket(buffer, this.getAddPathSendParseContext());
        logger.debug(`${this.peerIp} withdraw route msg ${getBgpPacketSummary(parsedPacket)}`);
        return accepted;
    }
}

module.exports = BgpSession;
