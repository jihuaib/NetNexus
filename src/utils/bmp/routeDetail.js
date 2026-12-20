import ipaddr from 'ipaddr.js';
import addressFamilies from '../../../shared/bgpAddressFamilies.json';
import pathAttributes from '../../../shared/bgpPathAttributes.json';
import linkState from '../../../shared/bgpLinkState.json';
import routeTypes from '../../../shared/bgpRouteTypes.json';
import FLOW from '../../../shared/bgpFlowComponents.json';
import asPath from '../../../shared/bgpAsPath';
import {
    BGP_ADDR_FAMILY as AF,
    ADDRESS_FAMILY_NAME,
    getAddrFamilyType,
    isSrPolicyFamily,
    isUnreachabilityFamily,
    formatUnreachabilityReason
} from '../../const/bgpConst';
import { formatBgpRoutePrefix } from '../bgp/routePrefix';
import communityParser from '../../../shared/bgpCommunityParser';
import mvpnKey from '../../../shared/bgpMvpnKey';

const { BGP_AFI_TYPE, BGP_SAFI_TYPE } = addressFamilies;
const { ATTRIBUTE: ATTR, FLAGS, AS_TRANS } = pathAttributes;
const { BGP_AS_PATH_TYPE: AS_PATH } = asPath;
const { EVPN, MVPN } = routeTypes;
const { TLV, NLRI } = linkState;
const PMSI_INGRESS_REPLICATION = 6;
const IPV4_BYTES = 4;
const IPV6_BYTES = 16;
const UINT32_MAX = 0xffffffff;
const UINT32_BYTES = 4;
const COMMUNITY_COMPONENT_BASE = 65536;
const LARGE_COMMUNITY_WORDS = 3;
const LARGE_COMMUNITY_BYTES = UINT32_BYTES * LARGE_COMMUNITY_WORDS;
const MS_PER_SECOND = 1000;
const US_PER_MS = 1000;
const { parseStandardCommunity, parseExtendedCommunity } = communityParser;

const FIELD_LABELS = {
    origin: 'Origin',
    asPath: 'AS Path',
    wireAsPath: '报文 AS Path',
    as4Path: 'AS4 Path',
    med: 'MED',
    localPref: 'Local Preference',
    nextHop: '下一跳',
    communities: '标准 Community',
    largeCommunities: 'Large Community',
    extendedCommunities: 'Extended Community',
    otc: 'OTC',
    prefixSid: 'Prefix SID',
    pathAttributes: '报文路径属性',
    unknownAttributes: '未知属性',
    attrId: '属性标识',
    attrRefCount: '属性引用数',
    addrFamilyType: '地址族',
    addressFamily: '地址族',
    afi: 'AFI',
    safi: 'SAFI',
    ip: '前缀 / 地址',
    prefix: '前缀',
    mask: '掩码长度',
    prefixLength: '前缀长度',
    rd: 'RD',
    rdRaw: '原始 RD',
    pathId: 'Path ID',
    labels: 'MPLS 标签',
    routeType: '路由类型',
    rawNlri: '原始 NLRI',
    nlriDetail: 'NLRI 明细',
    routeTlvs: '路由 TLV',
    routeTlvCount: 'TLV 数量',
    parseStatus: '解析状态',
    pathStatus: 'Path Marking 状态值',
    pathStatusNames: 'Path Marking 状态',
    pathStatusText: 'Path Marking 状态说明',
    pathStatusUnknownBits: '未知 Path Marking 位',
    pathStatusReason: 'Path Marking 原因值',
    pathStatusReasonName: 'Path Marking 原因',
    pathStatusReasonText: 'Path Marking 原因说明',
    pathStatusReasons: 'Path Marking 原因明细',
    routeState: '路由状态',
    scopeKind: 'Scope 类型',
    ribType: 'RIB 视图',
    scopeState: 'Scope 状态',
    ribEpoch: '路由 Epoch',
    currentEpoch: '当前 Epoch',
    eorEpoch: 'EOR Epoch',
    cleanupPendingEpoch: '待清理 Epoch',
    staleEpoch: '过期 Epoch',
    staleReason: '过期原因',
    scopeStaleReason: 'Scope 过期原因',
    staleAt: '过期时间',
    refreshStartedAt: '刷新开始时间',
    firstSeenAt: '首次观测时间',
    lastSeenAt: '最后观测时间',
    sourceTimestampMs: '设备上报时间',
    routeKey: '路由键',
    canonicalRouteKey: '规范路由键',
    persistentRouteId: '路由标识',
    persistentScopeId: 'Scope 标识',
    persistentSourceId: '数据源标识',
    persistentConnectionId: '连接标识',
    ownerKey: '所属对象标识',
    peer: 'Peer / 实例',
    source: 'BMP 数据源',
    client: 'BMP Client',
    session: 'BGP 会话',
    instance: 'Loc-RIB 实例',
    flags: 'Flags',
    typeCode: '属性类型码',
    type: '类型',
    length: '长度',
    rawValueHex: '原始属性值（十六进制）',
    rawValueIncludesNlri: '原始值是否包含 NLRI',
    rawValueHexDescription: '原始属性值说明',
    headerLength: '属性头长度',
    nlriOmitted: 'NLRI 是否单独展示',
    errors: '错误',
    warnings: '告警',
    valid: '有效',
    value: '属性值'
};

const ATTRIBUTE_NAMES = {
    [ATTR.ORIGIN]: 'ORIGIN',
    [ATTR.AS_PATH]: 'AS_PATH',
    [ATTR.NEXT_HOP]: 'NEXT_HOP',
    [ATTR.MED]: 'MULTI_EXIT_DISC',
    [ATTR.LOCAL_PREF]: 'LOCAL_PREF',
    [ATTR.ATOMIC_AGGREGATE]: 'ATOMIC_AGGREGATE',
    [ATTR.AGGREGATOR]: 'AGGREGATOR',
    [ATTR.COMMUNITY]: 'COMMUNITIES',
    [ATTR.ORIGINATOR_ID]: 'ORIGINATOR_ID',
    [ATTR.CLUSTER_LIST]: 'CLUSTER_LIST',
    [ATTR.MP_REACH_NLRI]: 'MP_REACH_NLRI',
    [ATTR.MP_UNREACH_NLRI]: 'MP_UNREACH_NLRI',
    [ATTR.EXTENDED_COMMUNITIES]: 'EXTENDED_COMMUNITIES',
    [ATTR.AS4_PATH]: 'AS4_PATH',
    [ATTR.AS4_AGGREGATOR]: 'AS4_AGGREGATOR',
    [ATTR.PMSI_TUNNEL]: 'PMSI_TUNNEL',
    [ATTR.TUNNEL_ENCAPSULATION]: 'TUNNEL_ENCAPSULATION',
    [ATTR.IPV6_EXTENDED_COMMUNITIES]: 'IPV6_EXTENDED_COMMUNITIES',
    [ATTR.BGP_LS]: 'BGP_LS',
    [ATTR.LARGE_COMMUNITIES]: 'LARGE_COMMUNITIES',
    [ATTR.PATH_OTC]: 'OTC',
    [ATTR.PREFIX_SID]: 'PREFIX_SID'
};

const ATTRIBUTE_KEYS = new Set([
    'origin',
    'asPath',
    'wireAsPath',
    'as4Path',
    'asPathSegments',
    'med',
    'localPref',
    'communities',
    'largeCommunities',
    'extendedCommunities',
    'otc',
    'nextHop',
    'prefixSid',
    'atomicAggregate',
    'aggregator',
    'as4Aggregator',
    'originatorId',
    'clusterList',
    'mpReachNlri',
    'mpUnreachNlri',
    'mpReach',
    'mpUnreach',
    'pmsiTunnel',
    'tunnelEncapsulation',
    'rd',
    'rdRaw',
    'pathId',
    'labels',
    'label',
    'label2',
    'vni',
    'vni2',
    'gatewayIp',
    'nlriEncoding',
    'mpNextHop',
    'encapsulation',
    'encapsulationType',
    'srv6Services',
    'compatibilityField',
    'maximumResponseTime'
]);
const NLRI_KEYS = new Set([
    'addrFamilyType',
    'addressFamily',
    'afi',
    'safi',
    'ip',
    'prefix',
    'mask',
    'prefixLength',
    'routeType',
    'rawNlri',
    'nlriDetail'
]);
const LIFECYCLE_KEYS = new Set([
    'attrId',
    'attrRefCount',
    'routeState',
    'scopeKind',
    'ribType',
    'scopeState',
    'ribEpoch',
    'currentEpoch',
    'eorEpoch',
    'cleanupPendingEpoch',
    'staleEpoch',
    'staleReason',
    'scopeStaleReason',
    'staleAt',
    'refreshStartedAt',
    'firstSeenAt',
    'lastSeenAt',
    'sourceTimestampMs',
    'routeKey',
    'canonicalRouteKey',
    'persistentRouteId',
    'persistentScopeId',
    'persistentSourceId',
    'persistentConnectionId',
    'ownerKey'
]);

export const getRouteDetailRecord = value =>
    value?.route && typeof value.route === 'object' && !Array.isArray(value.route) ? value.route : value || {};

export const formatRouteDetailPrefix = formatBgpRoutePrefix;

export const formatRouteDetailTimestamp = value => {
    if (value === null || value === undefined || value === '') return '-';
    const numeric = Number(value);
    const date = new Date(Number.isFinite(numeric) ? numeric : value);
    return Number.isNaN(date.getTime()) ? String(value) : date.toLocaleString('zh-CN', { hour12: false });
};

export const formatRouteDetailValue = value => {
    if (value === null) return 'null';
    if (value === undefined) return '-';
    if (value === '') return '空字符串';
    if (typeof value === 'boolean') return value ? 'true（是）' : 'false（否）';
    if (Array.isArray(value)) return value.length ? value.map(formatRouteDetailValue).join(', ') : '空数组';
    if (typeof value === 'object') {
        const count = Object.keys(value).length;
        return count ? `对象（${count} 个字段）` : '空对象';
    }
    return String(value);
};

export function flattenRouteDetailFields(value, prefix = '', group = '') {
    const rows = [];
    const ancestors = new Set();
    const visit = (entry, field) => {
        const leaf = field
            .split('.')
            .pop()
            .replace(/\[\d+\]$/u, '');
        const append = (type, text) =>
            rows.push({ key: field, field, group, label: FIELD_LABELS[leaf] || leaf || '值', type, value: text });
        if (entry && typeof entry === 'object') {
            if (ancestors.has(entry)) {
                append('循环引用', '循环引用');
                return;
            }
            const bytes =
                entry.type === 'Buffer' && Array.isArray(entry.data)
                    ? entry.data
                    : ArrayBuffer.isView(entry)
                      ? Array.from(new Uint8Array(entry.buffer, entry.byteOffset, entry.byteLength))
                      : null;
            if (bytes) {
                append('二进制', bytes.map(byte => Number(byte).toString(16).padStart(2, '0')).join(' '));
                return;
            }
            const entries = Array.isArray(entry)
                ? entry.map((item, index) => [`[${index}]`, item])
                : Object.entries(entry);
            if (entries.length === 0) {
                append(Array.isArray(entry) ? '数组' : '对象', formatRouteDetailValue(entry));
                return;
            }
            ancestors.add(entry);
            entries.forEach(([key, item]) =>
                visit(item, field ? `${field}${key.startsWith('[') ? '' : '.'}${key}` : key)
            );
            ancestors.delete(entry);
            return;
        }
        const type = entry === null ? 'null' : typeof entry;
        let text = /(?:At|TimestampMs)$/u.test(leaf)
            ? formatRouteDetailTimestamp(entry)
            : formatRouteDetailValue(entry);
        if (field.startsWith('pathAttributes[') && leaf === 'flags' && Number.isInteger(entry)) {
            const names = [
                [FLAGS.OPTIONAL, '可选'],
                [FLAGS.TRANSITIVE, '可传递'],
                [FLAGS.PARTIAL, '部分'],
                [FLAGS.EXTENDED_LENGTH, '扩展长度']
            ]
                .filter(([bit]) => (entry & bit) !== 0)
                .map(([, name]) => name);
            text = `${entry} · 0x${entry.toString(16).padStart(2, '0')} · ${names.join(', ') || '无标志'}`;
        }
        append(type, text);
    };
    visit(value, prefix);
    return rows;
}

export function buildRouteDetailModel(value) {
    const route = getRouteDetailRecord(value);
    const model = {
        route,
        attributes: [],
        nlri: [],
        tlvs: [],
        diagnostics: [],
        lifecycle: [],
        source: [],
        additional: []
    };
    const nlriType = Number(route.nlriDetail?.routeType ?? route.routeType);
    const isRouteAttribute = key =>
        ATTRIBUTE_KEYS.has(key) ||
        (routeFamily(route) === AF.L2VPN_EVPN &&
            ((key === 'esi' && [EVPN.MAC_IP, EVPN.IP_PREFIX].includes(nlriType)) ||
                (key === 'flags' &&
                    [EVPN.SELECTIVE_MULTICAST, EVPN.MEMBERSHIP_REPORT, EVPN.LEAVE_SYNC].includes(nlriType)) ||
                (key === 'reserved' && nlriType === EVPN.LEAVE_SYNC)));
    for (const [key, entry] of Object.entries(route)) {
        if (key === 'nlriDetail' && entry && typeof entry === 'object') {
            for (const [field, data] of Object.entries(entry)) {
                const rows = flattenRouteDetailFields(data, `nlriDetail.${field}`, FIELD_LABELS[field] || field);
                for (const row of rows) {
                    const category =
                        isRouteAttribute(field) || /\.rd(?:Raw)?$/u.test(row.field) ? 'attributes' : 'nlri';
                    model[category].push(row);
                }
            }
            continue;
        }
        if (key === 'pathAttributes' && Array.isArray(entry)) {
            entry.forEach((attribute, index) => {
                const code = attribute?.typeCode ?? attribute?.type;
                const name = ATTRIBUTE_NAMES[code] || `未知属性 (${code ?? '?'})`;
                model.attributes.push(...flattenRouteDetailFields(attribute, `pathAttributes[${index}]`, name));
            });
            if (entry.length === 0) model.attributes.push(...flattenRouteDetailFields(entry, key, FIELD_LABELS[key]));
            continue;
        }
        const category =
            isRouteAttribute(key) || /attribute|communit/iu.test(key)
                ? 'attributes'
                : NLRI_KEYS.has(key)
                  ? 'nlri'
                  : key === 'routeTlvs' || key === 'routeTlvCount'
                    ? 'tlvs'
                    : /^(?:parse|pathStatus|_parse)/u.test(key)
                      ? 'diagnostics'
                      : LIFECYCLE_KEYS.has(key)
                        ? 'lifecycle'
                        : ['source', 'peer', 'client', 'session', 'instance'].includes(key)
                          ? 'source'
                          : 'additional';
        model[category].push(...flattenRouteDetailFields(entry, key, FIELD_LABELS[key] || key));
    }
    if (value !== route && value && typeof value === 'object') {
        for (const [key, entry] of Object.entries(value)) {
            if (key === 'route') continue;
            const category = ['client', 'session', 'instance'].includes(key) ? 'source' : 'additional';
            model[category].push(...flattenRouteDetailFields(entry, `context.${key}`, FIELD_LABELS[key] || key));
        }
    }
    return model;
}

const READABLE_ATTRIBUTE_NAMES = {
    [ATTR.ORIGIN]: '路由来源',
    [ATTR.AS_PATH]: 'AS 路径',
    [ATTR.NEXT_HOP]: '下一跳',
    [ATTR.MED]: '出口优先级（MED）',
    [ATTR.LOCAL_PREF]: '本地优先级',
    [ATTR.ATOMIC_AGGREGATE]: '路由聚合提示',
    [ATTR.AGGREGATOR]: '聚合信息',
    [ATTR.COMMUNITY]: '标准 Community',
    [ATTR.ORIGINATOR_ID]: '路由发起者',
    [ATTR.CLUSTER_LIST]: '路由反射路径',
    [ATTR.MP_REACH_NLRI]: '多协议可达路由',
    [ATTR.MP_UNREACH_NLRI]: '多协议路由撤销',
    [ATTR.EXTENDED_COMMUNITIES]: '扩展 Community',
    [ATTR.AS4_PATH]: 'AS4 路径',
    [ATTR.AS4_AGGREGATOR]: '四字节 AS 聚合信息',
    [ATTR.PMSI_TUNNEL]: '组播隧道（PMSI）',
    [ATTR.TUNNEL_ENCAPSULATION]: '隧道封装',
    [ATTR.IPV6_EXTENDED_COMMUNITIES]: 'IPv6 扩展 Community',
    [ATTR.BGP_LS]: '链路状态属性（BGP-LS）',
    [ATTR.LARGE_COMMUNITIES]: 'Large Community',
    [ATTR.PATH_OTC]: '仅向客户传播（OTC）',
    [ATTR.PREFIX_SID]: '分段路由（Prefix SID）'
};
const BUSINESS_LABELS = {
    ...FIELD_LABELS,
    esi: '以太网段标识（ESI）',
    ethernetTagId: '以太网标签',
    macAddress: 'MAC 地址',
    ipAddress: 'IP 地址',
    ipPrefix: 'IP 前缀',
    gatewayIp: '网关 IP',
    leafRouteKey: 'Leaf Route Key',
    sourceAs: '源 AS',
    sourceIp: '源地址',
    groupIp: '组播组地址',
    distinguisher: 'Distinguisher',
    color: 'Color',
    endpoint: 'Endpoint',
    originatingRouterIp: '发起路由器',
    originatorRouterIp: '发起路由器',
    sourceAddress: '组播源',
    groupAddress: '组播组',
    maximumResponseTime: '最大响应时间',
    regionId: '区域标识',
    routeKeyPrefix: '关联的组播路由',
    routeKeyRouteTypeName: '关联路由类型',
    routeKeyRoute: '关联路由',
    protocol: 'IGP 协议',
    identifier: '拓扑标识',
    dqpn: '目标队列号（DQPN）',
    dqpnBits: '队列号位数',
    encapsulation: '封装方式',
    tunnelTypeName: '隧道类型',
    tunnelIdentifier: '隧道端点',
    label: '标签',
    vni: 'VXLAN 网络标识（VNI）',
    sid: 'SID 地址',
    endpointBehaviorName: '端点行为',
    srv6Services: 'SRv6 服务',
    sidStructure: 'SID 结构',
    locatorBlockLength: '定位器块位数',
    locatorNodeLength: '节点位数',
    functionLength: '功能位数',
    argumentLength: '参数位数',
    transpositionLength: '转置位数',
    transpositionOffset: '转置位置',
    serviceType: '服务类型',
    sequenceNumber: '上报序号',
    statusNames: '设备标记的状态',
    reasonName: '设备标记的原因',
    indexes: '关联路由序号',
    appliedNlriIndex: '适用路由序号',
    enterpriseNumber: '企业编号',
    addPaths: '多路径能力',
    afiName: '地址类型',
    safiName: '路由类型',
    sendReceiveName: '发送 / 接收',
    sysName: '设备名称',
    sysDesc: '设备描述',
    remoteIp: '设备地址',
    remotePort: '设备端口',
    localIp: '采集地址',
    localPort: '采集端口',
    as: '自治系统',
    vrf: 'VRF',
    display: '标签含义',
    routeTypeName: '路由类型',
    bgpSummary: 'BGP 消息摘要',
    bgpHeader: 'BGP 消息',
    typeName: '消息类型'
};
const HIDDEN_BUSINESS_FIELDS = new Set([
    'flags',
    'typeCode',
    'type',
    'subType',
    'code',
    'length',
    'headerLength',
    'nlriLength',
    'nlriBits',
    'valid',
    'errors',
    'warnings',
    'error',
    'position',
    'offset',
    'nlriOmitted',
    'source',
    'rawType',
    'rawIndex',
    'index',
    'group',
    'enterprise',
    'raw24',
    'exp',
    'bottom',
    'isMpls',
    'isVni',
    'labelPresent',
    'interpretation',
    'labelType',
    'mplsLabel',
    'ipLength',
    'macLength',
    'sourceLength',
    'groupLength',
    'originatorLength',
    'protocolId',
    'tunnelType',
    'endpointBehavior',
    'afi',
    'safi',
    'sendReceive',
    'bodyLength',
    'encapsulationType',
    'tunnelTypes'
]);
const FLOW_COMPONENT_LABELS = {
    [FLOW.DST_PREFIX]: '目标地址',
    [FLOW.SRC_PREFIX]: '源地址',
    [FLOW.IP_PROTOCOL]: 'IP 协议',
    [FLOW.PORT]: '任一端口',
    [FLOW.DST_PORT]: '目标端口',
    [FLOW.SRC_PORT]: '源端口',
    [FLOW.ICMP_TYPE]: 'ICMP 类型',
    [FLOW.ICMP_CODE]: 'ICMP 代码',
    [FLOW.TCP_FLAGS]: 'TCP 标志',
    [FLOW.PACKET_LENGTH]: '报文长度',
    [FLOW.DSCP]: 'DSCP',
    [FLOW.FRAGMENT]: '分片条件',
    [FLOW.FLOW_LABEL]: 'IPv6 流标签'
};
const LS_DESCRIPTOR_LABELS = {
    [TLV.LOCAL_NODE]: '本地节点',
    [TLV.REMOTE_NODE]: '远端节点',
    [TLV.LINK_IDS]: '本地 / 远端链路标识',
    [TLV.IPV4_INTERFACE]: '本地 IPv4 接口',
    [TLV.IPV4_NEIGHBOR]: '邻居 IPv4 地址',
    [TLV.IPV6_INTERFACE]: '本地 IPv6 接口',
    [TLV.IPV6_NEIGHBOR]: '邻居 IPv6 地址',
    [TLV.MULTI_TOPOLOGY]: '多拓扑标识',
    [TLV.OSPF_ROUTE_TYPE]: 'OSPF 路由类型',
    [TLV.IP_REACHABILITY]: '可达前缀',
    [TLV.AUTONOMOUS_SYSTEM]: '自治系统',
    [TLV.BGP_LS_ID]: 'BGP-LS 标识',
    [TLV.OSPF_AREA_ID]: 'OSPF 区域',
    [TLV.IGP_ROUTER_ID]: 'IGP 路由器标识'
};
const ORIGIN_LABELS = {
    0: 'IGP（本 AS 内部起源）',
    1: 'EGP（通过 EGP 协议学习）',
    2: 'INCOMPLETE（其他方式学习）',
    IGP: 'IGP（本 AS 内部起源）',
    EGP: 'EGP（通过 EGP 协议学习）',
    INCOMPLETE: 'INCOMPLETE（其他方式学习）'
};
// RFC 6514 MCAST-VPN route types; route bodies can remain opaque in old DTOs.
const MVPN_ROUTE_NAMES = {
    [MVPN.INTRA_AS_I_PMSI_AD]: 'AS 内组播自动发现（I-PMSI）',
    [MVPN.INTER_AS_I_PMSI_AD]: '跨 AS 组播自动发现（I-PMSI）',
    [MVPN.S_PMSI_AD]: '选择性组播自动发现（S-PMSI）',
    [MVPN.LEAF_AD]: '叶节点自动发现',
    [MVPN.SOURCE_ACTIVE_AD]: '活跃组播源通告',
    [MVPN.SHARED_TREE_JOIN]: '共享组播树加入',
    [MVPN.SOURCE_TREE_JOIN]: '源组播树加入'
};
const hasReadableValue = value => value !== undefined && value !== null && value !== '';
const readableScalar = value => (typeof value === 'boolean' ? (value ? '是' : '否') : String(value));
const card = (key, title, description = '') => ({ key, title, description, items: [], tags: [] });
const addItem = (group, label, value, kind = 'text') => {
    if (!hasReadableValue(value) || (Array.isArray(value) && value.length === 0)) return;
    group.items.push({
        key: `${group.key}-${group.items.length}`,
        label,
        value: Array.isArray(value) ? value.map(readableScalar) : readableScalar(value),
        kind: Array.isArray(value) ? 'list' : kind === 'list' ? 'text' : kind
    });
};
const friendlyLabel = key => BUSINESS_LABELS[key] || key.replace(/([a-z])([A-Z])/gu, '$1 $2').replace(/_/gu, ' ');
const isBinaryValue = value =>
    value &&
    typeof value === 'object' &&
    (ArrayBuffer.isView(value) || (value.type === 'Buffer' && Array.isArray(value.data)));

function appendBusinessFields(group, value, excluded = new Set(), parent = '', ancestors = new Set()) {
    if (!value || typeof value !== 'object' || isBinaryValue(value) || ancestors.has(value)) return;
    ancestors.add(value);
    for (const [key, entry] of Object.entries(value)) {
        if (
            excluded.has(key) ||
            HIDDEN_BUSINESS_FIELDS.has(key) ||
            /(?:^raw|Raw$|Hex$|^reserved|^parse|RefCount$|Epoch$)/u.test(key)
        )
            continue;
        const label = parent ? `${parent} · ${friendlyLabel(key)}` : friendlyLabel(key);
        if (Array.isArray(entry)) {
            if (entry.every(item => item === null || typeof item !== 'object'))
                addItem(group, label, entry.filter(hasReadableValue));
            else
                entry.forEach((item, index) =>
                    appendBusinessFields(
                        group,
                        item,
                        new Set(),
                        entry.length > 1 ? `${label} ${index + 1}` : label,
                        ancestors
                    )
                );
        } else if (entry && typeof entry === 'object') {
            appendBusinessFields(group, entry, new Set(), label, ancestors);
        } else {
            addItem(group, label, entry);
        }
    }
    ancestors.delete(value);
}

function hexBytes(value) {
    if (typeof value !== 'string' || value.length % 2 !== 0 || !/^[0-9a-f]*$/iu.test(value)) return null;
    return Array.from({ length: value.length / 2 }, (_, index) => parseInt(value.slice(index * 2, index * 2 + 2), 16));
}

function unsignedBytes(bytes, start, length) {
    if (!bytes || start + length > bytes.length) return null;
    let result = 0;
    for (let index = start; index < start + length; index += 1) result = result * 256 + bytes[index];
    return result;
}

export function formatReadableNextHop(value) {
    if (!hasReadableValue(value)) return '';
    return String(value).replace(/[^\s,]+/gu, token => {
        try {
            const address = ipaddr.parse(token);
            return address.kind() === 'ipv6' && address.isIPv4MappedAddress()
                ? `::ffff:${address.toIPv4Address().toString()}`
                : token;
        } catch (_error) {
            return token;
        }
    });
}

export function formatReadableAsPath(segments) {
    if (!Array.isArray(segments)) {
        if (segments === null || segments === undefined) return '未上报';
        const tokens = String(segments).match(/\{[^}]*\}|\([^)]*\)|\[[^\]]*\]|[^\s]+/gu) || [];
        return tokens.length
            ? tokens
                  .map(token => {
                      if (/^[{([]/u.test(token)) {
                          const values = token
                              .slice(1, -1)
                              .split(/[,\s]+/u)
                              .filter(Boolean);
                          return `${token[0]}${values.join(token[0] === '(' ? ' → ' : ', ')}${token.slice(-1)}`;
                      }
                      return token;
                  })
                  .join(' → ')
            : '空 AS 路径';
    }
    if (!segments.length) return '空 AS 路径';
    return segments
        .filter(segment => segment && typeof segment === 'object')
        .map(segment => {
            const values = (Array.isArray(segment.asNumbers) ? segment.asNumbers : []).map(readableScalar);
            switch (Number(segment.type)) {
                case AS_PATH.AS_SET:
                    return `{${values.join(', ')}}`;
                case AS_PATH.AS_SEQUENCE:
                    return values.join(' → ');
                case AS_PATH.AS_CONFED_SEQUENCE:
                    return `(${values.join(' → ')})`;
                case AS_PATH.AS_CONFED_SET:
                    return `[${values.join(', ')}]`;
                default:
                    return values.join(', ');
            }
        })
        .join(' → ');
}

function communityText(entry) {
    if (entry === null || entry === undefined) return '';
    const raw = typeof entry === 'object' ? (entry.formatted ?? entry.value) : entry;
    if (!hasReadableValue(raw) || !['number', 'string'].includes(typeof raw)) return '';
    if (typeof raw === 'number' && (!Number.isInteger(raw) || raw < 0 || raw > UINT32_MAX)) return '';
    try {
        const community = parseStandardCommunity(raw);
        return community.name ? `${community.display}（${community.description}）` : community.formatted;
    } catch (_error) {
        return typeof raw === 'number'
            ? `${Math.floor(raw / COMMUNITY_COMPONENT_BASE)}:${raw % COMMUNITY_COMPONENT_BASE}`
            : String(raw);
    }
}

function ipv4Words(raw, single = false) {
    const bytes = hexBytes(raw);
    if (!bytes || !bytes.length || bytes.length % IPV4_BYTES || (single && bytes.length !== IPV4_BYTES)) return [];
    return Array.from({ length: bytes.length / IPV4_BYTES }, (_, index) =>
        bytes.slice(index * IPV4_BYTES, (index + 1) * IPV4_BYTES).join('.')
    );
}

function largeCommunityWords(raw) {
    // RFC 8092: each value is three unsigned, network-order 32-bit words.
    const bytes = hexBytes(raw);
    if (!bytes || !bytes.length || bytes.length % LARGE_COMMUNITY_BYTES) return [];
    return Array.from({ length: bytes.length / LARGE_COMMUNITY_BYTES }, (_, index) =>
        Array.from({ length: LARGE_COMMUNITY_WORDS }, (_, word) =>
            unsignedBytes(bytes, index * LARGE_COMMUNITY_BYTES + word * UINT32_BYTES, UINT32_BYTES)
        ).join(':')
    );
}

function largeCommunityText(entry) {
    if (!hasReadableValue(entry)) return '';
    const value =
        typeof entry === 'object'
            ? entry.formatted || [entry.globalAdministrator, entry.localData1, entry.localData2].join(':')
            : String(entry);
    return typeof value === 'string' &&
        /^\d+:\d+:\d+$/u.test(value) &&
        value.split(':').every(part => Number(part) <= UINT32_MAX)
        ? value
        : '';
}

function splitLegacyCommunities(value) {
    if (Array.isArray(value)) return value;
    if (!hasReadableValue(value)) return [];
    return String(value).match(/(?:RT|SOO)\s+[^,;\s]+|[^,;\s]+/giu) || [];
}

function formatExtendedCommunity(entry) {
    if (!entry || (typeof entry !== 'string' && typeof entry !== 'object')) return { type: 'other', text: '', raw: '' };
    const raw =
        typeof entry === 'string' && /^(?:hex:)?[0-9a-f]{16}$/iu.test(entry)
            ? entry.replace(/^hex:/iu, '')
            : entry.rawHex || entry.rawValueHex || '';
    if (raw) {
        try {
            // Re-decode snapshots too: older parsers could mistake EVPN type
            // 0x06/subtype 0x02 for the RT subtype in a different namespace.
            const decoded = parseExtendedCommunity(raw);
            if (!decoded.recognized) return { type: 'other', text: '', raw };
            if (decoded.valid === false)
                return {
                    type: decoded.kind,
                    name: decoded.name,
                    description: '该扩展 Community 的编码值无效，原始数据已保留。',
                    invalid: true,
                    errors: decoded.errors || ['扩展 Community 解码失败'],
                    warnings: decoded.warnings,
                    raw
                };
            const match = /^(RT|SOO)\s+(.+)$/iu.exec(decoded.formatted);
            if (match) return { type: match[1].toLowerCase(), text: match[2], warnings: decoded.warnings };
            if (decoded.kind === 'encapsulation')
                return {
                    type: 'encapsulation',
                    text: decoded.fields.tunnelTypeName || decoded.formatted,
                    warnings: decoded.warnings
                };
            if (decoded.kind === 'originValidation')
                return {
                    type: 'validation',
                    text: decoded.fields.validationStateName || decoded.formatted,
                    warnings: decoded.warnings
                };
            return {
                type: decoded.kind,
                text: decoded.formatted,
                name: decoded.name,
                description: decoded.description,
                fields:
                    decoded.kind === 'linkBandwidth'
                        ? { ...decoded.fields, transitive: decoded.transitive }
                        : decoded.fields,
                warnings: decoded.warnings
            };
        } catch (_error) {
            return { type: 'other', text: '', raw };
        }
    }
    if (entry.encapsulation)
        return {
            type: 'encapsulation',
            text: entry.encapsulation.tunnelTypeName || `隧道 ${entry.encapsulation.tunnelType}`
        };
    const formatted = typeof entry === 'string' ? entry : typeof entry.formatted === 'string' ? entry.formatted : '';
    const match = /^(RT|SOO)\s+(.+)$/iu.exec(formatted);
    if (match) return { type: match[1].toLowerCase(), text: match[2] };
    if (/^Origin Validation State:/iu.test(formatted))
        return { type: 'validation', text: formatted.replace(/^Origin Validation State:\s*/iu, '') };
    return {
        type: 'other',
        text: formatted && !/^(?:unknown|truncated)\(/iu.test(formatted) ? formatted : '',
        raw: entry.rawHex || entry.rawValueHex || ''
    };
}

function extendedCommunityCards(attribute, key) {
    const values = attribute.extCommunities || attribute.extendedCommunities || [];
    const entries = Array.isArray(values) ? values.filter(entry => entry !== null && entry !== undefined) : [];
    const groups = new Map();
    const definitions = {
        rt: ['路由目标（RT）', '用于 VPN 路由导入和导出策略。'],
        soo: ['路由来源站点（SOO）', '标识路由源站点，帮助避免 VPN 站点之间的路由环路。'],
        encapsulation: ['封装方式', '对端为这条路由通告的隧道封装。'],
        validation: ['路由起源验证', '设备附带的起源验证结果。'],
        linkBandwidth: ['链路带宽', '用于通告链路带宽，支持按带宽分配流量。'],
        trafficRate: ['FlowSpec 字节限速', '按字节限制匹配流量的速率。'],
        trafficRatePackets: ['FlowSpec 报文限速', '限制匹配流量每秒通过的报文数。'],
        trafficMarking: ['FlowSpec 流量标记', '将匹配报文的 DSCP 改为指定值。'],
        redirect: ['FlowSpec 重定向', '将匹配的流量重定向到导入指定路由目标的 VRF。'],
        color: ['路由颜色（Color）', '用于将路由与相应的传输策略关联。'],
        macMobility: ['MAC 迁移', '携带 MAC 迁移序号与静态绑定标记。'],
        esiLabel: ['以太网段标签（ESI Label）', '携带以太网段标签和冗余模式。'],
        esImport: ['以太网段导入（ES-Import RT）', '用于识别应导入以太网段路由的对端。'],
        routerMac: ['路由器 MAC', '携带 EVPN 路由器的 MAC 地址。'],
        l2Attributes: ['二层属性', '携带二层服务的 MTU 和转发标记。'],
        eTree: ['以太网树（E-Tree）', '携带 E-Tree 叶节点标记与标签。'],
        other: ['扩展 Community', '设备携带的扩展策略标记。']
    };
    const fieldLabels = {
        globalAdministrator: '全局管理员',
        localAdministrator: '本地管理员',
        administratorType: '管理员类型',
        transitive: '可跨 AS 传递',
        bandwidthBytesPerSecond: '带宽（字节/秒）',
        bandwidthBitsPerSecond: '带宽（比特/秒）',
        trafficRateId: '限速标识（ID）',
        rateBytesPerSecond: '速率上限（字节/秒）',
        ratePacketsPerSecond: '速率上限（报文/秒）',
        dscp: 'DSCP',
        color: '颜色值',
        colorOnly: 'Color-Only 类型（CO）',
        flags: '标记位（Flags）',
        sticky: '静态 MAC 绑定',
        sequenceNumber: 'MAC 迁移序号',
        singleActive: '单活模式',
        redundancyMode: '冗余模式',
        label: 'MPLS 标签',
        esImport: 'ES-Import 地址',
        macAddress: '路由器 MAC 地址',
        controlWord: '携带控制字',
        primary: '主用路径',
        backup: '备用路径',
        mtu: 'MTU',
        leaf: '叶节点'
    };
    entries.forEach((entry, index) => {
        const formatted = formatExtendedCommunity(entry);
        const grouped = ['rt', 'soo', 'encapsulation', 'validation'].includes(formatted.type);
        const groupKey = grouped ? formatted.type : `${formatted.type}-${index}`;
        if (!groups.has(groupKey)) {
            const [title, description] = definitions[formatted.type] || [formatted.name, formatted.description];
            groups.set(
                groupKey,
                card(`${key}-${groupKey}`, title, formatted.invalid ? formatted.description : description)
            );
        }
        const group = groups.get(groupKey);
        if (formatted.text) group.tags.push(formatted.text);
        if (formatted.raw) group.raw = formatted.raw;
        for (const [field, value] of Object.entries(formatted.fields || {})) {
            if (fieldLabels[field]) addItem(group, fieldLabels[field], value);
        }
        if (formatted.invalid) {
            addItem(group, '解析状态', '无效');
            addItem(group, '解析说明', formatted.errors);
        }
        addItem(group, '兼容性提示', formatted.warnings);
    });
    if (!groups.size) groups.set('empty', card(key, '扩展 Community', '该属性尚无可读的解码结果。'));
    const result = Array.from(groups.values());
    if (attribute.rawValueHex !== undefined) result[0].raw = attribute.rawValueHex;
    return result;
}

function labelText(value) {
    if (!value || typeof value !== 'object') return hasReadableValue(value) ? String(value) : '';
    if (value.display) return value.display.replace(/\(BOS\)/gu, '（栈底）');
    if (value.type === 'vni') return `VNI ${value.vni}`;
    return `MPLS ${value.mplsLabel ?? value.label}${value.bottom ? '（栈底）' : ''}`;
}

function prefixSidItems(group, prefixSid) {
    if (!prefixSid || typeof prefixSid !== 'object') {
        return;
    }
    addItem(group, '标签索引', prefixSid.labelIndex?.labelIndex);
    addItem(
        group,
        '全局标签块（SRGB）',
        prefixSid.originatorSrgb?.ranges?.map(
            range => `${range.start}–${range.end ?? range.start + range.range - 1}（${range.range} 个标签）`
        )
    );
    (prefixSid.srv6Services || []).forEach((service, index) => {
        const serviceLabel =
            { l2: 'SRv6 二层服务', l3: 'SRv6 三层服务', vpn: 'SRv6 VPN 服务', transport: 'SRv6 传输' }[
                service.serviceType
            ] || 'SRv6 服务';
        (service.sidInfos || []).forEach((sidInfo, sidIndex) => {
            const label = `${serviceLabel}${index || sidIndex ? ` ${index + 1}.${sidIndex + 1}` : ''}`;
            if (
                typeof sidInfo.sid === 'string' &&
                ipaddr.isValid(sidInfo.sid) &&
                ipaddr.parse(sidInfo.sid).kind() === 'ipv6'
            ) {
                addItem(
                    group,
                    label,
                    `${sidInfo.sid}${sidInfo.endpointBehaviorName ? ` · ${sidInfo.endpointBehaviorName}` : ''}`,
                    'code'
                );
            } else {
                addItem(group, `${label} · 端点行为`, sidInfo.endpointBehaviorName);
            }
            appendBusinessFields(group, sidInfo.sidStructure, new Set(), 'SID 结构');
        });
    });
    if (!group.items.length && Array.isArray(prefixSid.tlvs)) {
        addItem(
            group,
            'TLV 类型',
            prefixSid.tlvs.map(tlv => tlv.typeName || `类型 ${tlv.type}`)
        );
    }
}

export function readableAttributeCards(attribute, index, route = {}) {
    const type = Number(attribute.typeCode ?? attribute.type);
    const key = `attribute-${index}-${type}`;
    const group = card(
        key,
        READABLE_ATTRIBUTE_NAMES[type] || `未知路径属性（${Number.isFinite(type) ? type : '未指定类型'}）`
    );
    if (attribute.rawValueHex !== undefined) group.raw = attribute.rawValueHex;
    const bytes = hexBytes(attribute.rawValueHex || '');
    switch (type) {
        case ATTR.ORIGIN: {
            const origin = attribute.origin ?? (bytes?.length === 1 ? bytes[0] : null);
            group.description = '说明这条路由最初如何进入 BGP。';
            addItem(group, '起源', ORIGIN_LABELS[origin] || `未知起源（${origin ?? '未解析'}）`);
            break;
        }
        case ATTR.AS_PATH:
        case ATTR.AS4_PATH: {
            group.description =
                type === ATTR.AS4_PATH
                    ? '补充四字节 AS 号，用于还原有效 AS 路径。'
                    : '按报文顺序展示经过的自治系统；花括号表示集合，圆括号和方括号表示联邦路径。';
            const reconstructed =
                type === ATTR.AS_PATH && route.as4Path !== undefined && route.asPath !== route.wireAsPath;
            addItem(
                group,
                reconstructed ? '有效路径' : '路径',
                formatReadableAsPath(reconstructed ? route.asPath : (attribute.segments ?? attribute.asPath)),
                'path'
            );
            if (reconstructed)
                addItem(
                    group,
                    '报文中的两字节路径',
                    formatReadableAsPath(attribute.segments ?? route.wireAsPath),
                    'code'
                );
            if (Array.isArray(attribute.segments) && !reconstructed) {
                attribute.segments
                    .filter(segment => segment && Number(segment.type) !== 2)
                    .forEach(segment =>
                        addItem(
                            group,
                            { 1: 'AS 集合（不表示先后顺序）', 3: '联邦 AS 序列', 4: '联邦 AS 集合' }[segment.type] ||
                                'AS 段',
                            (Array.isArray(segment.asNumbers) ? segment.asNumbers : []).join(', ')
                        )
                    );
            }
            break;
        }
        case ATTR.NEXT_HOP:
            group.description = '用于到达该路由的下一跳地址。';
            addItem(group, '地址', formatReadableNextHop(attribute.nextHop), 'code');
            break;
        case ATTR.MED:
            group.description = '向相邻 AS 表达入口偏好；满足比较条件时，数值越小越优先。';
            addItem(group, 'MED', attribute.med ?? unsignedBytes(bytes, 0, 4));
            break;
        case ATTR.LOCAL_PREF:
            group.description = '本 AS 内的选路优先级，数值越大越优先。';
            addItem(group, 'Local Preference', attribute.localPref ?? unsignedBytes(bytes, 0, 4));
            break;
        case ATTR.ATOMIC_AGGREGATE:
            group.description = '该路由经过聚合，部分原始 AS 路径信息可能已经省略。';
            addItem(group, '聚合标记', '已携带 ATOMIC_AGGREGATE');
            break;
        case ATTR.AGGREGATOR:
        case ATTR.AS4_AGGREGATOR:
            group.description = '发起路由聚合的自治系统和路由器。';
            addItem(
                group,
                '聚合 AS',
                attribute.aggregatorAs === AS_TRANS
                    ? '23456（AS_TRANS，四字节 AS 占位）'
                    : (attribute.aggregatorAs ?? attribute.aggregator?.as)
            );
            addItem(group, '聚合路由器', attribute.aggregatorIp ?? attribute.aggregator?.ip, 'code');
            break;
        case ATTR.COMMUNITY:
            group.description = '用于匹配路由策略；普通数值的具体含义由运营者定义。';
            group.tags = splitLegacyCommunities(attribute.communities).map(communityText).filter(Boolean);
            break;
        case ATTR.ORIGINATOR_ID:
            // RFC 4456: ORIGINATOR_ID is exactly one four-byte BGP Identifier.
            group.description = '路由反射时记录的原始 BGP 路由器标识，用于避免反射环路。';
            addItem(
                group,
                'Originator ID',
                attribute.originatorId ?? ipv4Words(attribute.rawValueHex, true)[0],
                'code'
            );
            break;
        case ATTR.CLUSTER_LIST:
            group.description = '这条路由经过的路由反射器集群，按收到的顺序展示。';
            addItem(group, 'Cluster List', attribute.clusterList || ipv4Words(attribute.rawValueHex), 'list');
            break;
        case ATTR.MP_REACH_NLRI:
        case ATTR.MP_UNREACH_NLRI: {
            const mp = attribute.mpReach || attribute.mpUnreach || {};
            group.description =
                type === ATTR.MP_REACH_NLRI
                    ? '该地址族的下一跳信息。当前这条路由的可达信息在 NLRI 分组展示。'
                    : '该地址族携带路由撤销信息。当前这条路由的可达信息在 NLRI 分组展示。';
            addItem(group, '地址族', readableFamily(mp.afi, mp.safi));
            addItem(group, '下一跳', formatReadableNextHop(mp.nextHop), 'code');
            break;
        }
        case ATTR.EXTENDED_COMMUNITIES:
            return extendedCommunityCards(attribute, key);
        case ATTR.PMSI_TUNNEL: {
            const pmsi = attribute.pmsiTunnel || {};
            group.description = '组播分发使用的隧道和标签信息。';
            addItem(group, '隧道类型', pmsi.tunnelTypeName);
            addItem(group, '转发标签', labelText(pmsi.label), 'code');
            const endpointBytes = hexBytes(pmsi.tunnelIdentifierHex || '');
            const endpoint =
                pmsi.tunnelType === PMSI_INGRESS_REPLICATION && [IPV4_BYTES, IPV6_BYTES].includes(endpointBytes?.length)
                    ? ipaddr.fromByteArray(endpointBytes).toString()
                    : null;
            addItem(group, '隧道端点', endpoint, 'code');
            if (pmsi.tunnelIdentifierHex && !endpoint && group.raw === undefined) group.raw = pmsi.tunnelIdentifierHex;
            break;
        }
        case ATTR.TUNNEL_ENCAPSULATION:
            group.description = '该路由支持的隧道封装类型。';
            (attribute.tunnelEncapsulation?.tlvs || []).forEach(tunnel => {
                addItem(group, '封装', tunnel.tunnelTypeName || `隧道 ${tunnel.tunnelType}`);
                for (const sub of tunnel.subTlvs || []) {
                    if (Array.isArray(sub.subTlvs)) {
                        for (const entry of sub.subTlvs) addItem(group, `${sub.name} · ${entry.name}`, entry.value);
                    } else addItem(group, sub.name, sub.value);
                }
            });
            break;
        case ATTR.LARGE_COMMUNITIES:
            group.description = '格式为“管理员:本地值1:本地值2”，三个部分均为四字节数值；本地值由管理员定义。';
            group.tags = attribute.largeCommunities
                ? splitLegacyCommunities(attribute.largeCommunities).map(largeCommunityText).filter(Boolean)
                : largeCommunityWords(attribute.rawValueHex);
            break;
        case ATTR.PATH_OTC:
            group.description = '记录仅允许沿客户方向传播的路由，帮助检测路由泄漏。';
            addItem(group, '携带该标记的 AS', attribute.otc ?? unsignedBytes(bytes, 0, 4));
            break;
        case ATTR.PREFIX_SID:
            group.description = '标签索引、全局标签块和 SRv6 服务信息。';
            prefixSidItems(group, attribute.prefixSid);
            break;
        default:
            group.description = READABLE_ATTRIBUTE_NAMES[type] ? '该属性暂未解码。' : '尚未识别的路径属性。';
    }
    if (
        READABLE_ATTRIBUTE_NAMES[type] &&
        !group.items.length &&
        !group.tags.length &&
        !group.description.includes('暂未解码')
    )
        group.description += ' 当前没有可读的解析结果。';
    return [group];
}

function legacyReadableAttributes(route) {
    const descriptors = [
        [ATTR.ORIGIN, 'origin'],
        [ATTR.AS_PATH, 'asPath'],
        [ATTR.NEXT_HOP, 'nextHop'],
        [ATTR.MED, 'med'],
        [ATTR.LOCAL_PREF, 'localPref'],
        [ATTR.AS4_PATH, 'as4Path'],
        [ATTR.ORIGINATOR_ID, 'originatorId'],
        [ATTR.CLUSTER_LIST, 'clusterList'],
        [ATTR.PATH_OTC, 'otc']
    ]
        .filter(([, field]) => hasReadableValue(route[field]))
        .map(([typeCode, field]) => ({ typeCode, [typeCode === ATTR.AS4_PATH ? 'asPath' : field]: route[field] }));
    const communityValues = splitLegacyCommunities(route.communities);
    const extended = communityValues.filter(entry => typeof entry === 'string' && /^(?:RT|SOO)\s/iu.test(entry));
    const standard = communityValues.filter(entry => !extended.includes(entry));
    if (standard.length) descriptors.push({ typeCode: ATTR.COMMUNITY, communities: standard });
    if (extended.length || route.extendedCommunities?.length)
        descriptors.push({
            typeCode: ATTR.EXTENDED_COMMUNITIES,
            extCommunities: [...extended, ...(route.extendedCommunities || [])]
        });
    if (route.largeCommunities?.length)
        descriptors.push({ typeCode: ATTR.LARGE_COMMUNITIES, largeCommunities: route.largeCommunities });
    if (route.atomicAggregate) descriptors.push({ typeCode: ATTR.ATOMIC_AGGREGATE });
    if (route.aggregator) descriptors.push({ typeCode: ATTR.AGGREGATOR, aggregator: route.aggregator });
    if (route.as4Aggregator) descriptors.push({ typeCode: ATTR.AS4_AGGREGATOR, aggregator: route.as4Aggregator });
    const pmsiTunnel = route.pmsiTunnel ?? route.nlriDetail?.pmsiTunnel;
    if (pmsiTunnel) descriptors.push({ typeCode: ATTR.PMSI_TUNNEL, pmsiTunnel });
    const srv6Services = route.nlriDetail?.srv6Services;
    const prefixSid = srv6Services?.length && typeof route.prefixSid !== 'object' ? { srv6Services } : route.prefixSid;
    if (hasReadableValue(prefixSid)) descriptors.push({ typeCode: ATTR.PREFIX_SID, prefixSid });
    if (route.tunnelEncapsulation)
        descriptors.push({ typeCode: ATTR.TUNNEL_ENCAPSULATION, tunnelEncapsulation: route.tunnelEncapsulation });
    return descriptors.flatMap((descriptor, index) => readableAttributeCards(descriptor, index, route));
}

const IP_SUBFAMILY_NAMES = {
    [BGP_SAFI_TYPE.SAFI_UNICAST]: '单播',
    [BGP_SAFI_TYPE.SAFI_MULTICAST]: '组播',
    [BGP_SAFI_TYPE.SAFI_LABEL_UNICAST]: '标签单播',
    [BGP_SAFI_TYPE.SAFI_MVPN]: '组播 VPN（MVPN）',
    [BGP_SAFI_TYPE.SAFI_VPN_MULTICAST]: 'VPN 组播',
    [BGP_SAFI_TYPE.SAFI_SR_POLICY]: 'SR Policy',
    [BGP_SAFI_TYPE.SAFI_RTC]: '路由目标约束',
    [BGP_SAFI_TYPE.SAFI_FLOW_SPEC]: 'FlowSpec',
    [BGP_SAFI_TYPE.SAFI_VPN_FLOW_SPEC]: 'VPN FlowSpec',
    [BGP_SAFI_TYPE.SAFI_QP]: 'QP'
};

function readableFamily(afi, safi, fallback = '') {
    const family = Number(afi);
    const subfamily = Number(safi);
    if (family === BGP_AFI_TYPE.AFI_L2VPN && subfamily === BGP_SAFI_TYPE.SAFI_EVPN) return 'EVPN（以太网 VPN）';
    if (family === BGP_AFI_TYPE.AFI_L2VPN && subfamily === BGP_SAFI_TYPE.SAFI_VPLS) return 'VPLS';
    if (family === BGP_AFI_TYPE.AFI_BGP_LS)
        return subfamily === BGP_SAFI_TYPE.SAFI_BGP_LS_VPN ? 'BGP-LS VPN（链路状态 VPN）' : 'BGP-LS（链路状态）';
    const ip = family === BGP_AFI_TYPE.AFI_IPV4 ? 'IPv4' : family === BGP_AFI_TYPE.AFI_IPV6 ? 'IPv6' : '';
    if (ip) {
        if (subfamily === BGP_SAFI_TYPE.SAFI_VPN)
            return family === BGP_AFI_TYPE.AFI_IPV4 ? 'VPNv4（IPv4 VPN）' : 'VPNv6（IPv6 VPN）';
        return `${ip} ${IP_SUBFAMILY_NAMES[subfamily] || '路由'}`;
    }
    return fallback || '未识别的地址族';
}

function readableLsDescriptorValue(descriptor) {
    if (!descriptor || descriptor.valid === false || !hasReadableValue(descriptor.value)) return '';
    const type = Number(descriptor.type);
    const value = String(descriptor.value);
    const length = descriptor.length === undefined ? null : Number(descriptor.length);
    const hasLength = minimum => length === null || length >= minimum;
    const isIp = family =>
        value.includes(family === 'ipv4' ? '.' : ':') && ipaddr.isValid(value) && ipaddr.parse(value).kind() === family;
    switch (type) {
        case TLV.AUTONOMOUS_SYSTEM:
        case TLV.BGP_LS_ID:
            return hasLength(4) && /^\d+$/u.test(value) ? value : '';
        case TLV.OSPF_AREA_ID:
        case TLV.IPV4_INTERFACE:
        case TLV.IPV4_NEIGHBOR:
            return hasLength(4) && isIp('ipv4') ? value : '';
        case TLV.IPV6_INTERFACE:
        case TLV.IPV6_NEIGHBOR:
            return hasLength(16) && isIp('ipv6') ? value : '';
        case TLV.IGP_ROUTER_ID:
            if ((length === null || length === 4) && isIp('ipv4')) return value;
            // IS-IS system IDs and pseudonode IDs are meaningful IGP identifiers, not opaque TLV payloads.
            return [12, 14, 16].includes(value.length) &&
                /^[\da-f]+$/iu.test(value) &&
                (length === null || length * 2 === value.length)
                ? value
                : '';
        case TLV.LINK_IDS:
            return hasLength(8) && /^\d+->\d+$/u.test(value) ? value : '';
        case TLV.MULTI_TOPOLOGY:
            return hasLength(2) && /^\d+$/u.test(value) ? value : '';
        case TLV.OSPF_ROUTE_TYPE:
            return hasLength(1) && /^\d+$/u.test(value) ? value : '';
        case TLV.IP_REACHABILITY: {
            const match = /^(.*)\/(\d+)$/u.exec(value);
            if (!match || !ipaddr.isValid(match[1])) return '';
            const bits = ipaddr.parse(match[1]).kind() === 'ipv6' ? 128 : 32;
            return Number(match[2]) <= bits ? value : '';
        }
        default:
            return '';
    }
}

function lsDescriptorItems(group, descriptors, parent = '') {
    (descriptors || []).forEach(descriptor => {
        if (!descriptor || typeof descriptor !== 'object') return;
        const label = LS_DESCRIPTOR_LABELS[descriptor.type] || descriptor.typeName || '扩展拓扑信息';
        const title = parent ? `${parent} · ${label}` : label;
        if (descriptor.children?.length) lsDescriptorItems(group, descriptor.children, title);
        else {
            const parsed = readableLsDescriptorValue(descriptor);
            addItem(
                group,
                title,
                parsed || `类型 ${descriptor.type ?? '未知'}：尚未解析`,
                Number(descriptor.type) === TLV.IGP_ROUTER_ID ? 'code' : 'text'
            );
        }
    });
}

function flowCondition(component) {
    if (!component || typeof component !== 'object') return '';
    if (
        [FLOW.DST_PREFIX, FLOW.SRC_PREFIX].includes(Number(component.type)) &&
        typeof component.prefix === 'string' &&
        ipaddr.isValid(component.prefix) &&
        Number.isInteger(component.length)
    )
        return `${component.prefix}/${component.length}${component.offset ? `（从第 ${component.offset} 位匹配）` : ''}`;
    if (!FLOW_COMPONENT_LABELS[component.type] || !Array.isArray(component.operations)) return '';
    return component.operations
        .filter(
            operation =>
                operation &&
                ['number', 'string', 'bigint'].includes(typeof operation.value) &&
                /^\d+$/u.test(String(operation.value))
        )
        .map(operation => {
            const op = String(operation.operatorName || '=')
                .replace(/not match/gu, '不全部匹配')
                .replace(/not any/gu, '全部不匹配')
                .replace(/match/gu, '全部匹配')
                .replace(/any/gu, '任意位匹配')
                .replace(/and/gu, '且')
                .replace(/true/gu, '任意值')
                .replace(/false/gu, '无匹配');
            const protocol =
                component.type === FLOW.IP_PROTOCOL
                    ? { 1: 'ICMP', 6: 'TCP', 17: 'UDP', 58: 'ICMPv6' }[operation.value]
                    : '';
            return `${op} ${operation.value}${protocol ? `（${protocol}）` : ''}`;
        })
        .join(' 或 ')
        .replace(/ 或 且 /gu, ' 且 ');
}

export function formatReadableRouteIdentity(value) {
    const route = getRouteDetailRecord(value);
    const nlri = route.nlriDetail || {};
    const afi = Number(route.afi);
    const safi = Number(route.safi);
    if (afi === BGP_AFI_TYPE.AFI_L2VPN && safi === BGP_SAFI_TYPE.SAFI_EVPN) {
        const type = Number(nlri.routeType ?? route.routeType);
        const names = {
            [EVPN.AUTO_DISCOVERY]: '以太网自动发现',
            [EVPN.MAC_IP]: 'MAC/IP',
            [EVPN.INCLUSIVE_MULTICAST]: '组播成员',
            [EVPN.ETHERNET_SEGMENT]: '以太网段',
            [EVPN.IP_PREFIX]: 'IP 前缀',
            [EVPN.SELECTIVE_MULTICAST]: '选择性组播',
            [EVPN.MEMBERSHIP_REPORT]: '组播成员同步',
            [EVPN.LEAVE_SYNC]: '组播离开同步',
            [EVPN.PER_REGION_I_PMSI_AD]: '区域组播',
            [EVPN.S_PMSI_AD]: 'S-PMSI',
            [EVPN.LEAF_AD]: '叶节点自动发现'
        };
        const parts =
            type === EVPN.MAC_IP
                ? [nlri.macAddress, nlri.ipAddress]
                : type === EVPN.IP_PREFIX
                  ? [nlri.ipPrefix && `${nlri.ipPrefix}/${nlri.prefixLength}`]
                  : [nlri.originatingRouterIp || nlri.originatorRouterIp, nlri.groupAddress];
        if (!parts.some(hasReadableValue))
            parts.push(
                ([EVPN.AUTO_DISCOVERY, EVPN.ETHERNET_SEGMENT, EVPN.MEMBERSHIP_REPORT, EVPN.LEAVE_SYNC].includes(type) &&
                    nlri.esi) ||
                    undefined,
                nlri.regionId
            );
        return {
            title: names[type] ? `EVPN ${names[type]} 路由` : 'EVPN 路由',
            summary: parts.filter(hasReadableValue).join(' · ')
        };
    }
    if ([BGP_SAFI_TYPE.SAFI_FLOW_SPEC, BGP_SAFI_TYPE.SAFI_VPN_FLOW_SPEC].includes(safi)) {
        const components = Array.isArray(nlri.components) ? nlri.components : [];
        return {
            title: `${afi === BGP_AFI_TYPE.AFI_IPV6 ? 'IPv6' : 'IPv4'} FlowSpec 路由`,
            summary: components
                .slice(0, 3)
                .map(component => {
                    const condition = flowCondition(component);
                    return condition ? `${FLOW_COMPONENT_LABELS[component.type] || '匹配条件'} ${condition}` : '';
                })
                .filter(Boolean)
                .join(' · ')
        };
    }
    if (afi === BGP_AFI_TYPE.AFI_BGP_LS) {
        const descriptors = Array.isArray(nlri.descriptors) ? nlri.descriptors : [];
        const nodeId = type =>
            descriptors
                .find(descriptor => Number(descriptor.type) === type)
                ?.children?.find(descriptor => Number(descriptor.type) === TLV.IGP_ROUTER_ID);
        const endpoints = [nodeId(256), nodeId(257)]
            .map(readableLsDescriptorValue)
            .filter(hasReadableValue)
            .join(' → ');
        const reachability = readableLsDescriptorValue(
            descriptors.find(descriptor => Number(descriptor.type) === TLV.IP_REACHABILITY)
        );
        const objectName = {
            [NLRI.NODE]: '节点',
            [NLRI.LINK]: '链路',
            [NLRI.IPV4_PREFIX]: 'IPv4 前缀',
            [NLRI.IPV6_PREFIX]: 'IPv6 前缀'
        }[nlri.routeType];
        return {
            title: objectName ? `BGP-LS ${objectName}路由` : 'BGP-LS 路由',
            summary: [nlri.protocol, reachability || endpoints].filter(hasReadableValue).join(' · ')
        };
    }
    if (safi === BGP_SAFI_TYPE.SAFI_MVPN)
        return {
            title: '组播 VPN 路由',
            summary: MVPN_ROUTE_NAMES[nlri.routeType ?? route.routeType] || nlri.routeTypeName || ''
        };
    const prefix = formatRouteDetailPrefix(value);
    return { title: '路由详情', summary: prefix === '-' ? '' : prefix };
}

const routeFamily = route =>
    Number(getAddrFamilyType(Number(route.afi), Number(route.safi)) ?? route.addressFamily ?? route.addrFamilyType);

// Route Type and RD scope these fields. Received and generated EVPN routes use
// different property names for the Type 5 IP prefix.
const evpnPrefixFields = {
    [EVPN.AUTO_DISCOVERY]: ['esi', 'ethernetTagId'],
    [EVPN.MAC_IP]: ['ethernetTagId', 'macAddress', 'ipAddress'],
    [EVPN.INCLUSIVE_MULTICAST]: ['ethernetTagId', 'originatingRouterIp'],
    [EVPN.ETHERNET_SEGMENT]: ['esi', 'originatingRouterIp'],
    [EVPN.IP_PREFIX]: ['ethernetTagId', 'ipPrefix'],
    [EVPN.SELECTIVE_MULTICAST]: ['ethernetTagId', 'sourceAddress', 'groupAddress', 'originatorRouterIp'],
    [EVPN.MEMBERSHIP_REPORT]: ['esi', 'ethernetTagId', 'sourceAddress', 'groupAddress', 'originatorRouterIp'],
    [EVPN.LEAVE_SYNC]: ['esi', 'ethernetTagId', 'sourceAddress', 'groupAddress', 'originatorRouterIp'],
    [EVPN.PER_REGION_I_PMSI_AD]: ['ethernetTagId', 'regionId'],
    [EVPN.S_PMSI_AD]: ['ethernetTagId', 'sourceAddress', 'groupAddress', 'originatorRouterIp'],
    [EVPN.LEAF_AD]: ['routeKeyPrefix', 'originatorRouterIp']
};
const mvpnPrefixFields = {
    [MVPN.INTRA_AS_I_PMSI_AD]: ['originatingRouterIp'],
    [MVPN.INTER_AS_I_PMSI_AD]: ['sourceAs'],
    [MVPN.S_PMSI_AD]: ['sourceIp', 'groupIp', 'originatingRouterIp'],
    [MVPN.LEAF_AD]: ['leafRouteKey', 'originatingRouterIp'],
    [MVPN.SOURCE_ACTIVE_AD]: ['sourceIp', 'groupIp'],
    [MVPN.SHARED_TREE_JOIN]: ['sourceAs', 'sourceIp', 'groupIp'],
    [MVPN.SOURCE_TREE_JOIN]: ['sourceAs', 'sourceIp', 'groupIp']
};

function getRouteFields(route, family) {
    const nlri = route.nlriDetail || route;
    if (![AF.IPV4_MVPN, AF.IPV6_MVPN].includes(family)) return nlri;
    const afi = family === AF.IPV6_MVPN ? BGP_AFI_TYPE.AFI_IPV6 : BGP_AFI_TYPE.AFI_IPV4;
    const decoded = nlri.mvpnKey ?? mvpnKey.decodeMvpnKey(Number(nlri.routeType), nlri.rawNlri ?? route.rawNlri, afi);
    if (decoded) return { ...nlri, ...decoded };
    const leaf = nlri.leafRouteKey;
    if (Number(nlri.routeType) === MVPN.LEAF_AD && typeof leaf === 'string' && !nlri.leafRoute) {
        const leafRoute = mvpnKey.decodeMvpnKey(parseInt(leaf.slice(0, 2), 16), leaf.slice(4), afi);
        if (leafRoute) return { ...nlri, leafRoute, rd: leafRoute.rd };
    }
    return nlri;
}

export function getRoutePrefixFields(route, routeTypeLabel) {
    if (!route) return [];
    const family = routeFamily(route);
    const nlri = getRouteFields(route, family);
    if (isUnreachabilityFamily(family)) {
        const reporters = nlri.reporters ?? route.reporters;
        if (!Array.isArray(reporters)) return [];
        return reporters.map(({ routerId, asn, reason, timestamp }, index) => {
            const lines = [`${routerId} · AS ${asn}`, formatUnreachabilityReason(reason)];
            if (hasReadableValue(timestamp)) lines.push(`Unix 秒 ${timestamp}`);
            return { label: `Reporter ${index + 1}`, value: lines.join('\n') };
        });
    }
    const type = Number(nlri.routeType ?? route.routeType);
    let fields = [];
    if (family === AF.L2VPN_EVPN) fields = ['routeType', ...(evpnPrefixFields[type] || [])];
    else if (family === AF.IPV4_MDT) fields = ['originatingRouterIp', 'groupIp'];
    else if ([AF.IPV4_MVPN, AF.IPV6_MVPN].includes(family)) fields = ['routeType', ...(mvpnPrefixFields[type] || [])];
    else if (isSrPolicyFamily(family)) fields = ['distinguisher', 'color', 'endpoint'];
    else if ([AF.IPV4_QP, AF.IPV6_QP].includes(family)) fields = ['dqpn', 'dqpnBits'];

    return fields.flatMap(key => {
        let value = nlri[key] ?? route[key];
        let label = friendlyLabel(key);
        if (key === 'routeType')
            value = routeTypeLabel || nlri.routeTypeName || (Number.isInteger(type) ? `Type ${type}` : null);
        if (family === AF.IPV4_MDT) label = key === 'groupIp' ? 'MDT Group' : 'PE Address';
        if (key === 'sourceIp' && type === MVPN.SHARED_TREE_JOIN) label = 'C-RP 地址';
        if (key === 'leafRouteKey' && nlri.leafRoute)
            value = formatRouteDetailPrefix({
                ...nlri.leafRoute,
                afi: family === AF.IPV6_MVPN ? BGP_AFI_TYPE.AFI_IPV6 : BGP_AFI_TYPE.AFI_IPV4,
                safi: BGP_SAFI_TYPE.SAFI_MVPN
            });
        if (key === 'routeKeyPrefix')
            value = nlri.routeKeyPrefix
                ? formatRouteDetailPrefix({
                      afi: BGP_AFI_TYPE.AFI_L2VPN,
                      safi: BGP_SAFI_TYPE.SAFI_EVPN,
                      ip: nlri.routeKeyPrefix
                  })
                : nlri.routeKeyHex;
        if (key === 'ipPrefix') {
            const ip = nlri.ipPrefix ?? nlri.ip;
            const length = nlri.prefixLength ?? nlri.mask;
            value =
                typeof ip === 'string' && ipaddr.isValid(ip) && hasReadableValue(length)
                    ? formatRouteDetailPrefix({ ip, mask: length })
                    : undefined;
        }
        return hasReadableValue(value) ? [{ label, value }] : [];
    });
}

export function getRouteSupplementalCards(route) {
    const family = routeFamily(route);
    const nlri = getRouteFields(route, family);
    const type = Number(nlri.routeType ?? route.routeType);
    const rdCard = card('route-rd', '路由区分符');
    const rd = nlri.rd ?? route.rd;
    const vpn =
        [AF.VPNV4, AF.VPNV6, AF.L2VPN_EVPN, AF.IPV4_MDT, AF.IPV4_MVPN, AF.IPV6_MVPN, AF.LINK_STATE_VPN].includes(
            family
        ) || [BGP_SAFI_TYPE.SAFI_VPN_MULTICAST, BGP_SAFI_TYPE.SAFI_VPN_FLOW_SPEC].includes(Number(route.safi));
    if (vpn || rd !== '0:0') addItem(rdCard, 'RD', rd, 'code');
    const extra = card('route-data', '路由附带字段');
    const labels = nlri.labels ?? route.labels;
    addItem(extra, '转发标签 / VNI', Array.isArray(labels) ? labels.map(labelText) : labels);
    if (!hasReadableValue(labels)) {
        addItem(extra, 'MPLS Label', nlri.label);
        addItem(extra, 'MPLS Label 2', nlri.label2);
        addItem(extra, 'VNI', nlri.vni);
        addItem(extra, 'VNI 2', nlri.vni2);
    }
    if (family === AF.L2VPN_EVPN) {
        if ([EVPN.MAC_IP, EVPN.IP_PREFIX].includes(type)) addItem(extra, friendlyLabel('esi'), nlri.esi, 'code');
        if (type === EVPN.IP_PREFIX) addItem(extra, friendlyLabel('gatewayIp'), nlri.gatewayIp, 'code');
        if ([EVPN.SELECTIVE_MULTICAST, EVPN.MEMBERSHIP_REPORT, EVPN.LEAVE_SYNC].includes(type))
            addItem(extra, 'Flags', nlri.flags);
        if (type === EVPN.LEAVE_SYNC) {
            addItem(extra, '保留字段', nlri.reserved);
            addItem(extra, friendlyLabel('maximumResponseTime'), nlri.maximumResponseTime);
        }
        const encap = nlri.encapsulationType;
        addItem(
            extra,
            '封装方式',
            nlri.encapsulation?.tunnelTypeNames ??
                nlri.encapsulation?.tunnelTypeName ??
                { mpls: 'MPLS', vxlan: 'VXLAN', srv6: 'SRv6' }[encap] ??
                encap
        );
    }
    addItem(extra, '撤销兼容字段', nlri.compatibilityField, 'code');
    const encoding = card('route-encoding', '路径标识与编码');
    if (!isUnreachabilityFamily(family)) addItem(encoding, 'Path ID', nlri.pathId ?? route.pathId);
    addItem(
        encoding,
        'NLRI 编码',
        { auto: '自动', mpReach: 'MP_REACH_NLRI' }[route.nlriEncoding] ?? route.nlriEncoding
    );
    return [rdCard, extra, encoding].filter(group => group.items.length);
}

function readableNlriCards(route, prefix) {
    const nlri = route.nlriDetail || {};
    const group = card('nlri-route', '路由可达信息');
    const afi = Number(route.afi);
    const safi = Number(route.safi);
    const family = routeFamily(route);
    addItem(group, '地址族', readableFamily(afi, safi, route.addrFamilyType || route.addressFamily));
    if (family === AF.L2VPN_EVPN) group.title = 'EVPN 路由';
    else if (afi === BGP_AFI_TYPE.AFI_BGP_LS) {
        group.title = '链路状态路由';
        addItem(
            group,
            '拓扑对象',
            {
                [NLRI.NODE]: '节点',
                [NLRI.LINK]: '链路',
                [NLRI.IPV4_PREFIX]: 'IPv4 前缀',
                [NLRI.IPV6_PREFIX]: 'IPv6 前缀'
            }[nlri.routeType] || nlri.routeTypeName
        );
        addItem(group, 'IGP 协议', nlri.protocol);
        addItem(group, '拓扑标识', nlri.identifier, 'code');
        lsDescriptorItems(group, nlri.descriptors);
    } else if ([BGP_SAFI_TYPE.SAFI_FLOW_SPEC, BGP_SAFI_TYPE.SAFI_VPN_FLOW_SPEC].includes(safi)) {
        group.title = 'FlowSpec 流量匹配';
        group.description = '以下条件共同描述要匹配的流量；处置动作由相关 Community 和路由策略决定。';
        (nlri.components || []).forEach(component => {
            if (!component || typeof component !== 'object') return;
            addItem(
                group,
                FLOW_COMPONENT_LABELS[component.type] || '扩展匹配条件',
                flowCondition(component) || `类型 ${component.type ?? '未知'}：尚未解析`,
                'code'
            );
        });
    } else if (safi === BGP_SAFI_TYPE.SAFI_MVPN) group.title = '组播 VPN 路由';
    else if ([BGP_SAFI_TYPE.SAFI_VPN, BGP_SAFI_TYPE.SAFI_VPN_MULTICAST].includes(safi)) group.title = 'VPN 路由';
    else if (isSrPolicyFamily(family) || isUnreachabilityFamily(family)) group.title = ADDRESS_FAMILY_NAME[family];

    for (const { label, value } of getRoutePrefixFields(
        route,
        safi === BGP_SAFI_TYPE.SAFI_MVPN ? MVPN_ROUTE_NAMES[nlri.routeType ?? route.routeType] : undefined
    ))
        addItem(group, label, value, 'code');
    addItem(group, '前缀', prefix, 'code');
    if (nlri.rawNlri || route.rawNlri) group.raw = nlri.rawNlri || route.rawNlri;
    return [group];
}

function readableTlvCards(route) {
    return (Array.isArray(route.routeTlvs) ? route.routeTlvs : [])
        .filter(tlv => tlv && typeof tlv === 'object' && !Array.isArray(tlv))
        .map((tlv, index) => {
            const group = card(`route-tlv-${index}`, tlv.name || `未识别的路由附加信息（类型 ${tlv.type ?? '未知'}）`);
            const decoded = tlv.decoded || {};
            if (tlv.rawValueHex !== undefined || tlv.valueHex !== undefined)
                group.raw = tlv.rawValueHex ?? tlv.valueHex;
            const content = tlv.valueText ?? tlv.value;
            if (['string', 'number', 'boolean'].includes(typeof content)) addItem(group, '内容', content);
            addItem(group, '设备上报序号', decoded.sequenceNumber);
            addItem(group, '扩展 Flags', decoded.flags);
            addItem(group, '路径状态值', decoded.status);
            addItem(group, '设备标记的状态', decoded.statusNames);
            addItem(group, '设备标记的原因', decoded.reasonName);
            addItem(group, '解析提示', collectRouteDiagnostics(decoded));
            if (decoded.seconds !== undefined)
                addItem(
                    group,
                    '设备时间',
                    formatRouteDetailTimestamp(
                        Number(decoded.seconds) * MS_PER_SECOND + Number(decoded.microseconds || 0) / US_PER_MS
                    )
                );
            addItem(group, '关联路由序号', decoded.indexes);
            addItem(group, '适用路由序号', tlv.appliedNlriIndex);
            appendBusinessFields(
                group,
                decoded,
                new Set([
                    'sequenceNumber',
                    'flags',
                    'status',
                    'statusNames',
                    'reason',
                    'reasonName',
                    'seconds',
                    'microseconds',
                    'indexes'
                ])
            );
            if (!group.items.length) group.description = '尚未解码的路由附加信息。';
            return group;
        });
}

function collectRouteDiagnostics(value) {
    const messages = new Set();
    const visited = new Set();
    const visit = entry => {
        if (!entry || typeof entry !== 'object' || isBinaryValue(entry) || visited.has(entry)) return;
        visited.add(entry);
        for (const [key, child] of Object.entries(entry)) {
            if (['error', 'errors', 'warnings'].includes(key)) {
                for (const message of Array.isArray(child) ? child : [child]) {
                    if (typeof message === 'string' && message) messages.add(message);
                }
            } else if (!/^(?:raw|.*Hex$)/u.test(key)) {
                visit(child);
            }
        }
    };
    visit(value);
    return Array.from(messages);
}

function readableOverviewGroups(route, value) {
    const groups = [];
    const state = card('route-observation', '观测状态');
    const states = {
        active: '有效',
        stale: '待刷新',
        withdrawn: '已撤销',
        deleted: '已删除',
        ready: '已同步',
        syncing: '同步中',
        down: '连接中断'
    };
    addItem(state, '路由状态', states[route.routeState] || route.routeState);
    addItem(state, '同步状态', states[route.scopeState] || route.scopeState);
    if (route.parseStatus !== undefined)
        addItem(
            state,
            '报文解析',
            Number(route.parseStatus) & 2 ? '存在解析异常' : Number(route.parseStatus) & 1 ? '存在解析提示' : '正常'
        );
    addItem(state, '待刷新原因', route.staleReason || route.scopeStaleReason);
    addItem(state, '解析提示', collectRouteDiagnostics(route));
    if (state.items.length) groups.push(state);
    const time = card('route-times', '观测时间');
    ['firstSeenAt', 'lastSeenAt', 'sourceTimestampMs', 'refreshStartedAt', 'staleAt'].forEach(field => {
        if (hasReadableValue(route[field]))
            addItem(time, FIELD_LABELS[field], formatRouteDetailTimestamp(route[field]));
    });
    if (time.items.length) groups.push(time);
    const source = card('route-source', '路由来源');
    appendBusinessFields(source, route.source || value?.client || {}, new Set());
    appendBusinessFields(source, route.peer || value?.session || value?.instance || {}, new Set(), 'BGP 对端 / 实例');
    if (source.items.length) groups.push(source);
    return groups;
}

export function buildReadableRouteDetailModel(value) {
    const route = getRouteDetailRecord(value);
    const formatted = formatRouteDetailPrefix(value);
    const prefix =
        formatted !== '-' &&
        route.nlriDetail?.valid !== false &&
        !(Number(route.afi) === BGP_AFI_TYPE.AFI_BGP_LS && /Unknown\s*\(|:type-\d+:0x/iu.test(formatted))
            ? formatted
            : '';
    const pathAttributes = Array.isArray(route.pathAttributes)
        ? route.pathAttributes.filter(
              attribute => attribute && typeof attribute === 'object' && !Array.isArray(attribute)
          )
        : [];
    return {
        prefix,
        attributes: [
            ...(pathAttributes.length
                ? pathAttributes.flatMap((attribute, index) => readableAttributeCards(attribute, index, route))
                : legacyReadableAttributes(route)),
            ...getRouteSupplementalCards(route)
        ],
        nlri: readableNlriCards(route, prefix),
        tlvs: readableTlvCards(route),
        overviewGroups: readableOverviewGroups(route, value)
    };
}

export { card as createDetailCard, addItem as addDetailItem };
