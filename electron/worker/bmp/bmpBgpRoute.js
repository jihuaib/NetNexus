const { formatBgpRoutePrefix, getAddrFamilyType } = require('../../utils/bgp/bgpUtils');
const { BGP_AFI_TYPE: AFI, BGP_SAFI_TYPE: SAFI } = require('../../../shared/bgpAddressFamilies.json');
const BmpConst = require('../../const/bmpConst');
const { DEFAULT_BMP_ROUTE_ATTR } = require('./bmpRouteAttrStore');
const { cloneAttributeValue } = require('./bmpRoutePathAttributes');
const {
    canonicalizeRouteIdentity,
    formatRouteLookupKey,
    normalizeIpPrefix,
    normalizeRouteDistinguisher
} = require('../../utils/bmp/bmpPersistentRouteKey');

const PATH_STATUS_HEX_DIGITS = 8;
const REASON_CODE_HEX_DIGITS = 4;
const DEFAULT_PATH_ID = 0;
const DEFAULT_RD = '0:0';
const EMPTY_ARRAY = Object.freeze([]);
const DEFAULT_PATH_STATUS_INFO = Object.freeze({
    pathStatus: null,
    pathStatusNames: EMPTY_ARRAY,
    pathStatusText: null,
    pathStatusUnknownBits: 0,
    pathStatusReason: null,
    pathStatusReasonName: null,
    pathStatusReasonText: null,
    pathStatusReasons: EMPTY_ARRAY
});
const DEFAULT_ROUTE_TLV_INFO = Object.freeze({
    routeTlvs: EMPTY_ARRAY,
    routeTlvCount: 0
});

class BmpBgpRoute {
    constructor(BmpBgpSession, BmpBgpInstance) {
        this.BmpBgpSession = BmpBgpSession;
        this.BmpBgpInstance = BmpBgpInstance;
        this.attrId = null;
        this._inlineAttr = null;

        // key
        this.pathId = DEFAULT_PATH_ID;
        this.rd = DEFAULT_RD;
        this.rdRaw = null;
        this.ip = null;
        this.mask = null;
        this.afi = null;
        this.safi = null;

        // NLRI and per-route state
        this.labels = null;
        this.routeType = null;
        this.nlriDetail = null;
        this.routeTlvs = [];
        this.parseStatus = BmpBgpRoute.makeParseStatus();

        this._routeState = BmpConst.BMP_ROUTE_STATE.ACTIVE;
        this.ribType = null;
        this.ribEpoch = 0;
        this._staleEpoch = null;
        this.lastSeenAt = null;
        this._staleAt = null;
        this._staleReason = null;
    }

    getRouteAttrOwner() {
        return this.BmpBgpSession || this.BmpBgpInstance || null;
    }

    getEffectiveRouteState() {
        if (this._routeState === BmpConst.BMP_ROUTE_STATE.STALE) {
            return BmpConst.BMP_ROUTE_STATE.STALE;
        }

        if (this.BmpBgpInstance) {
            if (!this.BmpBgpInstance.ribStaleMetadata) {
                return BmpConst.BMP_ROUTE_STATE.ACTIVE;
            }
            return this.ribEpoch === this.BmpBgpInstance.getRibEpoch()
                ? BmpConst.BMP_ROUTE_STATE.ACTIVE
                : BmpConst.BMP_ROUTE_STATE.STALE;
        }

        if (this.BmpBgpSession && this.afi !== null && this.safi !== null) {
            let currentEpoch = null;
            if (this.ribType !== null && this.ribType !== undefined) {
                const epochKey = `${this.afi}|${this.safi}|${this.ribType}`;
                if (this.BmpBgpSession.ribStaleMetadataMap?.has(epochKey)) {
                    currentEpoch = this.BmpBgpSession.getRibEpoch(this.afi, this.safi, this.ribType);
                }
            } else {
                const prefix = `${this.afi}|${this.safi}|`;
                const staleKeys = Array.from(this.BmpBgpSession.ribStaleMetadataMap?.keys?.() || []).filter(key =>
                    key.startsWith(prefix)
                );
                const epochs = Array.from(this.BmpBgpSession.ribEpochMap || [])
                    .filter(([key]) => key.startsWith(prefix))
                    .map(([, epoch]) => epoch);
                const uniqueEpochs = new Set(epochs);
                if (staleKeys.length > 0 && uniqueEpochs.size === 1) {
                    currentEpoch = uniqueEpochs.values().next().value;
                }
            }
            if (currentEpoch !== null && this.ribEpoch !== currentEpoch) {
                return BmpConst.BMP_ROUTE_STATE.STALE;
            }
        }

        return BmpConst.BMP_ROUTE_STATE.ACTIVE;
    }

    get routeState() {
        return this.getEffectiveRouteState();
    }

    set routeState(value) {
        this._routeState =
            value === BmpConst.BMP_ROUTE_STATE.STALE ? BmpConst.BMP_ROUTE_STATE.STALE : BmpConst.BMP_ROUTE_STATE.ACTIVE;
    }

    getScopeStaleMetadata() {
        if (this.BmpBgpInstance) {
            return this.BmpBgpInstance.ribStaleMetadata || null;
        }
        if (this.BmpBgpSession && this.ribType !== null && this.ribType !== undefined) {
            return this.BmpBgpSession.ribStaleMetadataMap?.get(`${this.afi}|${this.safi}|${this.ribType}`);
        }
        return null;
    }

    get staleEpoch() {
        return (
            this._staleEpoch ??
            (this.routeState === BmpConst.BMP_ROUTE_STATE.STALE
                ? (this.getScopeStaleMetadata()?.staleEpoch ?? null)
                : null)
        );
    }

    set staleEpoch(value) {
        this._staleEpoch = value;
    }

    get staleAt() {
        return (
            this._staleAt ||
            (this.routeState === BmpConst.BMP_ROUTE_STATE.STALE ? this.getScopeStaleMetadata()?.staleAt : null) ||
            null
        );
    }

    set staleAt(value) {
        this._staleAt = value;
    }

    get staleReason() {
        return (
            this._staleReason ||
            (this.routeState === BmpConst.BMP_ROUTE_STATE.STALE ? this.getScopeStaleMetadata()?.staleReason : null) ||
            null
        );
    }

    set staleReason(value) {
        this._staleReason = value;
    }

    getEffectiveStaleMetadata() {
        if (this.routeState !== BmpConst.BMP_ROUTE_STATE.STALE) {
            return null;
        }
        if (this._staleAt || this._staleReason || this._staleEpoch !== null) {
            return {
                staleAt: this._staleAt,
                staleReason: this._staleReason,
                staleEpoch: this._staleEpoch
            };
        }
        return this.getScopeStaleMetadata();
    }

    getInlineRouteAttr() {
        if (!this._inlineAttr) return null;
        const attr = { ...DEFAULT_BMP_ROUTE_ATTR, ...this._inlineAttr };
        if (attr.pathAttributes !== undefined) attr.pathAttributes = cloneAttributeValue(attr.pathAttributes);
        return attr;
    }

    getRouteAttr() {
        const owner = this.getRouteAttrOwner();
        return owner?.getRouteAttr?.(this) || this.getInlineRouteAttr() || { ...DEFAULT_BMP_ROUTE_ATTR };
    }

    getImmutableRouteAttr() {
        // Do not bypass an external attribute owner. The parser's transient
        // routes only share the frozen inline object created for this UPDATE.
        if (typeof this.getRouteAttrOwner()?.getRouteAttr === 'function') return null;
        return this._inlineAttr && Object.isFrozen(this._inlineAttr) ? this._inlineAttr : null;
    }

    getRouteAttrEntry() {
        const owner = this.getRouteAttrOwner();
        return owner?.getRouteAttrEntry?.(this) || null;
    }

    makeRouteAttr(overrides = {}) {
        const attr = {
            ...DEFAULT_BMP_ROUTE_ATTR,
            ...this.getRouteAttr(),
            ...overrides
        };
        if (attr.pathAttributes !== undefined) attr.pathAttributes = cloneAttributeValue(attr.pathAttributes);
        return attr;
    }

    assignRouteAttr(attr) {
        const owner = this.getRouteAttrOwner();
        if (owner?.assignRouteAttr) {
            return owner.assignRouteAttr(this, this.makeRouteAttr(attr));
        }

        this._inlineAttr = this.makeRouteAttr(attr);
        this.attrId = null;
        return null;
    }

    assignSharedRouteAttr(attr) {
        if (!attr || !Object.isFrozen(attr)) throw new Error('Shared BMP route attributes must be immutable');
        if (typeof this.getRouteAttrOwner()?.assignRouteAttr === 'function') return this.assignRouteAttr(attr);
        this._inlineAttr = attr;
        this.attrId = null;
        return null;
    }

    releaseRouteAttr() {
        const owner = this.getRouteAttrOwner();
        if (owner?.releaseRouteAttr) {
            owner.releaseRouteAttr(this);
        }
        this.attrId = null;
        this._inlineAttr = null;
    }

    getRouteAttrValue(field) {
        // Internal scalar reads must not clone the full shared path attribute
        // array; public attribute/detail getters still return isolated copies.
        const attr = this.getImmutableRouteAttr() || this.getRouteAttr();
        return attr[field] === undefined ? DEFAULT_BMP_ROUTE_ATTR[field] : attr[field];
    }

    setRouteAttrValue(field, value) {
        this.assignRouteAttr({ [field]: value });
    }

    get origin() {
        return this.getRouteAttrValue('origin');
    }

    set origin(value) {
        this.setRouteAttrValue('origin', value);
    }

    get asPath() {
        return this.getRouteAttrValue('asPath');
    }

    set asPath(value) {
        this.setRouteAttrValue('asPath', value);
    }

    get med() {
        return this.getRouteAttrValue('med');
    }

    set med(value) {
        this.setRouteAttrValue('med', value);
    }

    get localPref() {
        return this.getRouteAttrValue('localPref');
    }

    set localPref(value) {
        this.setRouteAttrValue('localPref', value);
    }

    get communities() {
        return this.getRouteAttrValue('communities');
    }

    set communities(value) {
        this.setRouteAttrValue('communities', value);
    }

    get otc() {
        return this.getRouteAttrValue('otc');
    }

    set otc(value) {
        this.setRouteAttrValue('otc', value);
    }

    get nextHop() {
        return this.getRouteAttrValue('nextHop');
    }

    set nextHop(value) {
        this.setRouteAttrValue('nextHop', value);
    }

    get prefixSid() {
        return this.getRouteAttrValue('prefixSid');
    }

    set prefixSid(value) {
        this.setRouteAttrValue('prefixSid', value);
    }

    static normalizePathId(pathId) {
        if (pathId === null || pathId === undefined || pathId === '') {
            return DEFAULT_PATH_ID;
        }
        const numericPathId = Number(pathId);
        return Number.isInteger(numericPathId) ? numericPathId : DEFAULT_PATH_ID;
    }

    static normalizeRd(rd) {
        if (rd === null || rd === undefined || rd === '') {
            return DEFAULT_RD;
        }
        return String(rd);
    }

    static makeKey(pathId, rd, ip, mask, rdRaw = null) {
        const rdIdentity = rdRaw || BmpBgpRoute.normalizeRd(rd);
        return `${BmpBgpRoute.normalizePathId(pathId)}|${rdIdentity}|${ip}|${mask}`;
    }

    static hasParseIssue(issue) {
        if (Array.isArray(issue)) {
            return issue.some(item => item !== null && item !== undefined && item !== '');
        }
        if (typeof issue === 'number') {
            return issue !== 0;
        }
        return issue !== null && issue !== undefined && issue !== '' && issue !== false;
    }

    static makeParseStatus(valid = true, errors = [], warnings = []) {
        let parseStatus = BmpConst.BMP_ROUTE_PARSE_STATUS.OK;
        if (valid === false || BmpBgpRoute.hasParseIssue(errors)) {
            parseStatus |= BmpConst.BMP_ROUTE_PARSE_STATUS.ERROR;
        }
        if (BmpBgpRoute.hasParseIssue(warnings)) {
            parseStatus |= BmpConst.BMP_ROUTE_PARSE_STATUS.WARNING;
        }
        return parseStatus;
    }

    static parseKey(key) {
        const [pathId, rd, ip, mask] = key.split('|');
        return {
            pathId: BmpBgpRoute.normalizePathId(pathId),
            rd: BmpBgpRoute.normalizeRd(rd),
            ip,
            mask
        };
    }

    static getKnownPathStatusMask() {
        return Object.keys(BmpConst.BMP_PATH_STATUS_NAME || {}).reduce((mask, flag) => {
            return (mask | Number(flag)) >>> 0;
        }, 0);
    }

    static getPathStatusNames(status) {
        if (status === null || status === undefined) {
            return [];
        }

        const numericStatus = Number(status) >>> 0;
        return Object.entries(BmpConst.BMP_PATH_STATUS_NAME || {})
            .filter(([flag]) => (numericStatus & Number(flag)) !== 0)
            .map(([, name]) => name);
    }

    static getPathStatusUnknownBits(status) {
        if (status === null || status === undefined) {
            return 0;
        }

        const numericStatus = Number(status) >>> 0;
        return (numericStatus & (~BmpBgpRoute.getKnownPathStatusMask() >>> 0)) >>> 0;
    }

    static formatPathStatus(status, names = null, unknownBits = null) {
        if (status === null || status === undefined) {
            return null;
        }

        const statusNames = Array.isArray(names) ? names : BmpBgpRoute.getPathStatusNames(status);
        const unrecognizedBits =
            unknownBits === null || unknownBits === undefined
                ? BmpBgpRoute.getPathStatusUnknownBits(status)
                : Number(unknownBits) >>> 0;
        const labels = [...statusNames];
        if (unrecognizedBits !== 0) {
            labels.push(`Unknown(0x${unrecognizedBits.toString(16).padStart(PATH_STATUS_HEX_DIGITS, '0')})`);
        }

        return labels.length > 0 ? labels.join(', ') : 'None';
    }

    getRouteKey() {
        // Some in-memory callers construct a route before assigning its AF.
        if (this.afi === null || this.safi === null) {
            return BmpBgpRoute.makeKey(this.pathId, this.rd, this.ip, this.mask, this.rdRaw);
        }
        if (
            (this.afi === AFI.AFI_IPV4 || this.afi === AFI.AFI_IPV6) &&
            (this.safi === SAFI.SAFI_UNICAST ||
                this.safi === SAFI.SAFI_MULTICAST ||
                this.safi === SAFI.SAFI_LABEL_UNICAST ||
                this.safi === SAFI.SAFI_VPN)
        ) {
            // This API/in-memory path uses the prefix cache, never a hash or
            // JSON. Persistence formats its already canonical identity instead.
            const prefix = normalizeIpPrefix(this.ip, this.mask, this.afi);
            const rdIdentity =
                this.safi === SAFI.SAFI_VPN
                    ? normalizeRouteDistinguisher(this.rdRaw || this.rd)
                    : this.rdRaw || this.rd;
            return BmpBgpRoute.makeKey(this.pathId, rdIdentity, prefix.networkText, prefix.prefixLength);
        }
        return formatRouteLookupKey(canonicalizeRouteIdentity(this), { rd: this.rd, rdRaw: this.rdRaw });
    }

    getAddrFamilyType() {
        if (this.afi && this.safi) {
            return getAddrFamilyType(this.afi, this.safi);
        } else if (this.BmpBgpSession) {
            return getAddrFamilyType(this.BmpBgpSession.afi, this.BmpBgpSession.safi);
        } else if (this.BmpBgpInstance) {
            return getAddrFamilyType(this.BmpBgpInstance.afi, this.BmpBgpInstance.safi);
        }
        return null;
    }

    getPathStatusInfo() {
        return {
            pathStatus: this.pathStatus === undefined ? DEFAULT_PATH_STATUS_INFO.pathStatus : this.pathStatus,
            pathStatusNames:
                this.pathStatusNames === undefined ? DEFAULT_PATH_STATUS_INFO.pathStatusNames : this.pathStatusNames,
            pathStatusText:
                this.pathStatusText === undefined ? DEFAULT_PATH_STATUS_INFO.pathStatusText : this.pathStatusText,
            pathStatusUnknownBits:
                this.pathStatusUnknownBits === undefined
                    ? DEFAULT_PATH_STATUS_INFO.pathStatusUnknownBits
                    : this.pathStatusUnknownBits,
            pathStatusReason:
                this.pathStatusReason === undefined ? DEFAULT_PATH_STATUS_INFO.pathStatusReason : this.pathStatusReason,
            pathStatusReasonName:
                this.pathStatusReasonName === undefined
                    ? DEFAULT_PATH_STATUS_INFO.pathStatusReasonName
                    : this.pathStatusReasonName,
            pathStatusReasonText:
                this.pathStatusReasonText === undefined
                    ? DEFAULT_PATH_STATUS_INFO.pathStatusReasonText
                    : this.pathStatusReasonText,
            pathStatusReasons:
                this.pathStatusReasons === undefined
                    ? DEFAULT_PATH_STATUS_INFO.pathStatusReasons
                    : this.pathStatusReasons
        };
    }

    getRouteTlvInfo() {
        const routeTlvs = Array.isArray(this.routeTlvs) ? this.routeTlvs : DEFAULT_ROUTE_TLV_INFO.routeTlvs;
        return {
            routeTlvs,
            routeTlvCount: routeTlvs.length
        };
    }

    getRouteListInfo() {
        const routeAttr = this.getRouteAttr();
        const pathStatusInfo = this.getPathStatusInfo();
        const routeTlvInfo = this.getRouteTlvInfo();
        const addrFamilyType = this.getAddrFamilyType();
        return {
            routeKey: this.getRouteKey(),
            addrFamilyType,
            displayPrefix: formatBgpRoutePrefix(this, addrFamilyType),
            afi: this.afi,
            safi: this.safi,
            ip: this.ip,
            mask: this.mask,
            rd: this.nlriDetail?.mvpnKey?.rd ?? BmpBgpRoute.normalizeRd(this.rd),
            rdRaw: this.nlriDetail?.mvpnKey?.rdRaw ?? this.rdRaw,
            origin: routeAttr.origin,
            asPath: routeAttr.asPath,
            med: routeAttr.med,
            nextHop: routeAttr.nextHop,
            pathId: BmpBgpRoute.normalizePathId(this.pathId),
            labels: this.labels,
            parseStatus: this.parseStatus || BmpBgpRoute.makeParseStatus(),
            pathStatus: pathStatusInfo.pathStatus,
            pathStatusNames: pathStatusInfo.pathStatusNames,
            pathStatusText: pathStatusInfo.pathStatusText,
            pathStatusUnknownBits: pathStatusInfo.pathStatusUnknownBits,
            pathStatusReason: pathStatusInfo.pathStatusReason,
            pathStatusReasonName: pathStatusInfo.pathStatusReasonName,
            pathStatusReasonText: pathStatusInfo.pathStatusReasonText,
            routeTlvCount: routeTlvInfo.routeTlvCount,
            routeState: this.routeState
        };
    }

    getRouteInfo() {
        const routeAttr = this.getRouteAttr();
        const attrEntry = this.getRouteAttrEntry();
        const pathStatusInfo = this.getPathStatusInfo();
        const routeTlvInfo = this.getRouteTlvInfo();
        const staleMetadata = this.getEffectiveStaleMetadata();
        const routeInfo = {
            routeKey: this.getRouteKey(),
            addrFamilyType: this.getAddrFamilyType(),
            afi: this.afi,
            safi: this.safi,
            ip: this.ip,
            mask: this.mask,
            rd: BmpBgpRoute.normalizeRd(this.rd),
            rdRaw: this.rdRaw,
            origin: routeAttr.origin,
            asPath: routeAttr.asPath,
            med: routeAttr.med,
            nextHop: routeAttr.nextHop,
            localPref: routeAttr.localPref,
            communities: routeAttr.communities,
            otc: routeAttr.otc,
            prefixSid: routeAttr.prefixSid,
            attrId: this.attrId || '',
            attrRefCount: attrEntry?.refCount || 0,
            pathId: BmpBgpRoute.normalizePathId(this.pathId),
            labels: this.labels,
            routeType: this.routeType,
            rawNlri: this.nlriDetail?.rawNlri || null,
            nlriDetail: this.nlriDetail,
            parseStatus: this.parseStatus || BmpBgpRoute.makeParseStatus(),
            pathStatus: pathStatusInfo.pathStatus,
            pathStatusNames: pathStatusInfo.pathStatusNames,
            pathStatusText: pathStatusInfo.pathStatusText,
            pathStatusUnknownBits: pathStatusInfo.pathStatusUnknownBits,
            pathStatusReason: pathStatusInfo.pathStatusReason,
            pathStatusReasonName: pathStatusInfo.pathStatusReasonName,
            pathStatusReasonText: pathStatusInfo.pathStatusReasonText,
            pathStatusReasons: pathStatusInfo.pathStatusReasons,
            routeTlvs: routeTlvInfo.routeTlvs,
            routeTlvCount: routeTlvInfo.routeTlvCount,
            routeState: this.routeState,
            ribEpoch: this.ribEpoch,
            staleEpoch: staleMetadata?.staleEpoch ?? this.staleEpoch,
            lastSeenAt: this.lastSeenAt,
            staleAt: staleMetadata?.staleAt || this.staleAt,
            staleReason: staleMetadata?.staleReason || this.staleReason
        };
        if (routeAttr.as4Path !== undefined) {
            routeInfo.wireAsPath = routeAttr.wireAsPath;
            routeInfo.as4Path = routeAttr.as4Path;
        }
        if (routeAttr.pathAttributes !== undefined) routeInfo.pathAttributes = routeAttr.pathAttributes;
        return routeInfo;
    }

    markActive(ribEpoch = 0) {
        this._routeState = BmpConst.BMP_ROUTE_STATE.ACTIVE;
        this.ribEpoch = ribEpoch;
        this.lastSeenAt = new Date().toISOString();
        this.staleAt = null;
        this.staleReason = null;
        this.staleEpoch = null;
    }

    markStale(reason, staleEpoch = null) {
        this._routeState = BmpConst.BMP_ROUTE_STATE.STALE;
        this.staleReason = reason;
        this.staleEpoch = staleEpoch;
        this.staleAt = new Date().toISOString();
    }

    clearPathStatus() {
        delete this.pathStatus;
        delete this.pathStatusNames;
        delete this.pathStatusText;
        delete this.pathStatusUnknownBits;
        delete this.pathStatusReason;
        delete this.pathStatusReasonName;
        delete this.pathStatusReasonText;
        delete this.pathStatusReasons;
    }

    setPathStatusMarkings(markings) {
        this.clearPathStatus();
        if (!Array.isArray(markings) || markings.length === 0) {
            return;
        }

        const normalizedMarkings = markings
            .filter(marking => marking && marking.pathStatus !== null && marking.pathStatus !== undefined)
            .map(marking => {
                const pathStatus = Number(marking.pathStatus) >>> 0;
                const statusNames = BmpBgpRoute.getPathStatusNames(pathStatus);
                const statusUnknownBits = BmpBgpRoute.getPathStatusUnknownBits(pathStatus);
                const reasonCode =
                    marking.reasonCode === null || marking.reasonCode === undefined ? null : Number(marking.reasonCode);
                const reasonName =
                    reasonCode === null ? null : BmpConst.BMP_PATH_STATUS_REASON_NAME?.[reasonCode] || null;
                const reasonText =
                    reasonCode === null
                        ? null
                        : reasonName || `Unknown(0x${reasonCode.toString(16).padStart(REASON_CODE_HEX_DIGITS, '0')})`;

                return {
                    type: marking.type,
                    enterprise: marking.enterprise,
                    enterpriseNumber: marking.enterpriseNumber,
                    rawIndex: marking.rawIndex,
                    index: marking.index,
                    group: marking.group,
                    pathStatus,
                    pathStatusNames: statusNames,
                    pathStatusText: BmpBgpRoute.formatPathStatus(pathStatus, statusNames, statusUnknownBits),
                    pathStatusUnknownBits: statusUnknownBits,
                    reasonCode,
                    reasonName,
                    reasonText
                };
            });

        if (normalizedMarkings.length === 0) {
            return;
        }

        const pathStatus = normalizedMarkings.reduce((status, marking) => {
            return (status | marking.pathStatus) >>> 0;
        }, 0);
        const pathStatusNames = BmpBgpRoute.getPathStatusNames(pathStatus);
        const pathStatusUnknownBits = BmpBgpRoute.getPathStatusUnknownBits(pathStatus);
        const reasons = normalizedMarkings
            .filter(marking => marking.reasonCode !== null)
            .map(marking => ({
                reasonCode: marking.reasonCode,
                reasonName: marking.reasonName,
                reasonText: marking.reasonText
            }));
        const reasonTexts = Array.from(new Set(reasons.map(reason => reason.reasonText).filter(Boolean)));

        this.pathStatus = pathStatus;
        this.pathStatusNames = pathStatusNames;
        this.pathStatusText = BmpBgpRoute.formatPathStatus(pathStatus, pathStatusNames, pathStatusUnknownBits);
        this.pathStatusUnknownBits = pathStatusUnknownBits;
        this.pathStatusReason = reasons.length > 0 ? reasons[0].reasonCode : null;
        this.pathStatusReasonName = reasons.length > 0 ? reasons[0].reasonName : null;
        this.pathStatusReasonText = reasonTexts.length > 0 ? reasonTexts.join(', ') : null;
        this.pathStatusReasons = reasons;
    }

    setRouteTlvs(routeTlvs) {
        this.routeTlvs = Array.isArray(routeTlvs) ? routeTlvs : [];
    }

    clearAttributes() {
        this.releaseRouteAttr();
        this.labels = null;
        this.routeType = null;
        delete this.rawNlri;
        this.nlriDetail = null;
        this.routeTlvs = [];
        this.parseStatus = BmpBgpRoute.makeParseStatus();
        this.clearPathStatus();
    }
}

BmpBgpRoute.PARSE_STATUS = BmpConst.BMP_ROUTE_PARSE_STATUS;

module.exports = BmpBgpRoute;
