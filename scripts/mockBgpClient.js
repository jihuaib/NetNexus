#!/usr/bin/env node

const net = require('net');
const BgpConst = require('../electron/const/bgpConst');
const { parseBgpPacket, getBgpPacketSummary } = require('../electron/utils/bgp/bgpPacketParser');

const DEFAULT_OPTIONS = {
    host: '127.0.0.1',
    port: 179,
    localAs: 100,
    routerId: '192.0.2.2',
    holdTime: 90,
    once: false,
    addressFamilies: ['ipv4-unc'],
    addPathAddressFamilies: [],
    extendedNextHop: false
};

const ADDRESS_FAMILY_CAPS = {
    'ipv4-unc': {
        afi: BgpConst.BGP_AFI_TYPE.AFI_IPV4,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_UNICAST
    },
    'ipv6-unc': {
        afi: BgpConst.BGP_AFI_TYPE.AFI_IPV6,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_UNICAST
    },
    'ipv4-label': {
        afi: BgpConst.BGP_AFI_TYPE.AFI_IPV4,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST
    },
    'ipv4-multicast': {
        afi: BgpConst.BGP_AFI_TYPE.AFI_IPV4,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_MULTICAST
    },
    'ipv6-multicast': {
        afi: BgpConst.BGP_AFI_TYPE.AFI_IPV6,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_MULTICAST
    },
    'ipv4-unreachability': {
        afi: BgpConst.BGP_AFI_TYPE.AFI_IPV4,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_UNREACHABILITY
    },
    'ipv6-unreachability': {
        afi: BgpConst.BGP_AFI_TYPE.AFI_IPV6,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_UNREACHABILITY
    },
    'ipv4-mdt': {
        afi: BgpConst.BGP_AFI_TYPE.AFI_IPV4,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_MDT
    },
    'ipv4-mvpn': {
        afi: BgpConst.BGP_AFI_TYPE.AFI_IPV4,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_MVPN
    },
    'ipv6-mvpn': {
        afi: BgpConst.BGP_AFI_TYPE.AFI_IPV6,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_MVPN
    },
    'ipv4-qp': {
        afi: BgpConst.BGP_AFI_TYPE.AFI_IPV4,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_QP
    },
    'ipv6-qp': {
        afi: BgpConst.BGP_AFI_TYPE.AFI_IPV6,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_QP
    },
    'link-state': {
        afi: BgpConst.BGP_AFI_TYPE.AFI_BGP_LS,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_BGP_LS
    },
    'link-state-vpn': {
        afi: BgpConst.BGP_AFI_TYPE.AFI_BGP_LS,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_BGP_LS_VPN
    },
    'ipv4-sr-policy': {
        afi: BgpConst.BGP_AFI_TYPE.AFI_IPV4,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_SR_POLICY
    },
    'ipv6-sr-policy': {
        afi: BgpConst.BGP_AFI_TYPE.AFI_IPV6,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_SR_POLICY
    }
};

function getArgValue(name, defaultValue) {
    const prefix = `--${name}`;
    const index = process.argv.indexOf(prefix);
    if (index >= 0 && process.argv[index + 1]) {
        return process.argv[index + 1];
    }
    const inlineArg = process.argv.find(item => item.startsWith(`${prefix}=`));
    if (inlineArg) {
        return inlineArg.slice(prefix.length + 1);
    }
    return defaultValue;
}

function hasArg(name) {
    return process.argv.includes(`--${name}`);
}

function getArgValues(name) {
    const prefix = `--${name}`;
    const values = [];
    for (let index = 0; index < process.argv.length; index++) {
        const item = process.argv[index];
        if (item === prefix && process.argv[index + 1]) {
            values.push(process.argv[index + 1]);
            index += 1;
        } else if (item.startsWith(`${prefix}=`)) {
            values.push(item.slice(prefix.length + 1));
        }
    }
    return values;
}

function parseFamilyList(values, defaultFamilies = []) {
    const families = values
        .flatMap(value => `${value}`.split(','))
        .map(value => value.trim().toLowerCase())
        .filter(Boolean);
    const selected = families.length > 0 ? families : defaultFamilies;

    return selected.map(family => {
        if (!ADDRESS_FAMILY_CAPS[family]) {
            throw new Error(`Unsupported address family: ${family}`);
        }
        return family;
    });
}

function parseAddressFamilies(values) {
    return parseFamilyList(values, DEFAULT_OPTIONS.addressFamilies);
}

function u16(value) {
    return Buffer.from([(value >> 8) & 0xff, value & 0xff]);
}

function u32(value) {
    return Buffer.from([(value >> 24) & 0xff, (value >> 16) & 0xff, (value >> 8) & 0xff, value & 0xff]);
}

function ip(ipAddress) {
    return Buffer.from(ipAddress.split('.').map(part => parseInt(part, 10)));
}

function bgpPacket(type, body = Buffer.alloc(0)) {
    return Buffer.concat([
        Buffer.alloc(BgpConst.BGP_MARKER_LEN, 0xff),
        u16(BgpConst.BGP_HEAD_LEN + body.length),
        Buffer.from([type]),
        body
    ]);
}

function capability(code, value = Buffer.alloc(0)) {
    return Buffer.concat([Buffer.from([code, value.length]), value]);
}

function optionalParam(value) {
    return Buffer.concat([Buffer.from([BgpConst.BGP_OPEN_OPT_TYPE.OPT_TYPE, value.length]), value]);
}

function buildOpen({
    localAs,
    routerId,
    holdTime,
    addressFamilies,
    addPathAddressFamilies,
    extendedNextHop,
    unreachabilityAggregation,
    unreachabilityCode
}) {
    const mpCapabilities = addressFamilies.map(family => {
        const { afi, safi } = ADDRESS_FAMILY_CAPS[family];
        return capability(
            BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS,
            Buffer.concat([u16(afi), Buffer.from([0, safi])])
        );
    });
    const addPathCapabilities =
        addPathAddressFamilies.length > 0
            ? [
                  capability(
                      BgpConst.BGP_OPEN_CAP_CODE.ADD_PATH,
                      Buffer.concat(
                          addPathAddressFamilies.map(family => {
                              const { afi, safi } = ADDRESS_FAMILY_CAPS[family];
                              return Buffer.concat([
                                  u16(afi),
                                  Buffer.from([safi, BgpConst.BGP_ADD_PATH_TYPE.RECEIVE_ONLY])
                              ]);
                          })
                      )
                  )
              ]
            : [];
    const extendedNextHopFamilies = extendedNextHop
        ? addressFamilies.filter(family => ADDRESS_FAMILY_CAPS[family].afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4)
        : [];
    const extendedNextHopCapabilities =
        extendedNextHopFamilies.length > 0
            ? [
                  capability(
                      BgpConst.BGP_OPEN_CAP_CODE.EXTENDED_NEXT_HOP_ENCODING,
                      Buffer.concat(
                          extendedNextHopFamilies.map(family => {
                              const { afi, safi } = ADDRESS_FAMILY_CAPS[family];
                              return Buffer.concat([u16(afi), u16(safi), u16(BgpConst.IP_TYPE.IPV6)]);
                          })
                      )
                  )
              ]
            : [];
    if (addressFamilies.some(family => ADDRESS_FAMILY_CAPS[family].safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNREACHABILITY))
        mpCapabilities.push(capability(unreachabilityCode, Buffer.from([unreachabilityAggregation ? 0x80 : 0])));
    const capabilities = Buffer.concat([
        ...mpCapabilities,
        capability(BgpConst.BGP_OPEN_CAP_CODE.ROUTE_REFRESH),
        capability(BgpConst.BGP_OPEN_CAP_CODE.FOUR_OCTET_AS, u32(localAs)),
        ...addPathCapabilities,
        ...extendedNextHopCapabilities
    ]);
    const optional = optionalParam(capabilities);
    const body = Buffer.concat([
        Buffer.from([BgpConst.BGP_VERSION]),
        u16(Math.min(localAs, 0xffff)),
        u16(holdTime),
        ip(routerId),
        Buffer.from([optional.length]),
        optional
    ]);

    return bgpPacket(BgpConst.BGP_PACKET_TYPE.OPEN, body);
}

function buildKeepalive() {
    return bgpPacket(BgpConst.BGP_PACKET_TYPE.KEEPALIVE);
}

function emit(event, data = {}) {
    process.stdout.write(`${JSON.stringify({ event, ...data })}\n`);
}

function familyKey({ afi, safi }) {
    return `${afi}|${safi}`;
}

function createAddPathParseContext(addPathAddressFamilies) {
    const addPathKeys = new Set(
        addPathAddressFamilies.map(family => {
            const { afi, safi } = ADDRESS_FAMILY_CAPS[family];
            return familyKey({ afi, safi });
        })
    );

    return {
        getAddPathReceiveInfo: (afi, safi) => ({ enabled: addPathKeys.has(familyKey({ afi, safi })) }),
        isAddPathReceiveEnabled: (afi, safi) => addPathKeys.has(familyKey({ afi, safi }))
    };
}

function summarizeNlri(route) {
    return {
        prefix: route.prefix,
        length: route.length,
        nlriLength: route.nlriLength,
        reporters: route.reporters,
        routeType: route.routeType,
        rawNlri: route.rawNlri,
        rd: route.rd,
        protocolId: route.protocolId,
        identifier: route.identifier,
        lsSid: route.lsSid,
        mtId: route.mtId,
        dqpn: route.dqpn === undefined ? undefined : route.dqpn,
        pathId: route.pathId ?? 0,
        labels: route.labels || undefined,
        warnings: route.warnings || undefined
    };
}

function summarizePrefixSid(prefixSid) {
    if (!prefixSid) {
        return null;
    }

    return {
        formatted: prefixSid.formatted || '',
        srv6Services: Array.isArray(prefixSid.srv6Services)
            ? prefixSid.srv6Services.map(service => ({
                  serviceType: service.serviceType,
                  sidInfos: Array.isArray(service.sidInfos)
                      ? service.sidInfos.map(sidInfo => ({
                            sid: sidInfo.sid,
                            endpointBehavior: sidInfo.endpointBehavior,
                            endpointBehaviorName: sidInfo.endpointBehaviorName
                        }))
                      : []
              }))
            : []
    };
}

function summarizePathAttribute(attribute) {
    const summary = {
        typeCode: attribute.typeCode,
        flags: attribute.flags,
        length: attribute.length,
        valueHex: Buffer.from(attribute.value || []).toString('hex')
    };
    for (const field of ['origin', 'nextHop', 'med', 'localPref']) {
        if (attribute[field] !== undefined) summary[field] = attribute[field];
    }
    if (attribute.segments) {
        summary.asPath = attribute.segments.flatMap(segment => segment.asNumbers).join(' ');
    }
    if (attribute.communities) summary.communities = attribute.communities.map(community => community.formatted);
    if (attribute.extCommunities) {
        summary.extendedCommunities = attribute.extCommunities.map(community => ({
            type: community.type,
            subType: community.subType,
            rawHex: community.rawHex,
            formatted: community.formatted,
            kind:
                [0, 1, 2].includes(community.type) && community.subType === 2
                    ? 'route-target'
                    : [0, 1, 2].includes(community.type) && community.subType === 3
                      ? 'site-of-origin'
                      : 'raw'
        }));
    }
    return summary;
}

function summarizeUpdatePacket(parsed) {
    const pathAttributes = Array.isArray(parsed.pathAttributes) ? parsed.pathAttributes : [];
    const mpReachAttr = pathAttributes.find(attr => attr.mpReach);
    const mpReach = mpReachAttr?.mpReach || null;
    const mpUnreach = pathAttributes.find(attr => attr.mpUnreach)?.mpUnreach || null;
    const prefixSidAttr = pathAttributes.find(attr => attr.prefixSid);

    return {
        valid: parsed.valid,
        error: parsed.error || '',
        nlri: Array.isArray(parsed.nlri) ? parsed.nlri.map(summarizeNlri) : [],
        nlriCount: Array.isArray(parsed.nlri) ? parsed.nlri.length : 0,
        withdrawnRoutes: Array.isArray(parsed.withdrawnRoutes) ? parsed.withdrawnRoutes.map(summarizeNlri) : [],
        withdrawnCount: Array.isArray(parsed.withdrawnRoutes) ? parsed.withdrawnRoutes.length : 0,
        pathAttrTypes: pathAttributes.map(attr => attr.typeCode),
        pathAttrCount: pathAttributes.length,
        pathAttributes: pathAttributes.map(summarizePathAttribute),
        prefixSid: summarizePrefixSid(prefixSidAttr?.prefixSid),
        mpUnreach: mpUnreach
            ? {
                  afi: mpUnreach.afi,
                  safi: mpUnreach.safi,
                  withdrawnRoutes: (mpUnreach.withdrawnRoutes || []).map(summarizeNlri),
                  withdrawnCount: (mpUnreach.withdrawnRoutes || []).length
              }
            : null,
        mpReach: mpReach
            ? {
                  afi: mpReach.afi,
                  safi: mpReach.safi,
                  nextHopLength: mpReach.nextHopLength,
                  nextHop: mpReach.nextHop,
                  nlri: Array.isArray(mpReach.nlri) ? mpReach.nlri.map(summarizeNlri) : [],
                  nlriCount: Array.isArray(mpReach.nlri) ? mpReach.nlri.length : 0
              }
            : null
    };
}

function parseOptions() {
    return {
        host: getArgValue('host', DEFAULT_OPTIONS.host),
        port: Number(getArgValue('port', DEFAULT_OPTIONS.port)),
        localAs: Number(getArgValue('local-as', DEFAULT_OPTIONS.localAs)),
        routerId: getArgValue('router-id', DEFAULT_OPTIONS.routerId),
        holdTime: Number(getArgValue('hold-time', DEFAULT_OPTIONS.holdTime)),
        once: hasArg('once'),
        addressFamilies: parseAddressFamilies(getArgValues('address-family')),
        addPathAddressFamilies: parseFamilyList(
            getArgValues('add-path-address-family'),
            DEFAULT_OPTIONS.addPathAddressFamilies
        ),
        unreachabilityAggregation: hasArg('unreachability-aggregation'),
        unreachabilityCode: Number(
            getArgValue('unreachability-code', BgpConst.BGP_OPEN_CAP_CODE.ENHANCED_UNREACHABILITY)
        ),
        extendedNextHop: hasArg('extended-next-hop')
    };
}

async function main() {
    const options = parseOptions();
    const socket = net.createConnection({ host: options.host, port: options.port });
    let packetBuffer = Buffer.alloc(0);
    let openSent = false;
    let keepaliveSent = false;
    let established = false;
    let updateCount = 0;
    const parseContext = createAddPathParseContext(options.addPathAddressFamilies);
    parseContext.unreachabilityCapability = { code: options.unreachabilityCode };

    const sendOpen = () => {
        if (openSent) {
            return;
        }
        socket.write(buildOpen(options));
        openSent = true;
        emit('sent-open', {
            localAs: options.localAs,
            routerId: options.routerId,
            holdTime: options.holdTime,
            addressFamilies: options.addressFamilies,
            addPathAddressFamilies: options.addPathAddressFamilies,
            extendedNextHop: options.extendedNextHop
        });
    };

    const sendKeepalive = () => {
        socket.write(buildKeepalive());
        keepaliveSent = true;
        emit('sent-keepalive');
    };

    socket.on('connect', () => {
        emit('connected', { host: options.host, port: options.port });
        sendOpen();
    });

    socket.on('data', chunk => {
        packetBuffer = Buffer.concat([packetBuffer, chunk]);
        while (packetBuffer.length >= BgpConst.BGP_HEAD_LEN) {
            const length = packetBuffer.readUInt16BE(BgpConst.BGP_MARKER_LEN);
            const type = packetBuffer.readUInt8(BgpConst.BGP_MARKER_LEN + 2);
            if (packetBuffer.length < length) {
                break;
            }

            const packet = packetBuffer.subarray(0, length);
            packetBuffer = packetBuffer.subarray(length);

            const parsed = parseBgpPacket(packet, parseContext);
            const summary = getBgpPacketSummary(parsed);
            emit('received-packet', { type, length, summary, capabilities: parsed.capabilities });

            if (type === BgpConst.BGP_PACKET_TYPE.OPEN) {
                if (!keepaliveSent) {
                    sendKeepalive();
                }
            } else if (type === BgpConst.BGP_PACKET_TYPE.KEEPALIVE) {
                if (!established) {
                    established = true;
                    emit('established');
                }
            } else if (type === BgpConst.BGP_PACKET_TYPE.UPDATE) {
                updateCount += 1;
                emit('received-update', {
                    updateCount,
                    length,
                    summary,
                    ...summarizeUpdatePacket(parsed)
                });
                if (options.once) {
                    socket.end();
                }
            }
        }
    });

    socket.on('error', error => {
        emit('error', { message: error.message });
        process.exitCode = 1;
    });

    socket.on('close', () => {
        emit('closed', { updateCount });
        if (!established || updateCount === 0) {
            process.exitCode = 1;
        }
    });
}

main().catch(error => {
    emit('error', { message: error.message });
    process.exit(1);
});
