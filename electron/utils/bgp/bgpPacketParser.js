const { PROTOCOL, TLV } = require('../../../shared/bgpLinkState.json');
/**
 * BGP Packet Parser
 *
 * Parses BGP protocol packets from raw buffers and returns structured data.
 * Based on RFC 4271 and other BGP extension RFCs.
 */

// Import constants from existing BGP constants file
const BgpConst = require('../../const/bgpConst');
const { ipv4BufferToString, ipv6BufferToString } = require('../ipUtils');
const {
    formatBgpRoutePrefix,
    getNlriRouteAttributes,
    getIpTypeName,
    getBgpPacketTypeName,
    getBgpOpenCapabilityName,
    getBgpAfiName,
    getBgpSafiName,
    getBgpOpenRoleName,
    getBgpPathAttrTypeName,
    isValidPathAttributeLength,
    getBgpOriginType,
    getBgpNotificationErrorName,
    getBgpAddPathTypeName
} = require('./bgpUtils');
const { parseAsPath, formatAsPath } = require('./bgpAsPath');
const { parseBgpLsAttribute } = require('./bgpLsAttribute');
const { parseStandardCommunity, parseExtendedCommunity } = require('../../../shared/bgpCommunityParser');

const bgpAddressFamily = require('./addressFamily');
const { SR_POLICY_TUNNEL_TYPE, parseSrPolicySubTlvs } = require('./addressFamily/srPolicy');
const {
    MARKER_BYTE,
    MESSAGE_TYPE_OFFSET,
    MINIMUM_MESSAGE_LENGTHS,
    CAPABILITY_HEADER_BYTES,
    ADD_PATH_TUPLE_BYTES,
    UNREACHABILITY_AGGREGATION,
    NO_ADVERTISE,
    PREFIX_SID_TLV,
    SID_INFORMATION_SUB_TLV,
    SID_STRUCTURE_SUB_SUB_TLV
} = require('./bgpWire');
const EXTENDED_PARAMETERS = 255;
const BGP_LS_DISCARD_WARNING = 'Discarded BGP-LS Attribute';

const LABEL_UNICAST_ADD_PATH_INFERRED_WARNING =
    'label-unicast ADD-PATH is inferred from same-AFI unicast capability; Peer Up did not advertise ADD-PATH for label-unicast';
const ADD_PATH_NLRI_LENGTH_COMPAT_WARNING =
    'ADD-PATH parsing context did not match NLRI length; parsed as non-ADD-PATH and ignored Path Identifier';
const STATELESS_ADD_PATH_NLRI_COMPAT_WARNING =
    'BMP Stateless Parsing TLV advertised ADD-PATH but NLRI length fits non-ADD-PATH; parsed without Path Identifier';

function getAddPathWarning(addPathInfo, safi) {
    if (typeof addPathInfo.warning === 'string' && addPathInfo.warning.length > 0) {
        return addPathInfo.warning;
    }

    return addPathInfo.inferred === true && safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST
        ? LABEL_UNICAST_ADD_PATH_INFERRED_WARNING
        : null;
}

function getAddPathReceiveInfo(context, afi, safi) {
    if (context && typeof context.getAddPathReceiveInfo === 'function') {
        return context.getAddPathReceiveInfo(afi, safi) || {};
    }

    if (context && typeof context.isAddPathReceiveEnabled === 'function') {
        return {
            enabled: context.isAddPathReceiveEnabled(afi, safi)
        };
    }

    return {
        enabled: false
    };
}

function isWeakAddPathInfo(addPathInfo) {
    return addPathInfo?.source === 'bmp-stateless-parsing-tlv' && addPathInfo.fallbackEnabled !== true;
}

function appendUniqueWarning(warnings, warning) {
    if (!warning) {
        return Array.isArray(warnings) ? warnings : [];
    }

    const normalizedWarnings = Array.isArray(warnings) ? [...warnings] : [];
    if (!normalizedWarnings.includes(warning)) {
        normalizedWarnings.push(warning);
    }
    return normalizedWarnings;
}

function withRouteWarning(route, warning) {
    const warnings = appendUniqueWarning(route.warnings, warning);
    return {
        ...route,
        parseWarning: true,
        warnings
    };
}

function withNlriParseWarning(result, warning) {
    return {
        ...result,
        routes: result.routes.map(route => withRouteWarning(route, warning)),
        warnings: appendUniqueWarning(result.warnings, warning),
        compatibilityWarning: warning
    };
}

function chooseNlriParseByLength(parseCandidate, addPathInfo) {
    if (addPathInfo?.enabled !== true) {
        return parseCandidate(false);
    }

    const addPathResult = parseCandidate(true);
    const nonAddPathResult = parseCandidate(false);
    const warning = isWeakAddPathInfo(addPathInfo)
        ? STATELESS_ADD_PATH_NLRI_COMPAT_WARNING
        : ADD_PATH_NLRI_LENGTH_COMPAT_WARNING;

    if (isWeakAddPathInfo(addPathInfo) && nonAddPathResult.valid) {
        return withNlriParseWarning(nonAddPathResult, warning);
    }

    if (addPathResult.valid) {
        return addPathResult;
    }

    if (nonAddPathResult.valid) {
        return withNlriParseWarning(nonAddPathResult, warning);
    }

    return addPathResult;
}

function parseIpv4NlriSequenceCandidate(buffer, startPosition, endPosition, addPathEnabled, routeLabel) {
    let position = startPosition;
    const routes = [];
    const errors = [];
    const warnings = [];
    const maxPrefixLength = BgpConst.IP_HOST_LEN;

    while (position < endPosition) {
        const routeIndex = routes.length + 1;
        let pathId = 0;

        if (addPathEnabled) {
            if (position + 4 > endPosition) {
                errors.push(`${routeLabel} ${routeIndex}: ADD-PATH Path Identifier is truncated`);
                position = endPosition;
                break;
            }
            pathId = buffer.readUInt32BE(position);
            position += 4;
        }

        if (position >= endPosition) {
            errors.push(`${routeLabel} ${routeIndex}: prefix length is missing`);
            position = endPosition;
            break;
        }

        const prefixLength = buffer[position];
        position += 1;
        const prefixBytes = Math.ceil(prefixLength / 8);
        const routeErrors = [];

        if (prefixLength > maxPrefixLength) {
            routeErrors.push(`prefix length ${prefixLength} exceeds IPv4 maximum ${maxPrefixLength}`);
        }

        if (position + prefixBytes > endPosition) {
            routeErrors.push('prefix is truncated');
        }

        const prefixBuffer = buffer.subarray(position, Math.min(position + prefixBytes, endPosition));
        position = Math.min(position + prefixBytes, endPosition);
        errors.push(...routeErrors.map(error => `${routeLabel} ${routeIndex}: ${error}`));

        routes.push({
            pathId,
            prefix: ipv4BufferToString(prefixBuffer, Math.min(prefixLength, maxPrefixLength)),
            length: prefixLength,
            valid: routeErrors.length === 0,
            errors: routeErrors.length > 0 ? routeErrors : undefined
        });
    }

    return {
        routes,
        errors,
        warnings,
        position,
        valid: errors.length === 0 && position === endPosition
    };
}

function parseIpv4NlriSequence(buffer, startPosition, endPosition, addPathInfo, routeLabel = 'NLRI') {
    return chooseNlriParseByLength(
        addPathEnabled =>
            parseIpv4NlriSequenceCandidate(buffer, startPosition, endPosition, addPathEnabled, routeLabel),
        addPathInfo
    );
}

function parseAddressFamilyNlriSequenceCandidate(
    buffer,
    startPosition,
    endPosition,
    afi,
    safi,
    isWithdrawn,
    addPathEnabled,
    addPathWarning,
    routeLabel
) {
    let position = startPosition;
    const routes = [];
    const errors = [];
    const warnings = [];

    while (position < endPosition) {
        const routeIndex = routes.length + 1;
        let pathId = 0;

        if (addPathEnabled) {
            if (position + 4 > endPosition) {
                errors.push(`${routeLabel} ${routeIndex}: ADD-PATH Path Identifier is truncated`);
                position = endPosition;
                break;
            }
            pathId = buffer.readUInt32BE(position);
            position += 4;
        }

        if (position >= endPosition) {
            errors.push(`${routeLabel} ${routeIndex}: NLRI is truncated`);
            position = endPosition;
            break;
        }

        const nlriStart = position;
        const parsedNlri = bgpAddressFamily.parseNlriEntry(buffer, position, afi, safi, isWithdrawn);
        if (!parsedNlri || parsedNlri.position <= nlriStart) {
            errors.push(`${routeLabel} ${routeIndex}: parser did not advance`);
            position = endPosition;
            break;
        }

        position = parsedNlri.position;
        if (position > endPosition) {
            errors.push(`${routeLabel} ${routeIndex}: NLRI length exceeds remaining buffer`);
            position = endPosition;
        }

        if (parsedNlri.route.valid === false) {
            const routeErrors = parsedNlri.route.errors?.length ? parsedNlri.route.errors : ['NLRI is invalid'];
            errors.push(...routeErrors.map(error => `${routeLabel} ${routeIndex}: ${error}`));
        }
        // The simple-IP family decoder is also used by packet inspection and
        // deliberately returns partial fields. Enforce its semantic bounds here,
        // before any route can reach the persistence key builder.
        if (
            (afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 || afi === BgpConst.BGP_AFI_TYPE.AFI_IPV6) &&
            (bgpAddressFamily.isSimpleIpNlri(afi, safi) ||
                safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST ||
                safi === BgpConst.BGP_SAFI_TYPE.SAFI_VPN ||
                safi === BgpConst.BGP_SAFI_TYPE.SAFI_QP)
        ) {
            const maximum = afi === BgpConst.BGP_AFI_TYPE.AFI_IPV6 ? BgpConst.IPV6_HOST_LEN : BgpConst.IP_HOST_LEN;
            if (
                !Number.isInteger(parsedNlri.route.length) ||
                parsedNlri.route.length < 0 ||
                parsedNlri.route.length > maximum
            ) {
                errors.push(`${routeLabel} ${routeIndex}: prefix length is outside AFI bounds`);
            }
        }
        if (
            safi === BgpConst.BGP_SAFI_TYPE.SAFI_QP &&
            !(parsedNlri.route.dqpn === null && parsedNlri.route.dqpnBits === null) &&
            (!Number.isSafeInteger(parsedNlri.route.dqpn) ||
                parsedNlri.route.dqpn < 0 ||
                !Number.isInteger(parsedNlri.route.dqpnBits) ||
                parsedNlri.route.dqpnBits < 0 ||
                parsedNlri.route.dqpnBits > 64)
        ) {
            errors.push(`${routeLabel} ${routeIndex}: QP DQPN is missing or outside supported bounds`);
        }
        if (parsedNlri.route.rawNlri === '') {
            errors.push(`${routeLabel} ${routeIndex}: NLRI value is empty`);
        }
        if (Array.isArray(parsedNlri.route.warnings)) {
            warnings.push(...parsedNlri.route.warnings.map(warning => `${routeLabel} ${routeIndex}: ${warning}`));
        }

        let routeWarnings = Array.isArray(parsedNlri.route.warnings) ? [...parsedNlri.route.warnings] : [];
        if (addPathWarning) {
            routeWarnings = appendUniqueWarning(routeWarnings, addPathWarning);
        }

        routes.push({
            pathId,
            ...parsedNlri.route,
            parseWarning: routeWarnings.length > 0,
            warnings: routeWarnings
        });
    }

    return {
        routes,
        errors,
        warnings,
        position,
        valid: errors.length === 0 && position === endPosition
    };
}

function parseAddressFamilyNlriSequence(
    buffer,
    startPosition,
    endPosition,
    afi,
    safi,
    isWithdrawn,
    addPathInfo,
    routeLabel
) {
    if (safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNREACHABILITY) {
        const errors = [];
        if (![BgpConst.BGP_AFI_TYPE.AFI_IPV4, BgpConst.BGP_AFI_TYPE.AFI_IPV6].includes(afi))
            errors.push('Unreachability requires IPv4 or IPv6');
        else if (!isWithdrawn && startPosition === endPosition) errors.push('Unreachability NLRI is missing');
        if (errors.length) return { valid: false, routes: [], errors, warnings: [], position: endPosition };
    }
    const addPathWarning = getAddPathWarning(addPathInfo || {}, safi);
    return chooseNlriParseByLength(
        addPathEnabled =>
            parseAddressFamilyNlriSequenceCandidate(
                buffer,
                startPosition,
                endPosition,
                afi,
                safi,
                isWithdrawn,
                addPathEnabled,
                addPathWarning,
                routeLabel
            ),
        addPathInfo || {}
    );
}

/**
 * Parse a BGP packet from a buffer
 * @param {Buffer} buffer - The raw BGP packet buffer
 * @param {Object} context - Context object (e.g. bgpSession)
 * @returns {Object} Parsed BGP packet data
 */
function parseBgpPacket(buffer, context) {
    try {
        // Check if buffer is valid
        if (!Buffer.isBuffer(buffer) || buffer.length < BgpConst.BGP_HEAD_LEN) {
            return {
                valid: false,
                error: 'Invalid buffer or buffer too small'
            };
        }

        // Check if the BGP marker is valid (16 bytes of 0xFF)
        const marker = buffer.subarray(0, BgpConst.BGP_MARKER_LEN);
        if (!marker.every(byte => byte === MARKER_BYTE)) {
            return {
                valid: false,
                error: 'Invalid BGP marker'
            };
        }

        // Parse the header
        const length = buffer.readUInt16BE(BgpConst.BGP_MARKER_LEN);
        const type = buffer[MESSAGE_TYPE_OFFSET];

        if (length < (MINIMUM_MESSAGE_LENGTHS[type] || BgpConst.BGP_HEAD_LEN) || length !== buffer.length) {
            return {
                valid: false,
                error: `Invalid BGP message length ${length} for type ${type}: got ${buffer.length}`
            };
        }
        if (type === BgpConst.BGP_PACKET_TYPE.KEEPALIVE && length !== BgpConst.BGP_HEAD_LEN) {
            return { valid: false, error: 'BGP KEEPALIVE must contain only its header' };
        }

        // Check if the buffer contains the complete packet
        if (buffer.length < length) {
            return {
                valid: false,
                error: `Incomplete packet: expected ${length} bytes, got ${buffer.length}`
            };
        }

        // Parse the packet based on the message type
        let packet = {
            type,
            length,
            valid: true
        };

        // Add the parsed data based on message type
        switch (type) {
            case BgpConst.BGP_PACKET_TYPE.OPEN:
                packet = { ...packet, ...parseOpenMessage(buffer, context?.unreachabilityCapability) };
                break;
            case BgpConst.BGP_PACKET_TYPE.UPDATE:
                packet = { ...packet, ...parseUpdateMessage(buffer, context) };
                break;
            case BgpConst.BGP_PACKET_TYPE.NOTIFICATION:
                // ...
                packet = { ...packet, ...parseNotificationMessage(buffer) };
                break;
            case BgpConst.BGP_PACKET_TYPE.KEEPALIVE:
                // Keepalive has no additional data
                break;
            case BgpConst.BGP_PACKET_TYPE.ROUTE_REFRESH:
                packet = { ...packet, ...parseRouteRefreshMessage(buffer) };
                break;
            default:
                packet.valid = false;
                packet.error = `Unknown packet type: ${type}`;
        }

        return packet;
    } catch (error) {
        return {
            valid: false,
            error: `Error parsing BGP packet: ${error.message}`
        };
    }
}

/**
 * Parse BGP OPEN message
 * @param {Buffer} buffer - Raw BGP packet buffer
 * @param {Object|null} [capability] - A configured peer code, null if disabled, or the default for packet inspection.
 * @returns {Object} Parsed OPEN message data
 */
function parseOpenMessage(buffer, capability = { code: BgpConst.BGP_OPEN_CAP_CODE.ENHANCED_UNREACHABILITY }) {
    const unreachabilityCode = capability?.code;
    let position = BgpConst.BGP_HEAD_LEN;
    const version = buffer[position];
    position += 1;
    const asn = buffer.readUInt16BE(position);
    position += 2;
    const holdTime = buffer.readUInt16BE(position);
    position += 2;
    const routerId = `${buffer[position]}.${buffer[position + 1]}.${buffer[position + 2]}.${buffer[position + 3]}`;
    position += 4;
    let optParamLen = buffer[position];
    position += 1;
    const extendedParameters = optParamLen !== 0 && buffer[position] === EXTENDED_PARAMETERS;
    if (extendedParameters) {
        if (position + 3 > buffer.length) throw new Error('BGP OPEN extended optional parameter length is truncated');
        optParamLen = buffer.readUInt16BE(position + 1);
        position += 3;
    }
    if (position + optParamLen !== buffer.length) throw new Error('BGP OPEN optional parameter length is inconsistent');
    if (version !== BgpConst.BGP_VERSION) throw new Error('Unsupported BGP OPEN version');

    const result = {
        version,
        asn,
        holdTime,
        routerId,
        optParamLen,
        capabilities: []
    };

    // Parse optional parameters (capabilities)
    if (optParamLen > 0) {
        const optParamsEnd = position + optParamLen;

        while (position < optParamsEnd) {
            const parameterHeaderLength = extendedParameters ? 3 : 2;
            if (position + parameterHeaderLength > optParamsEnd)
                throw new Error('BGP OPEN optional parameter header is truncated');
            const paramType = buffer[position];
            const paramLen = extendedParameters ? buffer.readUInt16BE(position + 1) : buffer[position + 1];
            position += parameterHeaderLength;
            if (position + paramLen > optParamsEnd) throw new Error('BGP OPEN optional parameter value is truncated');

            // Parameter type 2 is capability
            if (paramType === BgpConst.BGP_OPEN_OPT_TYPE.OPT_TYPE) {
                let capPosition = position;
                let capPositionEnd = capPosition + paramLen;

                // Parse capability value based on capability code
                while (capPosition < capPositionEnd) {
                    if (capPosition + CAPABILITY_HEADER_BYTES > capPositionEnd)
                        throw new Error('BGP OPEN capability header is truncated');
                    const capCode = buffer[capPosition];
                    const capLen = buffer[capPosition + 1];
                    capPosition += CAPABILITY_HEADER_BYTES;
                    if (capPosition + capLen > capPositionEnd)
                        throw new Error('BGP OPEN capability value is truncated');
                    const capCodes = BgpConst.BGP_OPEN_CAP_CODE;
                    if (
                        ((capCode === capCodes.MULTIPROTOCOL_EXTENSIONS || capCode === capCodes.FOUR_OCTET_AS) &&
                            capLen !== 4) ||
                        (capCode === capCodes.ROUTE_REFRESH && capLen !== 0) ||
                        ([capCodes.BGP_ROLE, unreachabilityCode].includes(capCode) && capLen !== 1) ||
                        (capCode === capCodes.EXTENDED_NEXT_HOP_ENCODING && (capLen === 0 || capLen % 6 !== 0)) ||
                        (capCode === capCodes.ADD_PATH && (capLen === 0 || capLen % ADD_PATH_TUPLE_BYTES !== 0))
                    )
                        throw new Error(`BGP OPEN capability ${capCode} has invalid length ${capLen}`);

                    const capability = {
                        code: capCode,
                        length: capLen
                    };

                    let tempPosition = capPosition;
                    switch (capCode) {
                        case BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS: // Multiprotocol Extensions
                            if (capLen >= 4) {
                                const afi = buffer.readUInt16BE(tempPosition);
                                tempPosition += 2;
                                // 1字节保留字段
                                tempPosition += 1;
                                const safi = buffer[tempPosition];
                                tempPosition += 1;
                                capability.afi = afi;
                                capability.safi = safi;
                            }
                            break;
                        case BgpConst.BGP_OPEN_CAP_CODE.FOUR_OCTET_AS: // 4-octet AS number
                            if (capLen >= 4) {
                                capability.as4 = buffer.readUInt32BE(tempPosition);
                                tempPosition += 4;
                            }
                            break;
                        case BgpConst.BGP_OPEN_CAP_CODE.BGP_ROLE: // BGP Role Capability
                            if (capLen >= 1) {
                                capability.role = buffer[tempPosition];
                                tempPosition += 1;
                            }
                            break;
                        case BgpConst.BGP_OPEN_CAP_CODE.EXTENDED_NEXT_HOP_ENCODING: // Extended Next Hop Encoding
                            capability.nextHops = [];
                            while (tempPosition + 6 <= capPosition + capLen) {
                                const afi = buffer.readUInt16BE(tempPosition);
                                tempPosition += 2;
                                const safi = buffer.readUInt16BE(tempPosition);
                                tempPosition += 2;
                                const ipType = buffer.readUInt16BE(tempPosition);
                                tempPosition += 2;
                                capability.nextHops.push({ afi, safi, ipType });
                            }

                            if (capability.nextHops.length > 0) {
                                capability.afi = capability.nextHops[0].afi;
                                capability.safi = capability.nextHops[0].safi;
                                capability.ipType = capability.nextHops[0].ipType;
                            }
                            break;
                        case unreachabilityCode:
                            capability.aggregation = Boolean(buffer[tempPosition] & UNREACHABILITY_AGGREGATION);
                            break;
                        case BgpConst.BGP_OPEN_CAP_CODE.ADD_PATH: // ADD-PATH
                            capability.addPaths = [];
                            // Capability value contains one or more tuples of (AFI, SAFI, Send/Receive)
                            // Each tuple is 4 bytes: AFI(2) + SAFI(1) + Send/Receive(1)
                            while (tempPosition < capPosition + capLen) {
                                if (tempPosition + ADD_PATH_TUPLE_BYTES <= capPosition + capLen) {
                                    const afi = buffer.readUInt16BE(tempPosition);
                                    tempPosition += 2;
                                    const safi = buffer[tempPosition];
                                    tempPosition += 1;
                                    const sendReceive = buffer[tempPosition];
                                    tempPosition += 1;
                                    capability.addPaths.push({
                                        afi,
                                        safi,
                                        sendReceive
                                    });
                                } else {
                                    break;
                                }
                            }
                            break;
                        // Other capabilities could be added here
                    }
                    result.capabilities.push(capability);
                    capPosition += capLen;
                }
                position += paramLen;
            } else {
                position += paramLen;
            }
        }
    }

    return result;
}

/**
 * Parse BGP UPDATE message
 * @param {Object} context - Context object
 * @returns {Object} Parsed UPDATE message data
 */
function parseUpdateMessage(buffer, context) {
    let position = BgpConst.BGP_HEAD_LEN;
    const withdrawnRoutesLength = buffer.readUInt16BE(position);
    position += 2;

    const addPathInfo = getAddPathReceiveInfo(
        context,
        BgpConst.BGP_AFI_TYPE.AFI_IPV4,
        BgpConst.BGP_SAFI_TYPE.SAFI_UNICAST
    );

    // Parse withdrawn routes
    const withdrawnRoutesEnd = position + withdrawnRoutesLength;
    if (withdrawnRoutesEnd + 2 > buffer.length) throw new Error('BGP UPDATE withdrawn routes length is inconsistent');
    const parsedWithdrawnRoutes = parseIpv4NlriSequence(
        buffer,
        position,
        Math.min(withdrawnRoutesEnd, buffer.length),
        addPathInfo,
        'Withdrawn route'
    );
    const withdrawnRoutes = parsedWithdrawnRoutes.routes;
    position = withdrawnRoutesEnd;

    // Parse path attributes
    const pathAttributesLength = buffer.readUInt16BE(position);
    position += 2;

    const pathAttributesEnd = position + pathAttributesLength;
    if (pathAttributesEnd > buffer.length) throw new Error('BGP UPDATE path attribute length is inconsistent');
    const {
        pathAttributes,
        nextPosition,
        errors: pathAttributeErrors
    } = parsePathAttributes(buffer, position, pathAttributesEnd, context);
    position = nextPosition;
    annotateEvpnPathAttributes(pathAttributes);
    const attributeErrors = [...pathAttributeErrors];
    const srPolicyAnnounced = pathAttributes.some(
        ({ mpReach }) =>
            [BgpConst.BGP_AFI_TYPE.AFI_IPV4, BgpConst.BGP_AFI_TYPE.AFI_IPV6].includes(mpReach?.afi) &&
            mpReach.safi === BgpConst.BGP_SAFI_TYPE.SAFI_SR_POLICY &&
            mpReach.nlri.length > 0
    );
    if (srPolicyAnnounced) {
        const tunnels = pathAttributes.flatMap(attr => attr.tunnelEncapsulation?.tlvs || []);
        if (tunnels.length !== 1 || tunnels[0].tunnelType !== SR_POLICY_TUNNEL_TYPE) {
            attributeErrors.push('SR Policy requires a single Type 15 tunnel');
        }
        const hasTarget = pathAttributes.some(
            attr =>
                attr.communities?.some(community => community.value === NO_ADVERTISE) ||
                attr.extCommunities?.some(
                    community =>
                        community.type === BgpConst.EXT_COMMUNITY_TYPE.IP &&
                        community.subType === BgpConst.EXT_COMMUNITY_SUB_TYPE.RT
                )
        );
        if (!hasTarget)
            attributeErrors.push('SR Policy requires NO_ADVERTISE or an IPv4 address-specific Route Target');
    }
    const attributeWarnings = [];
    let hasUnreachability = false;
    let hasOtherSafi = withdrawnRoutesLength > 0 || position < buffer.length;
    for (let index = 0; index < pathAttributes.length; index++) {
        const attr = pathAttributes[index];
        const mp = attr.mpReach || attr.mpUnreach;
        if (mp?.safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNREACHABILITY) hasUnreachability = true;
        else if (mp) hasOtherSafi = true;
        // RFC 9552 §8.2.2: discard the entire malformed BGP-LS Attribute when
        // its boundary is intact, so a valid MP_REACH NLRI remains usable.
        if (attr.typeCode === BgpConst.BGP_PATH_ATTR.BGP_LS && attr.valid === false) {
            pathAttributes.splice(index--, 1);
            attributeWarnings.push(`${BGP_LS_DISCARD_WARNING}: ${attr.errors.join('; ')}`);
            continue;
        }
        if (attr.mpReach?.afi === BgpConst.BGP_AFI_TYPE.AFI_BGP_LS && attr.mpReach.nlri.some(route => route.lsSid)) {
            // RFC 9514 §7 requires these attributes for SID advertisements.
            // Report incomplete information without losing the advertised NLRI.
            const tlvs = pathAttributes.find(item => item.valid && item.bgpLs)?.bgpLs || [];
            if (!tlvs.some(tlv => tlv.type === TLV.ENDPOINT_BEHAVIOR))
                attributeWarnings.push('BGP-LS: SRv6 SID is missing Endpoint Behavior TLV (1250)');
            if (
                attr.mpReach.nlri.some(route => route.lsSid && route.protocolId === PROTOCOL.BGP) &&
                !tlvs.some(tlv => tlv.type === TLV.PEER_NODE_SID)
            )
                attributeWarnings.push('BGP-LS: SRv6 BGP EPE SID is missing PeerNode SID TLV (1251)');
        }
        if (attr.valid === false && Array.isArray(attr.errors)) {
            attributeErrors.push(...attr.errors.map(error => `${getBgpPathAttrTypeName(attr.typeCode)}: ${error}`));
        }
        if (Array.isArray(attr.warnings)) {
            attributeWarnings.push(
                ...attr.warnings.map(warning => `${getBgpPathAttrTypeName(attr.typeCode)}: ${warning}`)
            );
        }
    }

    if (hasUnreachability && hasOtherSafi)
        attributeErrors.push('Unreachability cannot be mixed with another SAFI in one UPDATE');
    // Parse NLRI
    const parsedNlri = parseIpv4NlriSequence(buffer, position, buffer.length, addPathInfo, 'NLRI');
    const nlri = parsedNlri.routes;
    const routeErrors = [...parsedWithdrawnRoutes.errors, ...parsedNlri.errors];
    const routeWarnings = [...parsedWithdrawnRoutes.warnings, ...parsedNlri.warnings];

    return {
        withdrawnRoutesLength,
        withdrawnRoutes,
        pathAttributesLength,
        pathAttributes,
        nlri,
        valid: attributeErrors.length === 0 && routeErrors.length === 0,
        error: [...attributeErrors, ...routeErrors].join('; '),
        errors: [...attributeErrors, ...routeErrors],
        warnings: [...attributeWarnings, ...routeWarnings]
    };
}

/**
 * Parses BGP path attributes from a buffer
 * @param {Buffer} buffer - Raw buffer
 * @param {number} startPosition - Start position in buffer
 * @param {number} endPosition - End position in buffer
 * @param {Object} context - Context object
 * @returns {Object} { attributes: Array, nextPosition: number }
 */
function parsePathAttributes(buffer, startPosition, endPosition, context) {
    let position = startPosition;
    const pathAttributes = [];
    const errors = [];
    if (endPosition > buffer.length || startPosition > endPosition) {
        return { pathAttributes, nextPosition: buffer.length, errors: ['Path attribute section is truncated'] };
    }

    while (position < endPosition) {
        if (position + 2 > endPosition) {
            errors.push('Path attribute header is truncated');
            break;
        }
        const flags = buffer[position];
        const typeCode = buffer[position + 1];
        position += 2;

        const extendedLength = (flags & BgpConst.BGP_PATH_ATTR_FLAGS.EXTENDED_LENGTH) !== 0;
        let attributeLength;

        if (extendedLength) {
            if (position + 2 > endPosition) {
                errors.push('Path attribute extended length is truncated');
                break;
            }
            attributeLength = buffer.readUInt16BE(position);
            position += 2;
        } else {
            if (position + 1 > endPosition) {
                errors.push('Path attribute length is truncated');
                break;
            }
            attributeLength = buffer[position];
            position += 1;
        }

        if (position + attributeLength > endPosition) {
            errors.push('Path attribute value exceeds its section');
            break;
        }
        const attributeValue = buffer.subarray(position, position + attributeLength);
        position += attributeLength;

        const attribute = {
            flags,
            typeCode,
            length: attributeLength,
            value: attributeValue
        };
        if (!isValidPathAttributeLength(typeCode, attributeLength)) {
            attribute.valid = false;
            attribute.errors = [`Invalid attribute length ${attributeLength}`];
            pathAttributes.push(attribute);
            continue;
        }
        if (
            (typeCode === BgpConst.BGP_PATH_ATTR.COMMUNITY && attributeLength % 4 !== 0) ||
            (typeCode === BgpConst.BGP_PATH_ATTR.EXTENDED_COMMUNITIES && attributeLength % 8 !== 0)
        ) {
            attribute.valid = false;
            attribute.errors = ['Community attribute value is truncated'];
            pathAttributes.push(attribute);
            continue;
        }

        // Parse specific attribute types
        switch (typeCode) {
            case BgpConst.BGP_PATH_ATTR.ORIGIN: {
                // ORIGIN
                if (attributeValue[0] > 2) {
                    attribute.valid = false;
                    attribute.errors = ['ORIGIN value is invalid'];
                } else attribute.origin = getBgpOriginType(attributeValue[0]);
                break;
            }
            case BgpConst.BGP_PATH_ATTR.AS_PATH:
            case BgpConst.BGP_PATH_ATTR.AS4_PATH: {
                const parsedPath = parseAsPath(
                    attributeValue,
                    typeCode === BgpConst.BGP_PATH_ATTR.AS4_PATH ? 4 : context?.asnSize
                );
                attribute.segments = parsedPath.segments;
                attribute.valid = parsedPath.errors.length === 0;
                attribute.errors = parsedPath.errors;
                break;
            }
            case BgpConst.BGP_PATH_ATTR.NEXT_HOP: {
                // NEXT_HOP
                if (attributeValue.length === 4) {
                    attribute.nextHop = `${attributeValue[0]}.${attributeValue[1]}.${attributeValue[2]}.${attributeValue[3]}`;
                }
                break;
            }
            case BgpConst.BGP_PATH_ATTR.MED: {
                // MED
                if (attributeValue.length >= 4) attribute.med = attributeValue.readUInt32BE(0);
                break;
            }
            case BgpConst.BGP_PATH_ATTR.LOCAL_PREF: {
                // LOCAL_PREF
                if (attributeValue.length >= 4) attribute.localPref = attributeValue.readUInt32BE(0);
                break;
            }
            case BgpConst.BGP_PATH_ATTR.ATOMIC_AGGREGATE: {
                attribute.atomicAggregate = true;
                break;
            }
            case BgpConst.BGP_PATH_ATTR.AGGREGATOR:
            case BgpConst.BGP_PATH_ATTR.AS4_AGGREGATOR: {
                const asnBytes = attributeLength - 4;
                attribute.aggregatorAs = attributeValue.readUIntBE(0, asnBytes);
                attribute.aggregatorIp = ipv4BufferToString(attributeValue.subarray(asnBytes), BgpConst.IP_HOST_LEN);
                break;
            }
            case BgpConst.BGP_PATH_ATTR.ORIGINATOR_ID: {
                attribute.originatorId = ipv4BufferToString(attributeValue, BgpConst.IP_HOST_LEN);
                break;
            }
            case BgpConst.BGP_PATH_ATTR.CLUSTER_LIST: {
                attribute.clusterList = [];
                for (let offset = 0; offset < attributeLength; offset += 4) {
                    attribute.clusterList.push(
                        ipv4BufferToString(attributeValue.subarray(offset, offset + 4), BgpConst.IP_HOST_LEN)
                    );
                }
                break;
            }
            case BgpConst.BGP_PATH_ATTR.COMMUNITY: {
                // COMMUNITY
                attribute.communities = parseCommunities(attributeValue);
                break;
            }
            case BgpConst.BGP_PATH_ATTR.EXTENDED_COMMUNITIES: {
                // EXTENDED_COMMUNITIES
                attribute.extCommunities = parseExtCommunities(attributeValue);
                break;
            }
            case BgpConst.BGP_PATH_ATTR.PMSI_TUNNEL: {
                attribute.pmsiTunnel = parsePmsiTunnelAttribute(attributeValue);
                attribute.valid = attribute.pmsiTunnel.valid;
                attribute.errors = attribute.pmsiTunnel.errors;
                break;
            }
            case BgpConst.BGP_PATH_ATTR.TUNNEL_ENCAPSULATION: {
                attribute.tunnelEncapsulation = parseTunnelEncapsulationAttribute(attributeValue);
                attribute.valid = attribute.tunnelEncapsulation.valid;
                attribute.errors = attribute.tunnelEncapsulation.errors;
                break;
            }
            case BgpConst.BGP_PATH_ATTR.BGP_LS: {
                const { tlvs, errors, warnings } = parseBgpLsAttribute(attributeValue);
                attribute.bgpLs = tlvs;
                attribute.valid = errors.length === 0;
                attribute.errors = errors;
                attribute.warnings = warnings;
                break;
            }
            case BgpConst.BGP_PATH_ATTR.PREFIX_SID: {
                attribute.prefixSid = parseBgpPrefixSidAttribute(attributeValue);
                attribute.valid = attribute.prefixSid.valid;
                attribute.errors = attribute.prefixSid.errors;
                attribute.warnings = attribute.prefixSid.warnings;
                break;
            }
            case BgpConst.BGP_PATH_ATTR.MP_REACH_NLRI: {
                // MP_REACH_NLRI
                attribute.mpReach = parseMpReachNlri(attributeValue, context);
                attribute.valid = attribute.mpReach.valid;
                attribute.errors = attribute.mpReach.errors;
                attribute.warnings = attribute.mpReach.warnings;
                break;
            }
            case BgpConst.BGP_PATH_ATTR.MP_UNREACH_NLRI: {
                // MP_UNREACH_NLRI
                attribute.mpUnreach = parseMpUnreachNlri(attributeValue, context);
                attribute.valid = attribute.mpUnreach.valid;
                attribute.errors = attribute.mpUnreach.errors;
                attribute.warnings = attribute.mpUnreach.warnings;
                break;
            }
            case BgpConst.BGP_PATH_ATTR.PATH_OTC: {
                // OTC
                if (attributeValue.length >= 4) attribute.otc = attributeValue.readUInt32BE(0);
                break;
            }
        }

        pathAttributes.push(attribute);
    }

    return { pathAttributes, nextPosition: endPosition, errors };
}

/**
 * Parse BGP NOTIFICATION message
 * @param {Buffer} buffer - Raw BGP packet buffer
 * @returns {Object} Parsed NOTIFICATION message data
 */
function parseNotificationMessage(buffer) {
    let position = BgpConst.BGP_HEAD_LEN;
    const errorCode = buffer[position];
    position += 1;
    const errorSubcode = buffer[position];
    position += 1;

    const data = buffer.subarray(position);

    return {
        errorCode,
        errorSubcode,
        data
    };
}

/**
 * Parse BGP ROUTE-REFRESH message
 * @param {Buffer} buffer - Raw BGP packet buffer
 * @returns {Object} Parsed ROUTE-REFRESH message data
 */
function parseRouteRefreshMessage(buffer) {
    let position = BgpConst.BGP_HEAD_LEN;
    const afi = buffer.readUInt16BE(position);
    position += 2;
    const subType = buffer[position];
    position += 1;
    const safi = buffer[position];

    return {
        afi,
        subType,
        safi
    };
}

/**
 * Parse COMMUNITIES attribute
 * @param {Buffer} buffer - COMMUNITIES attribute value
 * @returns {Array} Array of community values
 */
function parseCommunities(buffer) {
    const communities = [];

    for (let i = 0; i < buffer.length; i += 4) {
        communities.push(parseStandardCommunity(buffer.subarray(i, i + 4)));
    }

    return communities;
}

function parseExtCommunities(buffer) {
    const extCommunities = [];

    for (let i = 0; i < buffer.length; i += 8) {
        const subBuffer = buffer.subarray(i, i + 8);
        if (subBuffer.length !== 8) {
            extCommunities.push({
                rawHex: subBuffer.toString('hex'),
                valid: false,
                formatted: `truncated(${subBuffer.toString('hex')})`
            });
            continue;
        }

        const community = parseExtendedCommunity(subBuffer);
        if (community.kind === 'encapsulation') {
            const tunnelType = subBuffer.readUInt16BE(6);
            community.encapsulation = bgpAddressFamily.buildBgpTunnelEncapsulation(tunnelType, 'extended-community');
        }

        extCommunities.push(community);
    }

    return extCommunities;
}

function parsePmsiTunnelAttribute(buffer) {
    const errors = [];
    if (buffer.length < 5) {
        errors.push(`PMSI Tunnel attribute is truncated: ${buffer.length} octets`);
        return {
            valid: false,
            errors,
            flags: buffer.length > 0 ? buffer[0] : null,
            tunnelType: buffer.length > 1 ? buffer[1] : null,
            tunnelTypeName: buffer.length > 1 ? bgpAddressFamily.getPmsiTunnelTypeName(buffer[1]) : null,
            label: null,
            labelPresent: false,
            tunnelIdentifierHex: buffer.length > 2 ? buffer.subarray(2).toString('hex') : ''
        };
    }

    const raw24 = (buffer[2] << 16) | (buffer[3] << 8) | buffer[4];
    const label = bgpAddressFamily.buildEvpnLabel(raw24);
    return {
        valid: true,
        errors,
        flags: buffer[0],
        tunnelType: buffer[1],
        tunnelTypeName: bgpAddressFamily.getPmsiTunnelTypeName(buffer[1]),
        label,
        labelPresent: raw24 !== 0,
        tunnelIdentifierHex: buffer.subarray(5).toString('hex')
    };
}

function parseTunnelEncapsulationAttribute(buffer) {
    const tlvs = [];
    const errors = [];
    let position = 0;

    while (position < buffer.length) {
        if (position + 4 > buffer.length) {
            errors.push(`Tunnel Encapsulation TLV header is truncated at offset ${position}`);
            break;
        }

        const tunnelType = buffer.readUInt16BE(position);
        position += 2;
        const length = buffer.readUInt16BE(position);
        position += 2;
        if (position + length > buffer.length) {
            errors.push(`Tunnel Encapsulation TLV ${tunnelType} length exceeds attribute: ${length}`);
            break;
        }

        const value = buffer.subarray(position, position + length);
        position += length;
        tlvs.push({
            ...bgpAddressFamily.buildBgpTunnelEncapsulation(tunnelType, 'tunnel-encapsulation-attribute'),
            length,
            valueHex: value.toString('hex'),
            ...(tunnelType === SR_POLICY_TUNNEL_TYPE ? { subTlvs: parseSrPolicySubTlvs(value, errors) } : {})
        });
    }

    return {
        tlvs,
        valid: errors.length === 0,
        errors
    };
}

function readUint24BE(buffer, position) {
    return (buffer[position] << 16) | (buffer[position + 1] << 8) | buffer[position + 2];
}

function parseBgpPrefixSidLabelIndexTlv(value, errors) {
    if (value.length !== 7) {
        errors.push(`BGP Prefix-SID Label-Index TLV length must be 7 octets: ${value.length}`);
    }

    return {
        reserved: value.length >= 1 ? value[0] : null,
        flags: value.length >= 3 ? value.readUInt16BE(1) : null,
        labelIndex: value.length >= 7 ? value.readUInt32BE(3) : null
    };
}

function parseBgpPrefixSidOriginatorSrgbTlv(value, errors) {
    if (value.length < 8 || (value.length - 2) % 6 !== 0) {
        errors.push(
            `BGP Prefix-SID Originator SRGB TLV length must be 2 + non-zero multiple of 6 octets: ${value.length}`
        );
    }

    const flags = value.length >= 2 ? value.readUInt16BE(0) : null;
    const ranges = [];
    let position = 2;
    while (position + 6 <= value.length) {
        const start = readUint24BE(value, position);
        const range = readUint24BE(value, position + 3);
        ranges.push({
            start,
            range,
            end: range > 0 ? start + range - 1 : start
        });
        position += 6;
    }

    return {
        flags,
        ranges
    };
}

function parseSrv6ServiceDataSubSubTlvs(buffer, errors) {
    const subSubTlvs = [];
    let position = 0;

    while (position < buffer.length) {
        if (position + 3 > buffer.length) {
            errors.push(`SRv6 Service Data Sub-Sub-TLV header is truncated at offset ${position}`);
            break;
        }

        const type = buffer[position];
        const length = buffer.readUInt16BE(position + 1);
        const valueStart = position + 3;
        const valueEnd = valueStart + length;
        if (valueEnd > buffer.length) {
            errors.push(`SRv6 Service Data Sub-Sub-TLV ${type} length exceeds parent: ${length}`);
            break;
        }

        const value = buffer.subarray(valueStart, valueEnd);
        const subSubTlv = {
            type,
            typeName: bgpAddressFamily.getSrv6ServiceDataSubSubTlvTypeName(type),
            length,
            rawValue: value.toString('hex')
        };

        if (type === SID_STRUCTURE_SUB_SUB_TLV) {
            if (length !== 6) {
                errors.push(`SRv6 SID Structure Sub-Sub-TLV length must be 6 octets: ${length}`);
            }
            subSubTlv.sidStructure = {
                locatorBlockLength: value.length >= 1 ? value[0] : null,
                locatorNodeLength: value.length >= 2 ? value[1] : null,
                functionLength: value.length >= 3 ? value[2] : null,
                argumentLength: value.length >= 4 ? value[3] : null,
                transpositionLength: value.length >= 5 ? value[4] : null,
                transpositionOffset: value.length >= 6 ? value[5] : null
            };
        }

        subSubTlvs.push(subSubTlv);
        position = valueEnd;
    }

    return subSubTlvs;
}

function parseSrv6SidInformationSubTlv(value, errors) {
    if (value.length < 21) {
        errors.push(`SRv6 SID Information Sub-TLV length must be at least 21 octets: ${value.length}`);
    }

    const sidBuffer = value.length >= 17 ? value.subarray(1, 17) : Buffer.alloc(0);
    const flags = value.length >= 18 ? value[17] : null;
    const endpointBehavior = value.length >= 20 ? value.readUInt16BE(18) : null;
    const reserved2 = value.length >= 21 ? value[20] : null;
    const subSubTlvBuffer = value.length > 21 ? value.subarray(21) : Buffer.alloc(0);
    const subSubTlvs = parseSrv6ServiceDataSubSubTlvs(subSubTlvBuffer, errors);
    const sidStructureSubSubTlv = subSubTlvs.find(
        subSubTlv => subSubTlv.type === SID_STRUCTURE_SUB_SUB_TLV && subSubTlv.sidStructure
    );

    return {
        reserved: value.length >= 1 ? value[0] : null,
        sid:
            sidBuffer.length === BgpConst.IPV6_HOST_BYTE_LEN
                ? ipv6BufferToString(sidBuffer, BgpConst.IPV6_HOST_LEN)
                : null,
        sidHex: sidBuffer.toString('hex'),
        endpointBehavior,
        endpointBehaviorName:
            endpointBehavior !== null ? bgpAddressFamily.getSrv6EndpointBehaviorName(endpointBehavior) : null,
        reserved2,
        flags,
        subSubTlvs,
        sidStructure: sidStructureSubSubTlv?.sidStructure || null
    };
}

function parseSrv6ServiceSubTlvs(buffer, errors) {
    const subTlvs = [];
    const sidInfos = [];
    let position = 0;

    while (position < buffer.length) {
        if (position + 3 > buffer.length) {
            errors.push(`SRv6 Service Sub-TLV header is truncated at offset ${position}`);
            break;
        }

        const type = buffer[position];
        const length = buffer.readUInt16BE(position + 1);
        const valueStart = position + 3;
        const valueEnd = valueStart + length;
        if (valueEnd > buffer.length) {
            errors.push(`SRv6 Service Sub-TLV ${type} length exceeds service TLV: ${length}`);
            break;
        }

        const value = buffer.subarray(valueStart, valueEnd);
        const subTlv = {
            type,
            typeName: bgpAddressFamily.getSrv6ServiceSubTlvTypeName(type),
            length,
            rawValue: value.toString('hex')
        };

        if (type === SID_INFORMATION_SUB_TLV) {
            subTlv.sidInformation = parseSrv6SidInformationSubTlv(value, errors);
            sidInfos.push(subTlv.sidInformation);
        }

        subTlvs.push(subTlv);
        position = valueEnd;
    }

    return {
        subTlvs,
        sidInfos
    };
}

function parseBgpPrefixSidSrv6ServiceTlv(type, value, errors) {
    if (value.length < 1) {
        errors.push(`BGP Prefix-SID ${bgpAddressFamily.getBgpPrefixSidTlvTypeName(type)} TLV is truncated`);
    }

    const serviceTlv = {
        serviceType:
            type === PREFIX_SID_TLV.SRV6_L3_SERVICE
                ? 'l3'
                : type === PREFIX_SID_TLV.SRV6_L2_SERVICE
                  ? 'l2'
                  : type === PREFIX_SID_TLV.SRV6_VPN
                    ? 'vpn'
                    : 'transport',
        reserved: value.length >= 1 ? value[0] : null,
        subTlvs: [],
        sidInfos: []
    };

    const parsedSubTlvs = parseSrv6ServiceSubTlvs(value.length > 1 ? value.subarray(1) : Buffer.alloc(0), errors);
    serviceTlv.subTlvs = parsedSubTlvs.subTlvs;
    serviceTlv.sidInfos = parsedSubTlvs.sidInfos;
    return serviceTlv;
}

function formatBgpPrefixSid(prefixSid) {
    if (!prefixSid || !Array.isArray(prefixSid.tlvs)) {
        return '';
    }

    const parts = [];
    if (prefixSid.labelIndex?.labelIndex !== null && prefixSid.labelIndex?.labelIndex !== undefined) {
        parts.push(`Label-Index ${prefixSid.labelIndex.labelIndex}`);
    }
    if (prefixSid.originatorSrgb?.ranges?.length > 0) {
        const ranges = prefixSid.originatorSrgb.ranges.map(range => `${range.start}+${range.range}`).join(',');
        parts.push(`SRGB ${ranges}`);
    }
    if (Array.isArray(prefixSid.srv6Services)) {
        prefixSid.srv6Services.forEach(service => {
            service.sidInfos.forEach(sidInfo => {
                const serviceName =
                    service.serviceType === 'l2'
                        ? 'SRv6 L2'
                        : service.serviceType === 'l3'
                          ? 'SRv6 L3'
                          : service.serviceType === 'vpn'
                            ? 'SRv6 VPN'
                            : 'SRv6';
                parts.push(
                    `${serviceName} ${sidInfo.sid || sidInfo.sidHex} ${sidInfo.endpointBehaviorName || ''}`.trim()
                );
            });
        });
    }
    if (parts.length === 0 && prefixSid.tlvs.length > 0) {
        parts.push(prefixSid.tlvs.map(tlv => `${tlv.typeName}(${tlv.length})`).join(', '));
    }

    return parts.join(', ');
}

function parseBgpPrefixSidAttribute(buffer) {
    const tlvs = [];
    const errors = [];
    const warnings = [];
    const seenRecognizedTypes = new Set();
    let labelIndex = null;
    let originatorSrgb = null;
    const srv6Services = [];
    let position = 0;

    while (position < buffer.length) {
        if (position + 3 > buffer.length) {
            errors.push(`BGP Prefix-SID TLV header is truncated at offset ${position}`);
            break;
        }

        const type = buffer[position];
        const length = buffer.readUInt16BE(position + 1);
        const valueStart = position + 3;
        const valueEnd = valueStart + length;
        if (valueEnd > buffer.length) {
            errors.push(`BGP Prefix-SID TLV ${type} length exceeds attribute: ${length}`);
            break;
        }

        const value = buffer.subarray(valueStart, valueEnd);
        const tlv = {
            type,
            typeName: bgpAddressFamily.getBgpPrefixSidTlvTypeName(type),
            length,
            rawValue: value.toString('hex')
        };

        if (
            [
                PREFIX_SID_TLV.LABEL_INDEX,
                PREFIX_SID_TLV.ORIGINATOR_SRGB,
                PREFIX_SID_TLV.SRV6_L3_SERVICE,
                PREFIX_SID_TLV.SRV6_L2_SERVICE
            ].includes(type) &&
            seenRecognizedTypes.has(type)
        ) {
            warnings.push(`Duplicate BGP Prefix-SID ${tlv.typeName} TLV ignored`);
            tlv.ignored = true;
            tlvs.push(tlv);
            position = valueEnd;
            continue;
        }

        switch (type) {
            case PREFIX_SID_TLV.LABEL_INDEX:
                tlv.labelIndex = parseBgpPrefixSidLabelIndexTlv(value, errors);
                labelIndex = tlv.labelIndex;
                seenRecognizedTypes.add(type);
                break;
            case PREFIX_SID_TLV.ORIGINATOR_SRGB:
                tlv.originatorSrgb = parseBgpPrefixSidOriginatorSrgbTlv(value, errors);
                originatorSrgb = tlv.originatorSrgb;
                seenRecognizedTypes.add(type);
                break;
            case PREFIX_SID_TLV.SRV6_VPN:
            case PREFIX_SID_TLV.SRV6_L3_SERVICE:
            case PREFIX_SID_TLV.SRV6_L2_SERVICE:
            case PREFIX_SID_TLV.SRV6_TRANSPORT:
                tlv.srv6Service = parseBgpPrefixSidSrv6ServiceTlv(type, value, errors);
                srv6Services.push(tlv.srv6Service);
                seenRecognizedTypes.add(type);
                break;
            default:
                break;
        }

        tlvs.push(tlv);
        position = valueEnd;
    }

    const prefixSid = {
        tlvs,
        labelIndex,
        originatorSrgb,
        srv6Services,
        valid: errors.length === 0,
        errors,
        warnings
    };
    prefixSid.formatted = formatBgpPrefixSid(prefixSid);

    return prefixSid;
}

function buildEvpnEncapsulationSummary(pathAttributes) {
    const encapsulations = [];

    pathAttributes.forEach(attr => {
        if (Array.isArray(attr.extCommunities)) {
            attr.extCommunities.forEach(community => {
                if (community.encapsulation) {
                    encapsulations.push(community.encapsulation);
                }
            });
        }

        if (Array.isArray(attr.tunnelEncapsulation?.tlvs)) {
            encapsulations.push(...attr.tunnelEncapsulation.tlvs);
        }
    });

    if (encapsulations.length === 0) {
        return null;
    }

    const uniqueByTunnelType = new Map();
    encapsulations.forEach(encapsulation => {
        uniqueByTunnelType.set(encapsulation.tunnelType, encapsulation);
    });
    const uniqueEncapsulations = Array.from(uniqueByTunnelType.values());
    const hasVni = uniqueEncapsulations.some(encapsulation => encapsulation.labelType === 'vni');
    const hasMpls = uniqueEncapsulations.some(encapsulation => encapsulation.labelType === 'mpls');
    const hasUnknown = uniqueEncapsulations.some(encapsulation => encapsulation.labelType === 'unknown');
    const labelType =
        hasVni && !hasMpls && !hasUnknown ? 'vni' : hasMpls && !hasVni && !hasUnknown ? 'mpls' : 'unknown';

    return {
        labelType,
        isVni: labelType === 'vni',
        isMpls: labelType === 'mpls',
        tunnelType: uniqueEncapsulations.length === 1 ? uniqueEncapsulations[0].tunnelType : null,
        tunnelTypeName: uniqueEncapsulations.length === 1 ? uniqueEncapsulations[0].tunnelTypeName : null,
        tunnelTypes: uniqueEncapsulations.map(encapsulation => encapsulation.tunnelType),
        tunnelTypeNames: uniqueEncapsulations.map(encapsulation => encapsulation.tunnelTypeName),
        encapsulations: uniqueEncapsulations
    };
}

function annotatePmsiTunnel(pmsiTunnel, encapsulation) {
    if (!pmsiTunnel) {
        return null;
    }

    const annotated = {
        ...pmsiTunnel,
        label: bgpAddressFamily.annotateEvpnLabel(pmsiTunnel.label, encapsulation)
    };
    annotated.labels = annotated.labelPresent && annotated.label ? [annotated.label] : [];
    return annotated;
}

function buildEvpnSrv6Encapsulation(encapsulation) {
    return {
        ...encapsulation,
        source: 'prefixSid',
        labelType: 'srv6',
        isSrv6: true,
        isVni: false,
        isMpls: false
    };
}

function annotateEvpnRoute(route, encapsulation, pmsiTunnel, srv6Services) {
    if (!route || route.routeType === undefined) {
        return;
    }

    const routeServices = srv6Services.filter(service =>
        service.serviceType === 'l2' ? [1, 2, 3].includes(route.routeType) : [2, 5].includes(route.routeType)
    );
    if (routeServices.length > 0) {
        route.srv6Services = routeServices;
        encapsulation = buildEvpnSrv6Encapsulation(encapsulation);
    }

    if (encapsulation) {
        route.encapsulation = encapsulation;
        route.encapsulationType = encapsulation.labelType;
    }

    if (pmsiTunnel && route.routeType === 3) {
        route.pmsiTunnel = annotatePmsiTunnel(pmsiTunnel, encapsulation);
        if ((!Array.isArray(route.labels) || route.labels.length === 0) && route.pmsiTunnel.labels.length > 0) {
            route.labels = route.pmsiTunnel.labels;
        }
    }

    if (Array.isArray(route.labels)) {
        route.labels = route.labels.map(label => bgpAddressFamily.annotateEvpnLabel(label, encapsulation));
    }
}

function annotateEvpnNlriList(nlriList, afi, safi, encapsulation, pmsiTunnel, srv6Services) {
    if (afi !== BgpConst.BGP_AFI_TYPE.AFI_L2VPN || safi !== BgpConst.BGP_SAFI_TYPE.SAFI_EVPN) {
        return;
    }

    nlriList.forEach(route => annotateEvpnRoute(route, encapsulation, pmsiTunnel, srv6Services));
}

function annotateEvpnPathAttributes(pathAttributes) {
    const encapsulation = buildEvpnEncapsulationSummary(pathAttributes);
    const srv6Services = pathAttributes.flatMap(attr => {
        if (attr.valid === false || !Array.isArray(attr.prefixSid?.srv6Services)) return [];
        return attr.prefixSid.srv6Services.flatMap(service => {
            if (!['l2', 'l3'].includes(service.serviceType)) return [];
            return service.sidInfos
                .filter(info => info.sid)
                .map(info => ({
                    serviceType: service.serviceType,
                    sid: info.sid,
                    endpointBehavior: info.endpointBehavior,
                    endpointBehaviorName: info.endpointBehaviorName,
                    sidStructure: info.sidStructure
                }));
        });
    });
    const hasSrv6Imet =
        srv6Services.some(service => service.serviceType === 'l2') &&
        pathAttributes.some(
            attr =>
                attr.mpReach?.afi === BgpConst.BGP_AFI_TYPE.AFI_L2VPN &&
                attr.mpReach?.safi === BgpConst.BGP_SAFI_TYPE.SAFI_EVPN &&
                attr.mpReach.nlri.some(route => route.routeType === 3)
        );
    const pmsiEncapsulation = hasSrv6Imet ? buildEvpnSrv6Encapsulation(encapsulation) : encapsulation;
    let pmsiTunnel = null;

    pathAttributes.forEach(attr => {
        if (attr.pmsiTunnel) {
            attr.pmsiTunnel = annotatePmsiTunnel(attr.pmsiTunnel, pmsiEncapsulation);
            pmsiTunnel = attr.pmsiTunnel;
        }
    });

    pathAttributes.forEach(attr => {
        if (attr.mpReach) {
            annotateEvpnNlriList(
                attr.mpReach.nlri,
                attr.mpReach.afi,
                attr.mpReach.safi,
                encapsulation,
                pmsiTunnel,
                srv6Services
            );
        }
        if (attr.mpUnreach) {
            annotateEvpnNlriList(
                attr.mpUnreach.withdrawnRoutes,
                attr.mpUnreach.afi,
                attr.mpUnreach.safi,
                encapsulation,
                pmsiTunnel,
                srv6Services
            );
        }
    });
}

/**
 * Parse MP_REACH_NLRI attribute
 * @param {Buffer} buffer - MP_REACH_NLRI attribute value
 * @param {Object} context - Context object
 * @returns {Object} Parsed MP_REACH_NLRI data
 */
function parseMpReachNlri(buffer, context) {
    if (buffer.length < 5) throw new Error('MP_REACH_NLRI header is truncated');
    let position = 0;
    const afi = buffer.readUInt16BE(position);
    position += 2;
    const safi = buffer[position];
    position += 1;
    const nextHopLength = buffer[position];
    position += 1;
    if (position + nextHopLength + 1 > buffer.length) throw new Error('MP_REACH_NLRI next hop is truncated');

    if (
        [BgpConst.BGP_AFI_TYPE.AFI_IPV4, BgpConst.BGP_AFI_TYPE.AFI_IPV6].includes(afi) &&
        safi === BgpConst.BGP_SAFI_TYPE.SAFI_SR_POLICY &&
        ![4, 16, 32].includes(nextHopLength)
    )
        throw new Error('Invalid SR Policy next-hop length');
    if (
        safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNREACHABILITY &&
        ((afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 && nextHopLength !== 4) ||
            (afi === BgpConst.BGP_AFI_TYPE.AFI_IPV6 && ![16, 32].includes(nextHopLength)))
    )
        throw new Error('Invalid Unreachability next-hop length');
    const nextHop = bgpAddressFamily.parseNextHop(buffer, position, nextHopLength, afi, safi);

    position += nextHopLength;

    // Skip the reserved byte
    position += 1;

    const parsedNlri = parseAddressFamilyNlriSequence(
        buffer,
        position,
        buffer.length,
        afi,
        safi,
        false,
        getAddPathReceiveInfo(context, afi, safi),
        'NLRI'
    );

    return {
        afi,
        safi,
        nextHopLength,
        nextHop,
        nlri: parsedNlri.routes,
        valid: parsedNlri.valid,
        errors: parsedNlri.errors,
        warnings: parsedNlri.warnings
    };
}

/**
 * Parse MP_UNREACH_NLRI attribute
 * @param {Buffer} buffer - MP_UNREACH_NLRI attribute value
 * @param {Object} context - Context object
 * @returns {Object} Parsed MP_UNREACH_NLRI data
 */
function parseMpUnreachNlri(buffer, context) {
    if (buffer.length < 3) throw new Error('MP_UNREACH_NLRI header is truncated');
    let position = 0;
    const afi = buffer.readUInt16BE(position);
    position += 2;
    const safi = buffer[position];
    position += 1;

    const parsedWithdrawnRoutes = parseAddressFamilyNlriSequence(
        buffer,
        position,
        buffer.length,
        afi,
        safi,
        true,
        getAddPathReceiveInfo(context, afi, safi),
        'Withdrawn NLRI'
    );

    return {
        afi,
        safi,
        withdrawnRoutes: parsedWithdrawnRoutes.routes,
        valid: parsedWithdrawnRoutes.valid,
        errors: parsedWithdrawnRoutes.errors,
        warnings: parsedWithdrawnRoutes.warnings
    };
}

function formatBgpSummaryRoute(route, afi, safi, indent, includePathId = true) {
    const prefix = formatBgpRoutePrefix({ afi: afi ?? 1, safi: safi ?? 1, nlriDetail: route });
    const lines = [`${indent}- ${prefix}`];
    if (includePathId && route.pathId) lines.push(`${indent}  Path ID: ${route.pathId}`);
    for (const [name, value] of getNlriRouteAttributes(route, safi)) {
        lines.push(`${indent}  ${name}: ${value}`);
    }
    if (route.errors?.length) lines.push(`${indent}  Errors: ${route.errors.join('; ')}`);
    if (route.warnings?.length) lines.push(`${indent}  Warnings: ${route.warnings.join('; ')}`);
    if (route.valid === false && route.rawNlri) lines.push(`${indent}  Raw: ${route.rawNlri}`);
    return lines.join('\n');
}

function getBgpPacketSummary(parsedPacket) {
    if (!parsedPacket || parsedPacket.type === undefined || parsedPacket.type === null) {
        return `Invalid BGP packet: ${parsedPacket?.error || 'Unknown error'}`;
    }

    const typeName = getBgpPacketTypeName(parsedPacket.type);
    let summary = `BGP ${typeName} Message (${parsedPacket.length} bytes)`;
    if (parsedPacket.valid === false) {
        const issues = Array.isArray(parsedPacket.errors) && parsedPacket.errors.length > 0 ? parsedPacket.errors : [];
        const issueText = parsedPacket.error || issues.join('; ') || 'Unknown error';
        summary += `\nInvalid: ${issueText}`;
    }

    switch (parsedPacket.type) {
        case BgpConst.BGP_PACKET_TYPE.OPEN: // OPEN
            summary += `\nVersion: ${parsedPacket.version}`;
            summary += `\nAS: ${parsedPacket.asn}`;
            summary += `\nHold Time: ${parsedPacket.holdTime} seconds`;
            summary += `\nRouter ID: ${parsedPacket.routerId}`;

            if (parsedPacket.capabilities && parsedPacket.capabilities.length > 0) {
                summary += '\nCapabilities:';
                parsedPacket.capabilities.forEach(cap => {
                    const capName = getBgpOpenCapabilityName(cap.code, cap.aggregation !== undefined);
                    summary += `\n  - ${capName}`;

                    if (cap.code === BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS) {
                        // Multiprotocol
                        const afiName = getBgpAfiName(cap.afi);
                        const safiName = getBgpSafiName(cap.safi);
                        summary += ` (${afiName}/${safiName})`;
                    } else if (cap.code === BgpConst.BGP_OPEN_CAP_CODE.FOUR_OCTET_AS) {
                        // 4-octet AS
                        summary += ` (AS${cap.as4})`;
                    } else if (cap.code === BgpConst.BGP_OPEN_CAP_CODE.BGP_ROLE) {
                        // BGP Role
                        const roleName = getBgpOpenRoleName(cap.role);
                        summary += ` (${roleName})`;
                    } else if (cap.code === BgpConst.BGP_OPEN_CAP_CODE.EXTENDED_NEXT_HOP_ENCODING) {
                        // Extended Next Hop Encoding
                        if (cap.nextHops && cap.nextHops.length > 0) {
                            cap.nextHops.forEach(nextHop => {
                                const afiName = getBgpAfiName(nextHop.afi);
                                const safiName = getBgpSafiName(nextHop.safi);
                                const ipTypeName = getIpTypeName(nextHop.ipType);
                                summary += `\n    - ${afiName}/${safiName}/${ipTypeName}`;
                            });
                        } else {
                            const afiName = getBgpAfiName(cap.afi);
                            const safiName = getBgpSafiName(cap.safi);
                            const ipTypeName = getIpTypeName(cap.ipType);
                            summary += ` (${afiName}/${safiName}/${ipTypeName})`;
                        }
                    } else if (cap.aggregation !== undefined) {
                        summary += ` (Code=${cap.code}, A=${Number(cap.aggregation)})`;
                    } else if (cap.code === BgpConst.BGP_OPEN_CAP_CODE.ADD_PATH) {
                        // ADD-PATH
                        if (cap.addPaths && cap.addPaths.length > 0) {
                            cap.addPaths.forEach(path => {
                                const afiName = getBgpAfiName(path.afi);
                                const safiName = getBgpSafiName(path.safi);
                                const direction = getBgpAddPathTypeName(path.sendReceive);
                                summary += `\n    - ${afiName}/${safiName}: ${direction}`;
                            });
                        }
                    }
                });
            }
            break;

        case BgpConst.BGP_PACKET_TYPE.UPDATE: // UPDATE
            for (const warning of parsedPacket.warnings || []) {
                if (warning.startsWith(BGP_LS_DISCARD_WARNING) || warning.startsWith('BGP-LS:'))
                    summary += `\nWarning: ${warning}`;
            }
            if (parsedPacket.withdrawnRoutes && parsedPacket.withdrawnRoutes.length > 0) {
                summary += '\nWithdrawn Routes:';
                parsedPacket.withdrawnRoutes.forEach(route => {
                    summary += `\n${formatBgpSummaryRoute(route, null, null, '  ', false)}`;
                });
            }

            if (parsedPacket.pathAttributes && parsedPacket.pathAttributes.length > 0) {
                summary += '\nPath Attributes:';
                parsedPacket.pathAttributes.forEach(attr => {
                    const attrName = getBgpPathAttrTypeName(attr.typeCode);
                    summary += `\n  - ${attrName}`;

                    if (attr.typeCode === BgpConst.BGP_PATH_ATTR.ORIGIN) {
                        summary += `: ${attr.origin}`;
                    } else if (
                        attr.typeCode === BgpConst.BGP_PATH_ATTR.AS_PATH ||
                        attr.typeCode === BgpConst.BGP_PATH_ATTR.AS4_PATH
                    ) {
                        if (attr.segments) summary += `: ${formatAsPath(attr.segments)}`;
                    } else if (attr.typeCode === BgpConst.BGP_PATH_ATTR.NEXT_HOP) {
                        summary += `: ${attr.nextHop}`;
                    } else if (attr.typeCode === BgpConst.BGP_PATH_ATTR.LOCAL_PREF) {
                        summary += `: ${attr.localPref}`;
                    } else if (attr.aggregatorIp !== undefined) {
                        summary += `: AS ${attr.aggregatorAs}, ${attr.aggregatorIp}`;
                    } else if (attr.originatorId !== undefined) {
                        summary += `: ${attr.originatorId}`;
                    } else if (attr.clusterList) {
                        summary += `: ${attr.clusterList.join(', ')}`;
                    } else if (attr.typeCode === BgpConst.BGP_PATH_ATTR.COMMUNITY) {
                        if (attr.communities) {
                            summary += `: ${attr.communities.map(c => c.display || c.formatted).join(' ')}`;
                        }
                    } else if (attr.typeCode === BgpConst.BGP_PATH_ATTR.EXTENDED_COMMUNITIES) {
                        if (attr.extCommunities) {
                            summary += `: ${attr.extCommunities.map(c => c.formatted).join(' ')}`;
                        }
                    } else if (attr.typeCode === BgpConst.BGP_PATH_ATTR.PMSI_TUNNEL) {
                        if (attr.pmsiTunnel) {
                            summary += `: ${attr.pmsiTunnel.tunnelTypeName}`;
                            if (attr.pmsiTunnel.labelPresent && attr.pmsiTunnel.label) {
                                summary += ` ${attr.pmsiTunnel.label.display}`;
                            }
                        }
                    } else if (attr.typeCode === BgpConst.BGP_PATH_ATTR.TUNNEL_ENCAPSULATION) {
                        if (attr.tunnelEncapsulation) {
                            summary += `: ${attr.tunnelEncapsulation.tlvs.map(tlv => tlv.tunnelTypeName).join(', ')}`;
                        }
                    } else if (attr.typeCode === BgpConst.BGP_PATH_ATTR.BGP_LS) {
                        summary += `: ${attr.bgpLs.map(tlv => `${tlv.typeName}=${tlv.display}`).join(', ')}`;
                    } else if (attr.typeCode === BgpConst.BGP_PATH_ATTR.PREFIX_SID) {
                        if (attr.prefixSid?.formatted) {
                            summary += `: ${attr.prefixSid.formatted}`;
                        }
                    } else if (attr.typeCode === BgpConst.BGP_PATH_ATTR.MED) {
                        summary += `: ${attr.med}`;
                    } else if (attr.typeCode === BgpConst.BGP_PATH_ATTR.MP_REACH_NLRI) {
                        const afiName = getBgpAfiName(attr.mpReach.afi);
                        const safiName = getBgpSafiName(attr.mpReach.safi);
                        summary += `\n    - (${afiName}/${safiName}: ${attr.mpReach.nextHop})`;
                        if (attr.mpReach.nlri && attr.mpReach.nlri.length > 0) {
                            summary += '\n    - Routes:';
                            attr.mpReach.nlri.forEach(route => {
                                summary += `\n${formatBgpSummaryRoute(route, attr.mpReach.afi, attr.mpReach.safi, '      ')}`;
                            });
                        }
                    } else if (attr.typeCode === BgpConst.BGP_PATH_ATTR.MP_UNREACH_NLRI) {
                        const afiName = getBgpAfiName(attr.mpUnreach.afi);
                        const safiName = getBgpSafiName(attr.mpUnreach.safi);
                        summary += `\n    - (${afiName}/${safiName})`;
                        if (attr.mpUnreach.withdrawnRoutes && attr.mpUnreach.withdrawnRoutes.length > 0) {
                            summary += '\n    - Routes:';
                            attr.mpUnreach.withdrawnRoutes.forEach(route => {
                                summary += `\n${formatBgpSummaryRoute(
                                    route,
                                    attr.mpUnreach.afi,
                                    attr.mpUnreach.safi,
                                    '      '
                                )}`;
                            });
                        }
                    } else if (attr.typeCode === BgpConst.BGP_PATH_ATTR.PATH_OTC) {
                        summary += `: ${attr.otc}`;
                    }
                });
            }

            if (parsedPacket.nlri && parsedPacket.nlri.length > 0) {
                summary += '\nRoutes:';
                parsedPacket.nlri.forEach(route => {
                    summary += `\n${formatBgpSummaryRoute(route, null, null, '  ')}`;
                });
            }
            break;

        case BgpConst.BGP_PACKET_TYPE.NOTIFICATION: // NOTIFICATION
            {
                const errorName = getBgpNotificationErrorName(parsedPacket.errorCode, parsedPacket.errorSubcode);
                summary += `\nError: ${errorName}`;
                summary += `\nError Code: ${parsedPacket.errorCode}`;
                summary += `\nError Subcode: ${parsedPacket.errorSubcode}`;
            }
            break;

        case BgpConst.BGP_PACKET_TYPE.KEEPALIVE: // KEEPALIVE
            // No additional information for keepalive
            break;

        case BgpConst.BGP_PACKET_TYPE.ROUTE_REFRESH: // ROUTE-REFRESH
            {
                const afiName = getBgpAfiName(parsedPacket.afi);
                const safiName = getBgpSafiName(parsedPacket.safi);
                summary += `\nAddress Family: ${afiName}`;
                summary += `\nSubsequent Address Family: ${safiName}`;
            }
            break;
    }

    return summary;
}

module.exports = {
    parseBgpPacket,
    getBgpPacketSummary,
    parsePathAttributes
};
